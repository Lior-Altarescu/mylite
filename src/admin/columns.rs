use super::*;

// A table can have both a table-wide privilege and narrower grants for
// the same action. SHOW GRANTS reports both until the action is revoked.
pub(super) type Grants = BTreeMap<String, BTreeSet<String>>;
const ACTIONS: [&str; 4] = ["SELECT", "INSERT", "UPDATE", "REFERENCES"];
const TABLE_DENIED: &str = "1142 42000 Command denied for table";
const COLUMN_DENIED: &str = "1143 42000 Command denied for column";
const NO_GRANT: &str = "1147 42000 No such table grant";

pub(super) fn parse(tokens: &[Token]) -> Result<(Vec<String>, Grants)> {
    let mut table = Vec::new();
    let mut columns = Grants::new();
    let mut start = 0;
    while start < tokens.len() {
        if tokens.get(start + 1) == Some(&Token::LParen) {
            let right = word(&tokens[start]);
            require(
                ACTIONS.contains(&right.as_str()),
                "1144 42000 Illegal GRANT/REVOKE command",
            )?;
            let end = syntax::closing(tokens, start + 1)?;
            for field in tokens[start + 2..end].split(|t| *t == Token::Comma) {
                let [Token::Word(name)] = field else {
                    return Err(INVALID.into());
                };
                columns
                    .entry(right.clone())
                    .or_default()
                    .insert(name.value.clone());
            }
            start = end + 1;
            if start < tokens.len() {
                require(tokens[start] == Token::Comma, INVALID)?;
            }
        } else {
            let end = tokens[start..]
                .iter()
                .position(|t| *t == Token::Comma)
                .map_or(tokens.len(), |i| start + i);
            table.push(
                tokens[start..end]
                    .iter()
                    .map(word)
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            start = end;
        }
        if start < tokens.len() {
            start += 1;
            require(start < tokens.len(), INVALID)?;
        }
    }
    Ok((table, columns))
}

pub(super) fn render(rights: impl IntoIterator<Item = String>, columns: Option<&Grants>) -> String {
    let mut list: Vec<_> = rights.into_iter().collect();
    if let Some(columns) = columns {
        for (action, names) in columns {
            let fields = names
                .iter()
                .map(|name| format!("`{}`", name.replace('`', "``")))
                .collect::<Vec<_>>()
                .join(", ");
            list.push(format!("{action} ({fields})"));
        }
        list.sort_by_key(|p| match p.split(' ').next().unwrap() {
            "SELECT" => 0,
            "INSERT" => 1,
            "UPDATE" => 2,
            "DELETE" => 3,
            "CREATE" => 4,
            "DROP" => 5,
            "REFERENCES" => 6,
            _ => 7,
        });
    }
    list.join(", ")
}

impl User {
    pub(super) fn change_columns(
        &mut self,
        scope: &Scope,
        delta: Grants,
        rights: &BTreeSet<String>,
        grant: bool,
    ) -> Result<()> {
        let mut current = self.columns.get(scope).cloned().unwrap_or_default();
        for (p, names) in delta {
            if grant {
                current.entry(p).or_default().extend(names);
            } else {
                let existing = current.get_mut(&p).ok_or(NO_GRANT)?;
                require(names.is_subset(existing), NO_GRANT)?;
                existing.retain(|name| !names.contains(name));
                if existing.is_empty() {
                    current.remove(&p);
                }
            }
        }
        if !grant {
            current.retain(|p, _| !rights.contains(p) && !rights.contains("ALL PRIVILEGES"));
        }
        if current.is_empty() {
            self.columns.remove(scope);
        } else {
            self.columns.insert(scope.clone(), current);
        }
        Ok(())
    }
}

impl Database {
    pub(super) fn validate_columns(&self, scope: &Scope, grants: &mut Grants) -> Result<()> {
        require(
            scope.0 != "*" && scope.1 != "*",
            "1144 42000 Illegal GRANT/REVOKE command",
        )?;
        let key = schema::key(&scope.0, &scope.1);
        let fields = if let Some(table) = self.view_columns(&key) {
            table.scope("")
        } else {
            self.table(&key)?.scope("")
        };
        for names in grants.values_mut() {
            for name in std::mem::take(names) {
                let (_, canonical) = fields
                    .iter()
                    .find(|(_, n)| n.eq_ignore_ascii_case(&name))
                    .ok_or_else(|| {
                        format!("1054 42S22 Unknown column '{name}' in '{}'", scope.1)
                    })?;
                names.insert(canonical.clone());
            }
        }
        Ok(())
    }
}

impl Server {
    pub(super) fn column_grants(&self, db: &str, name: &str) -> Grants {
        let scope = (db.to_owned(), name.to_owned());
        let Some(actor) = self.account.as_ref() else {
            return Grants::new();
        };
        let state = self.state.borrow();
        let mut access = Grants::new();
        for id in std::iter::once(actor.clone())
            .chain(roles::closure(&state.users, self.active.iter().cloned()))
        {
            if let Some(grants) = state.users.get(&id).and_then(|u| u.columns.get(&scope)) {
                for (p, names) in grants {
                    access
                        .entry(p.clone())
                        .or_default()
                        .extend(names.iter().cloned());
                }
            }
        }
        access
    }
}

impl Database {
    pub(crate) fn has_column_grants(&self, key: &str) -> bool {
        let (db, name) = schema::parts(key);
        !self.server.column_grants(db, name).is_empty()
    }

    // None denotes a relation-wide privilege. An empty set hides all columns.
    pub(crate) fn visible_columns(&self, db: &str, name: &str) -> Option<BTreeSet<String>> {
        if ACTIONS.iter().any(|p| self.server.permits(p, db, name)) {
            return None;
        }
        Some(
            self.server
                .column_grants(db, name)
                .into_values()
                .flatten()
                .map(|n| n.to_ascii_lowercase())
                .collect(),
        )
    }

    // Only directly named tables can use this path. Derived relations and
    // nested queries fall back to ordinary relation-level authorization.
    fn joined_columns(&self, q: &Query, tables: &[String]) -> Option<Result<()>> {
        let SetExpr::Select(s) = q.body.as_ref() else {
            return None;
        };
        if q.with.is_some()
            || tables.len() != s.from.iter().map(|f| 1 + f.joins.len()).sum::<usize>()
        {
            return None;
        }
        let factors = s.from.iter().flat_map(|f| {
            std::iter::once((&f.relation, None)).chain(
                f.joins
                    .iter()
                    .map(|j| (&j.relation, Some(&j.join_operator))),
            )
        });
        let mut scope = expr::Scope::new();
        let mut readable = Vec::new();
        let mut hidden = Vec::new();
        let mut partial = false;
        let mut using = Vec::new();
        for (factor, op) in factors {
            let (key, alias) = self.resolve_table(factor).ok()?;
            let projected;
            let table = if let Some(base) = self.tables.get(&key) {
                base
            } else {
                projected = self.view_columns(&key)?;
                &projected
            };
            let (db, name) = schema::parts(&key);
            let full = self.server.permits("SELECT", db, name);
            let grants = if full {
                None
            } else {
                partial = true;
                Some(self.server.column_grants(db, name).remove("SELECT")?)
            };
            let owner = if matches!(factor, TableFactor::Table { alias: Some(_), .. }) {
                alias
            } else {
                key
            };
            let start = scope.len();
            for (i, (owner, field)) in table.scope(&owner).into_iter().enumerate() {
                readable.push(
                    grants
                        .as_ref()
                        .is_none_or(|g| g.iter().any(|n| n.eq_ignore_ascii_case(&field))),
                );
                hidden.push(table.hidden(i));
                scope.push((owner, field));
            }
            if let Some(
                JoinOperator::Inner(JoinConstraint::Using(keys))
                | JoinOperator::LeftOuter(JoinConstraint::Using(keys)),
            ) = op
            {
                using.push((start, scope.len(), keys));
            }
        }
        if !partial {
            return None;
        }
        Some((|| {
            for (start, end, keys) in using {
                let left = scope[..start].to_vec();
                let right = scope[start..end].to_vec();
                for key in keys {
                    let field = Expr::Identifier(key.clone());
                    let l = col(&left, &field)?;
                    let r = start + col(&right, &field)?;
                    require(readable[l] && readable[r], COLUMN_DENIED)?;
                    scope[r].0.insert(0, '\0');
                }
            }
            for item in &s.projection {
                let owner = match item {
                    SelectItem::Wildcard(_) => None,
                    SelectItem::QualifiedWildcard(n, _) => Some(n),
                    _ => continue,
                };
                for (i, (table, _)) in scope.iter().enumerate() {
                    if !hidden[i] && query::wildcard_matches(owner, table) {
                        require(readable[i], TABLE_DENIED)?;
                    }
                }
            }
            let visited = visit_expressions(q, |e| {
                if !matches!(e, Expr::Identifier(_) | Expr::CompoundIdentifier(_))
                    || order_alias(q, s, e)
                {
                    return ControlFlow::Continue(());
                }
                match col(&scope, e) {
                    Ok(i) if readable[i] => ControlFlow::Continue(()),
                    Ok(_) => ControlFlow::Break(COLUMN_DENIED.to_owned()),
                    Err(err) => ControlFlow::Break(err),
                }
            });
            if let ControlFlow::Break(err) = visited {
                return Err(err);
            }
            Ok(())
        })())
    }

    pub(super) fn column_access(&self, stmt: &Statement, action: &str) -> Option<Result<()>> {
        if !matches!(action, "SELECT" | "INSERT" | "UPDATE" | "DELETE") {
            return None;
        }
        let mut tables = vec![];
        let visited = visit_relations(stmt, |n| {
            if let Ok(key) = self.table_key(n) {
                tables.push(key)
            } else {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });
        if visited.is_break() {
            return None;
        }
        let [key] = tables.as_slice() else {
            if let Statement::Query(q) = stmt {
                return self.joined_columns(q, &tables);
            }
            return None;
        };
        let projected;
        let table = if let Some(base) = self.tables.get(key) {
            base
        } else {
            // Authorize the caller against the view's output names. For DML,
            // view_target separately checks each underlying security context.
            projected = self.view_columns(key)?;
            &projected
        };
        let (db, name) = schema::parts(key);
        let server = &self.server;
        let access = self.server.column_grants(db, name);
        let full = |p: &str| server.permits(p, db, name);
        // A write privilege does not authorize reading old values in an
        // expression or filter. Constant assignments need no SELECT grant.
        if full("SELECT") && full(action)
            || (access.is_empty() && !matches!(action, "UPDATE" | "DELETE"))
        {
            return None;
        }
        let allowed = |p: &str, n: &str| {
            full(p)
                || access
                    .get(p)
                    .is_some_and(|names| names.iter().any(|v| v.eq_ignore_ascii_case(n)))
        };
        let all = |p: &str| {
            table
                .scope("")
                .iter()
                .enumerate()
                .all(|(i, (_, n))| table.hidden(i) || allowed(p, n))
        };
        if !full(action) && !access.contains_key(action) {
            return Some(Err(TABLE_DENIED.into()));
        }
        Some((|| {
            let mut order_aliases = Vec::new();
            match stmt {
                Statement::Query(q) => {
                    let SetExpr::Select(s) = q.body.as_ref() else {
                        return Err(TABLE_DENIED.into());
                    };
                    require(
                        q.with.is_none()
                            && s.from.len() == 1
                            && s.from[0].joins.is_empty()
                            && matches!(s.from[0].relation, TableFactor::Table { .. }),
                        TABLE_DENIED,
                    )?;
                    if let Some(order) = &q.order_by {
                        order_aliases.extend(
                            order
                                .exprs
                                .iter()
                                .map(|item| &item.expr)
                                .filter(|e| order_alias(q, s, e)),
                        );
                    }
                    if s.projection.iter().any(|p| {
                        matches!(
                            p,
                            SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..)
                        )
                    }) {
                        require(all("SELECT"), TABLE_DENIED)?;
                    }
                }
                Statement::Insert(i) => {
                    require(
                        i.source
                            .as_ref()
                            .is_some_and(|q| matches!(q.body.as_ref(), SetExpr::Values(_))),
                        TABLE_DENIED,
                    )?;
                    if i.columns.is_empty() {
                        require(all("INSERT"), TABLE_DENIED)?;
                    }
                    for field in &i.columns {
                        require(allowed("INSERT", &field.value), COLUMN_DENIED)?;
                    }
                }
                Statement::Update { assignments, .. } => {
                    for a in assignments {
                        let AssignmentTarget::ColumnName(n) = &a.target else {
                            return Err(TABLE_DENIED.into());
                        };
                        require(allowed("UPDATE", &table_name(n)?.value), COLUMN_DENIED)?;
                    }
                }
                Statement::Delete(_) => {}
                _ => return Err(TABLE_DENIED.into()),
            }
            let visited = visit_expressions(stmt, |expr| {
                let field = match expr {
                    Expr::Identifier(id) => id,
                    Expr::CompoundIdentifier(ids) => ids.last().unwrap(),
                    _ => return ControlFlow::Continue(()),
                };
                // Only the ORDER BY reference denotes the output alias.
                // An identically named WHERE reference still reads a column.
                if allowed("SELECT", &field.value)
                    || order_aliases.iter().any(|e| std::ptr::eq(*e, expr))
                {
                    ControlFlow::Continue(())
                } else {
                    ControlFlow::Break(())
                }
            });
            require(visited.is_continue(), COLUMN_DENIED)
        })())
    }
}

pub(super) fn order_alias(q: &Query, s: &Select, e: &Expr) -> bool {
    let Expr::Identifier(id) = e else {
        return false;
    };
    q.order_by.as_ref().is_some_and(|order|order.exprs.iter().any(|item|std::ptr::eq(&item.expr,e))) &&
        s.projection.iter().any(|p| matches!(p,SelectItem::ExprWithAlias{alias,..} if alias.value.eq_ignore_ascii_case(&id.value)))
}
