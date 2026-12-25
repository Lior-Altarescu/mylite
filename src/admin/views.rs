use super::*;

pub(crate) const INVALID_VIEW: &str =
    "1356 HY000 View references invalid objects or definer/invoker lacks rights";
const DENIED_VIEW: &str = "1142 42000 Command denied for view";

#[derive(Clone)]
pub(crate) struct View {
    pub query: Box<Query>,
    pub definer: Account,
    pub invoker: bool,
    pub check: CheckOption,
}

impl Server {
    pub(super) fn view_privilege(&self, right: &str, key: &str) -> bool {
        let Some(actor) = &self.account else {
            return true;
        };
        let (db, name) = schema::parts(key);
        let state = self.state.borrow();
        let Some(user) = state.users.get(actor) else {
            return false;
        };
        self.scope_access(user, right, db)
            || user
                .grants
                .get(&(db.into(), name.into()))
                .is_some_and(|g| g.contains(right) || g.contains("ALL PRIVILEGES"))
            || self.role_access.permits(right, db, name)
    }

    pub(crate) fn view_metadata(
        &self,
        key: &str,
        view: &View,
        column_access: bool,
    ) -> Option<String> {
        let (db, name) = schema::parts(key);
        let show = self.view_privilege("SHOW VIEW", key);
        let owner = self.principal() == view.definer;
        if !show
            && !column_access
            && !owner
            && ![
                "SELECT",
                "UPDATE",
                "INSERT",
                "DELETE",
                "DROP",
                "CREATE VIEW",
            ]
            .iter()
            .any(|r| self.permits(r, db, name))
        {
            return None;
        }
        Some(if show || owner {
            view.query.to_string()
        } else {
            String::new()
        })
    }

    pub(super) fn authorize_view(
        &self,
        key: &str,
        replace: bool,
        options: &syntax::Options,
    ) -> Result<()> {
        require(
            self.view_privilege("CREATE VIEW", key)
                && (!replace || self.view_privilege("DROP", key)),
            DENIED_VIEW,
        )?;
        self.authorize_definer(options.view_definer.as_ref())
    }

    pub(crate) fn view_context(&self, view: &View) -> Result<Self> {
        if view.invoker {
            return Ok(self.clone());
        }
        self.definer_context(&view.definer).map_err(|e| {
            if self.privileged() {
                e
            } else {
                "1045 28000 Access denied for user".into()
            }
        })
    }
}

