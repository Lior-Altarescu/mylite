use super::*;

type Fields = Vec<(String, WireType)>;
type Ctes = BTreeMap<String, Rc<Fields>>;

// Only inspect schema. In particular, preparing a statement must not invoke
// session functions or execute a lateral source with made-up parameters.
impl Database {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn result_columns(&self, q: &Query) -> Fields {
        let mut fields = self.describe_query(q, &Ctes::new(), false).unwrap_or_default();
        for (_,ty) in &mut fields {
            if ty.code == 0 { *ty = WireType::new(253,65535); }
        }
        fields
    }

    pub(crate) fn set_types(&self, q: &Query) -> Vec<WireType> {
        self.describe_query(q, &Ctes::new(), true).unwrap_or_default()
            .into_iter().map(|(_,ty)|ty).collect()
    }

    fn describe_query(&self, q: &Query, inherited: &Ctes, in_set: bool) -> Option<Fields> {
        let mut local;
        let ctes = if let Some(with) = &q.with {
            local = inherited.clone();
            for cte in &with.cte_tables {
                let mut fields = self.describe_query(&cte.query, &local, true)?;
                rename(&mut fields, &cte.alias)?;
                local.insert(schema::key(self.schema(), &cte.alias.name.value), Rc::new(fields));
            }
            &local
        } else {
            inherited
        };
        self.describe_body(&q.body, ctes, in_set)
    }

    fn describe_body(&self, body: &SetExpr, ctes: &Ctes, in_set: bool) -> Option<Fields> {
        let s = match body {
            SetExpr::Select(s) => s,
            SetExpr::Query(inner) => return self.describe_query(inner, ctes, in_set),
            SetExpr::SetOperation { left, right, .. } => {
                let mut fields = self.describe_body(left, ctes, true)?;
                let rhs = self.describe_body(right, ctes, true)?;
                if fields.len() != rhs.len() { return None; }
                for ((_, ty), (_, other)) in fields.iter_mut().zip(rhs) {
                    *ty = ty.set_type(other);
                }
                return Some(fields);
            }
            _ => return None,
        };
        // Code zero is an internal unknown, distinct from a declared string.
        let fallback = WireType::new(0, 0);
        let mut scope = vec![];
        let mut types = vec![];
        let mut hidden = vec![];
        let mut star = vec![];
        for from in &s.from {
            let first = (&from.relation, None);
            for (factor, op) in std::iter::once(first).chain(from.joins.iter()
                .map(|j| (&j.relation, Some(&j.join_operator)))) {
                let start = scope.len();
                let (owner, fields) = if let TableFactor::Derived { subquery, alias, .. } = factor {
                    let alias = alias.as_ref()?;
                    let mut fields = self.describe_query(subquery, ctes, in_set)?;
                    rename(&mut fields, alias)?;
                    (alias.name.value.clone(), fields)
                } else {
                    if self.catalog.is_some() { return None; }
                    let (key, alias) = self.resolve_table(factor).ok()?;
                    let owner = if matches!(factor, TableFactor::Table {alias: Some(_), ..}) {
                        alias
                    } else { key.clone() };
                    let fields = if let Some(source) = ctes.get(&key) {
                        source.as_ref().clone()
                    } else if let Some(view) = self.views.get(&key) {
                        self.view_context(&key).describe_query(view, &Ctes::new(), in_set)?
                    } else {
                        let table = self.tables.get(&key)?;
                        table.scope(&owner).into_iter().enumerate().map(|(i, (_, name))| {
                            hidden.push(table.hidden(i));
                            let ty = table.wire_type(&name).unwrap_or(fallback);
                            (name, ty)
                        }).collect()
                    };
                    (owner, fields)
                };
                for (name, ty) in fields {
                    scope.push((owner.clone(), name));
                    types.push(ty);
                }
                hidden.resize(scope.len(), false);
                match op {
                    Some(JoinOperator::Inner(c) | JoinOperator::LeftOuter(c) | JoinOperator::RightOuter(c))
                        if matches!(c, JoinConstraint::Using(_) | JoinConstraint::Natural) => {
                        common_keys(c, &mut scope, &hidden, &mut star, start,
                            matches!(op, Some(JoinOperator::RightOuter(_)))).ok()?;
                    }
                    _ => star.extend(start..scope.len()),
                }
            }
        }
        let mut result = vec![];
        for item in &s.projection {
            let (expr, alias) = match item {
                SelectItem::ExprWithAlias { expr, alias } => (expr, Some(alias.value.clone())),
                SelectItem::UnnamedExpr(expr) => (expr, None),
                SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..) => {
                    // Reuse execution's wildcard order, including qualified USING keys.
                    let expanded = projection(&hidden, &star, std::slice::from_ref(item),
                        &scope, self, &mut [].iter(), true).ok()?;
                    for (label, field) in expanded {
                        let Output::Field(i) = field else { return None };
                        result.push((label, types[i]));
                    }
                    continue;
                }
            };
            let (name, ty) = match col(&scope, expr) {
                Ok(i) => (scope[i].1.clone(), types[i]),
                Err(_) if in_set => (expr.to_string(), WireType::literal(expr).unwrap_or(fallback)),
                Err(_) => (expr.to_string(), fallback),
            };
            result.push((alias.unwrap_or(name), ty));
        }
        Some(result)
    }
}

fn rename(fields: &mut Fields, alias: &TableAlias) -> Option<()> {
    if !alias.columns.is_empty() {
        if fields.len() != alias.columns.len() { return None; }
        for ((name, _), column) in fields.iter_mut().zip(&alias.columns) {
            *name = column.name.value.clone();
        }
    }
    Some(())
}