impl Database {
    // Keep the view's field positions stable for outer binding. Replace unused
    // outputs before both authorization and execution, so their values are
    // never read. Predicates inside the view are always retained.
    pub(crate) fn view_read_projection(
        &self,
        key: &str,
        source: &Query,
        outer: &Query,
        alias: &str,
    ) -> Option<Query> {
        let SetExpr::Select(consumer) = outer.body.as_ref() else {
            return None;
        };
        let SetExpr::Select(view) = source.body.as_ref() else {
            return None;
        };
        if source.with.is_some()
            || source.order_by.is_some()
            || source.limit.is_some()
            || view.distinct.is_some()
            || view.having.is_some()
            || !matches!(&view.group_by,GroupByExpr::Expressions(e,_) if e.is_empty())
            || consumer.projection.iter().any(|p| match p {
                SelectItem::Wildcard(_) => true,
                SelectItem::QualifiedWildcard(owner, _) => {
                    query::wildcard_matches(Some(owner), alias)
                }
                _ => false,
            })
        {
            return None;
        }
        let mut needed = BTreeSet::new();
        let _ = visit_expressions(outer, |e| {
            match e {
                Expr::Identifier(id) if !columns::order_alias(outer, consumer, e) => {
                    needed.insert(id.value.to_ascii_lowercase());
                }
                Expr::CompoundIdentifier(ids) if ids.len() >= 2 => {
                    let owner = ObjectName(ids[..ids.len() - 1].to_vec());
                    if query::wildcard_matches(Some(&owner), alias) {
                        needed.insert(ids.last().unwrap().value.to_ascii_lowercase());
                    }
                }
                _ => {}
            }
            ControlFlow::<()>::Continue(())
        });
        // USING identifiers are not expressions in the parser's syntax tree.
        for join in consumer.from.iter().flat_map(|f| &f.joins) {
            if let JoinOperator::Inner(JoinConstraint::Using(keys))
            | JoinOperator::LeftOuter(JoinConstraint::Using(keys)) = &join.join_operator
            {
                needed.extend(keys.iter().map(|k| k.value.to_ascii_lowercase()));
            }
        }
        // Only declaration-resolvable projections can be reduced safely.
        let fields = self.view_columns(key)?.scope("");
        if fields
            .iter()
            .all(|(_, n)| needed.contains(&n.to_ascii_lowercase()))
        {
            return None;
        }
        let mut query = source.clone();
        let SetExpr::Select(select) = query.body.as_mut() else {
            return None;
        };
        if matches!(select.projection.as_slice(), [SelectItem::Wildcard(_)])
            && select.from.len() == 1
            && select.from[0].joins.is_empty()
        {
            select.projection = fields
                .iter()
                .map(|(_, n)| SelectItem::UnnamedExpr(Expr::Identifier(Ident::new(n))))
                .collect();
        } else if select.projection.iter().any(|p| {
            matches!(
                p,
                SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..)
            )
        }) {
            return None;
        }
        if select.projection.len() != fields.len() {
            return None;
        }
        for (item, (_, name)) in select.projection.iter_mut().zip(fields) {
            if !needed.contains(&name.to_ascii_lowercase()) {
                *item = SelectItem::ExprWithAlias {
                    expr: Expr::Value(Literal::Null),
                    alias: Ident::new(name),
                };
            }
        }
        Some(query)
    }

    pub(crate) fn check_view_sources(&self, query: &Query, creating: bool) -> Result<()> {
        let check = visit_relations(query, |name| {
            let db = if name.0.len() == 2 {
                &name.0[0].value
            } else {
                self.schema()
            };
            if name.0.len() > 2
                || !self
                    .server
                    .permits("SELECT", db, &name.0.last().unwrap().value)
            {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        if check.is_continue() {
            return Ok(());
        }
        let stmt = Statement::Query(Box::new(query.clone()));
        if let Some(result) = self.column_access(&stmt, "SELECT") {
            if creating {
                return result;
            }
            if result.is_ok() {
                return Ok(());
            }
        }
        Err(if creating { DENIED_VIEW } else { INVALID_VIEW }.into())
    }

    pub(crate) fn updatable_view(&self, query: &Query, db: &str) -> bool {
        let mut query = query;
        let mut db = db.to_owned();
        for _ in 0..=self.views.size() {
            let Ok((target, _)) = writable_view(query, &db) else {
                return false;
            };
            let Ok(key) = self.table_key(&target) else {
                return false;
            };
            let Some(view) = self.views.get(&key) else {
                return self.tables.contains_key(&key);
            };
            query = &view.query;
            db = target.0[0].value.clone();
        }
        false
    }

    pub(crate) fn view_target(
        &self,
        key: &str,
        mutation: Mutation<'_>,
    ) -> Result<(ObjectName, ViewWrite)> {
        let mut actor = self.server.clone();
        let mut current = key.to_owned();
        let mut layers = Vec::new();
        let mut cascade = false;
        let target = loop {
            require(layers.len() < self.views.size(), INVALID_VIEW)?;
            let view = self.views.get(&current).ok_or(INVALID_VIEW)?;
            let (target, select) = writable_view(&view.query, schema::parts(&current).0)?;
            actor = actor.view_context(view)?;
            current = self.table_key(&target)?;
            cascade |= view.check == CheckOption::Cascaded;
            layers.push((
                select,
                cascade || view.check == CheckOption::Local,
                actor.clone(),
                current.clone(),
            ));
            if !self.views.contains_key(&current) {
                break target;
            }
        };
        let table = self.table(&current).map_err(|_| INVALID_VIEW)?;
        let mut scope = table.scope("");
        let mut fields: Vec<_> = (0..scope.len()).filter(|i| !table.hidden(*i)).collect();
        let mut filters = Vec::new();
        // Resolve each layer against the preceding projection. Positions always
        // refer to the base row, even for aliases or reordered view columns.
        let mut checks = Vec::new();
        for (select, checked, actor, source) in layers.into_iter().rev() {
            let (_, alias) = relation(&select.from[0].relation)?;
            for (owner, _) in &mut scope {
                *owner = alias.clone()
            }
            checks.push((actor, source, scope.clone(), select.selection.as_ref()));
            if let Some(filter) = &select.selection {
                filters.push((Term::bind(filter, &scope, &mut [].iter())?, checked));
            }
            if !matches!(select.projection.as_slice(), [SelectItem::Wildcard(_)]) {
                fields.clear();
                let mut projected = vec![(String::new(), String::from("\0")); scope.len()];
                for item in &select.projection {
                    let (expr, alias) = match item {
                        SelectItem::UnnamedExpr(expr) => (expr, None),
                        SelectItem::ExprWithAlias { expr, alias } => (expr, Some(&alias.value)),
                        _ => return Err(NOT_UPDATABLE.into()),
                    };
                    let i = col(&scope, expr)?;
                    require(!fields.contains(&i), NOT_UPDATABLE)?;
                    fields.push(i);
                    projected[i].1 = alias.unwrap_or(&scope[i].1).clone();
                }
                scope = projected;
            } else {
                for (i, (_, name)) in scope.iter_mut().enumerate() {
                    if !fields.contains(&i) {
                        *name = "\0".into();
                    }
                }
            }
        }
        // Field positions are stable across the layer scopes. Resolve the
        // caller's aliases once and check each effective account by source name.
        let mut reads = BTreeSet::new();
        let mut writes = Vec::new();
        let action = match mutation {
            Mutation::Insert { columns, .. } => {
                if columns.is_empty() {
                    writes.clone_from(&fields);
                } else {
                    for column in columns {
                        writes.push(col(&scope, &Expr::Identifier(column.clone()))?);
                    }
                }
                "INSERT"
            }
            Mutation::Modify {
                assignments,
                filter,
            } => {
                if let Some(filter) = filter {
                    read_fields(filter, &scope, &mut reads)?;
                }
                if let Some(assignments) = assignments {
                    for assignment in assignments {
                        let AssignmentTarget::ColumnName(target) = &assignment.target else {
                            return Err(NOT_UPDATABLE.into());
                        };
                        writes.push(col(&scope, &Expr::Identifier(single(target)?.clone()))?);
                        read_fields(&assignment.value, &scope, &mut reads)?;
                    }
                    "UPDATE"
                } else {
                    "DELETE"
                }
            }
        };
        for (actor, source, input, filter) in checks.into_iter().rev() {
            if let Some(filter) = filter {
                read_fields(filter, &input, &mut reads)?;
            }
            let (db, name) = schema::parts(&source);
            if let Mutation::Insert {
                replace, duplicate, ..
            } = mutation
            {
                require(
                    (!replace || actor.permits("DELETE", db, name))
                        && (!duplicate || actor.permits("UPDATE", db, name)),
                    INVALID_VIEW,
                )?;
            }
            let full_write = actor.permits(action, db, name);
            let full_read = reads.is_empty() || actor.permits("SELECT", db, name);
            if full_write && full_read {
                continue;
            }
            let grants = actor.column_grants(db, name);
            let allowed = |right: &str, i: usize| {
                grants.get(right).is_some_and(|columns| {
                    columns.iter().any(|n| n.eq_ignore_ascii_case(&input[i].1))
                })
            };
            require(
                full_write || (!writes.is_empty() && writes.iter().all(|&i| allowed(action, i))),
                INVALID_VIEW,
            )?;
            require(
                full_read || reads.iter().all(|&i| allowed("SELECT", i)),
                INVALID_VIEW,
            )?;
        }
        let (db, name) = schema::parts(key);
        Ok((
            target,
            ViewWrite {
                scope,
                fields,
                filters,
                message: format!("CHECK OPTION failed '{db}.{name}'"),
            },
        ))
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Mutation<'a> {
    Insert {
        columns: &'a [Ident],
        replace: bool,
        duplicate: bool,
    },
    Modify {
        assignments: Option<&'a [Assignment]>,
        filter: Option<&'a Expr>,
    },
}

fn read_fields(expr: &Expr, scope: &expr::Scope, reads: &mut BTreeSet<usize>) -> Result<()> {
    let result = visit_expressions(expr, |e| {
        let id = match e {
            Expr::Identifier(id) => id,
            Expr::CompoundIdentifier(ids) => ids.last().unwrap(),
            _ => return ControlFlow::Continue(()),
        };
        match col(scope, &Expr::Identifier(id.clone())) {
            Ok(i) => {
                reads.insert(i);
                ControlFlow::Continue(())
            }
            Err(err) => ControlFlow::Break(err),
        }
    });
    if let ControlFlow::Break(err) = result {
        return Err(err);
    }
    Ok(())
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) enum CheckOption {
    #[default]
    None,
    Local,
    Cascaded,
}
impl CheckOption {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::Local => "LOCAL",
            Self::Cascaded => "CASCADED",
        }
    }
}

pub(crate) struct ViewWrite {
    scope: expr::Scope,
    pub fields: Vec<usize>,
    filters: Vec<(Term, bool)>,
    message: String,
}

impl ViewWrite {
    pub fn scope(&self, alias: &str) -> expr::Scope {
        self.scope
            .iter()
            .map(|(_, name)| (alias.to_owned(), name.clone()))
            .collect()
    }
    pub fn visible(&self, row: &[Cell]) -> Result<bool> {
        for (filter, _) in &self.filters {
            if !filter.matches(row)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    pub fn accept(
        &self,
        row: &[Cell],
        ignore: bool,
        d: &mut diagnostics::Diagnostics,
    ) -> Result<bool> {
        for (filter, checked) in &self.filters {
            if *checked && !filter.matches(row)? {
                if ignore {
                    d.messages.push((1369, self.message.clone()));
                    return Ok(false);
                }
                return Err(format!("1369 HY000 {}", self.message));
            }
        }
        Ok(true)
    }
}

const NOT_UPDATABLE: &str = "1288 HY000 view is not updatable";
fn writable_view<'a>(q: &'a Query, db: &str) -> Result<(ObjectName, &'a Select)> {
    let SetExpr::Select(s) = &*q.body else {
        return Err(NOT_UPDATABLE.into());
    };
    let direct = matches!(s.projection.as_slice(), [SelectItem::Wildcard(_)])
        || s.projection.iter().all(|item| {
            matches!(
                item,
                SelectItem::UnnamedExpr(Expr::Identifier(_) | Expr::CompoundIdentifier(_))
                    | SelectItem::ExprWithAlias {
                        expr: Expr::Identifier(_) | Expr::CompoundIdentifier(_),
                        ..
                    }
            )
        });
    require(
        direct
            && s.from.len() == 1
            && s.from[0].joins.is_empty()
            && s.distinct.is_none()
            && matches!(&s.group_by,GroupByExpr::Expressions(e,_) if e.is_empty())
            && q.limit.is_none()
            && q.with.is_none()
            && s.having.is_none(),
        NOT_UPDATABLE,
    )?;
    relation(&s.from[0].relation)?;
    let TableFactor::Table { name, .. } = &s.from[0].relation else {
        return Err(NOT_UPDATABLE.into());
    };
    let mut base = name.clone();
    if base.0.len() == 1 {
        base.0.insert(0, Ident::new(db));
    }
    Ok((base, s))
}
