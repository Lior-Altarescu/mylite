use super::*;
use std::collections::{BTreeMap, BTreeSet};
impl Database {
    fn materialize(&mut self, alias: &TableAlias, q: &Query, args: &mut Args) -> Result<()> {
        let (mut names, rows) = self.select_rows(q, args, false)?;
        if !alias.columns.is_empty() {
            require(names.len() == alias.columns.len(), "column count mismatch")?;
            names = alias.columns.iter().map(|c| c.name.value.clone()).collect();
        }
        let name = alias.name.value.clone();
        self.views.remove_mut(&name);
        self.tables.insert_mut(
            name,
            Table::virtual_table(&names.iter().map(String::as_str).collect::<Vec<_>>(), rows),
        );
        Ok(())
    }

    // Feed the previous iteration's rows to the recursive branch, never the entire history.
    fn recursive_union(&mut self, alias: &TableAlias, q: &Query, args: &mut Args) -> Result<bool> {
        let SetExpr::SetOperation {
            op: SetOperator::Union,
            left,
            right,
            set_quantifier,
        } = &*q.body
        else {
            return Ok(false);
        };
        let SetExpr::Select(step) = &**right else {
            return Ok(false);
        };
        let name = &alias.name.value;
        if !step.from.iter().any(|t|matches!(&t.relation,TableFactor::Table{name:n,..} if n.0.len()==1&&n.0[0].value==*name)){return Ok(false)}
        require(
            q.limit.is_none() && q.order_by.is_none() && q.offset.is_none(),
            "recursive UNION modifiers unsupported",
        )?;
        let mut branch = q.clone();
        branch.body = left.clone();
        self.materialize(alias, &branch, args)?;
        let seed = self.table(name)?;
        let scope = seed.scope(name);
        let names = scope.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>();
        let mut rows = seed.rows.iter().map(|(_, r)| r.clone()).collect::<Vec<_>>();
        let mut seen = BTreeSet::new();
        let distinct = *set_quantifier != SetQuantifier::All;
        if distinct {
            rows.retain(|r| seen.insert(r.clone()));
        }
        branch.body = right.clone();
        let initial = args.clone();
        for level in 0..=1000 {
            *args = initial.clone();
            let (cols, mut batch) = self.select_rows(&branch, args, false)?;
            require(
                cols.len() == names.len(),
                "1222 21000 different number of columns",
            )?;
            if distinct {
                batch.retain(|r| seen.insert(r.clone()));
            }
            if batch.is_empty() {
                self.tables
                    .insert_mut(name.clone(), Table::virtual_table(&names, rows));
                return Ok(true);
            }
            require(level < 1000, "3636 HY000 Recursive query aborted")?;
            rows.extend_from_slice(&batch);
            self.tables
                .insert_mut(name.clone(), Table::virtual_table(&names, batch));
        }
        Err("3636 HY000 Recursive query aborted".into())
    }
    pub(super) fn expand_sources(
        &self,
        q: &Query,
        args: &mut Args,
        arrays: bool,
    ) -> Result<(Vec<String>, Vec<Row>)> {
        let mut db = self.clone();
        let mut q = q.clone();
        if let Some(with) = q.with.take() {
            for c in with.cte_tables {
                if with.recursive && db.recursive_union(&c.alias, &c.query, args)? {
                    continue;
                }
                db.materialize(&c.alias, &c.query, args)?;
            }
        }
        if let SetExpr::Select(s) = &mut *q.body {
            for from in &mut s.from {
                for f in std::iter::once(&mut from.relation)
                    .chain(from.joins.iter_mut().map(|j| &mut j.relation))
                {
                    if let TableFactor::Derived {
                        lateral: false,
                        subquery,
                        alias: Some(alias),
                    } = f
                    {
                        db.materialize(alias, subquery, args)?;
                        *f = TableFactor::Table {
                            name: ObjectName(vec![alias.name.clone()]),
                            alias: None,
                            args: None,
                            with_hints: vec![],
                            version: None,
                            with_ordinality: false,
                            partitions: vec![],
                            json_path: None,
                        };
                    }
                }
            }
        }
        db.select_rows(&q, args, arrays)
    }
    pub(super) fn union_rows(
        &self,
        q: &Query,
        args: &mut Args,
        arrays: bool,
    ) -> Result<(Vec<String>, Vec<Row>)> {
        let SetExpr::SetOperation {
            op: SetOperator::Union,
            set_quantifier,
            left,
            right,
        } = &*q.body
        else {
            return Err("expected UNION".into());
        };
        let mut part = q.clone();
        part.limit = None;
        part.offset = None;
        part.order_by = None;
        plain(&part)?;
        let mut branch = |body: &SetExpr| {
            if let SetExpr::Query(nested) = body {
                return self.select_rows(nested, args, arrays);
            }
            part.body = Box::new(body.clone());
            self.select_rows(&part, args, arrays)
        };
        let (names, mut rows) = branch(left)?;
        let (other, tail) = branch(right)?;
        require(
            names.len() == other.len(),
            "1222 21000 different number of columns",
        )?;
        rows.extend(tail);
        if *set_quantifier != SetQuantifier::All {
            let mut seen = BTreeSet::new();
            rows.retain(|r| seen.insert(r.clone()));
        }
        let scope = names.iter().map(|n| (String::new(), n.clone())).collect();
        if let Some(order) = &q.order_by {
            for e in order.exprs.iter().rev() {
                let i = col(&scope, &e.expr)?;
                rows.sort_by(|a, b| {
                    if e.asc == Some(false) {
                        b[i].cmp(&a[i])
                    } else {
                        a[i].cmp(&b[i])
                    }
                });
            }
        }
        super::query::paginate(q, args, &mut rows)?;
        Ok((names, rows))
    }
    pub(super) fn subterm(&self, e: &Expr, s: &Scope, args: &mut Args) -> Result<Term> {
        if let Some(t) = correlated(self, e, s)? {
            return Ok(t);
        }
        self.basic_subterm(e, s, args)
    }
    fn basic_subterm(&self, e: &Expr, s: &Scope, args: &mut Args) -> Result<Term> {
        match e {
            Expr::Subquery(q) => {
                let (names, rows) = self.select_rows(q, args, true)?;
                require(
                    names.len() == 1,
                    "1241 21000 operand should contain one column",
                )?;
                require(
                    rows.len() <= 1,
                    "1242 21000 Subquery returns more than 1 row",
                )?;
                Ok(Term::Const(
                    rows.into_iter().flatten().next().unwrap_or(Cell::Null),
                ))
            }
            Expr::Exists { subquery, negated } => Ok(Term::Const(Cell::Num(
                (self.select_rows(subquery, args, true)?.1.is_empty() == *negated) as i64,
            ))),
            Expr::InSubquery {
                expr,
                subquery,
                negated,
            } => {
                let lhs = self.subterm(expr, s, args)?;
                let (names, rows) = self.select_rows(subquery, args, true)?;
                require(
                    names.len() == 1,
                    "1241 21000 operand should contain one column",
                )?;
                Ok(Term::In(
                    Box::new(lhs),
                    rows.into_iter().flatten().map(Term::Const).collect(),
                    *negated,
                ))
            }
            Expr::BinaryOp { left, op, right }
                if matches!(&**right, Expr::Subquery(_))
                    || matches!(&**left, Expr::Subquery(_))
                    || matches!(op, BinaryOperator::And | BinaryOperator::Or) =>
            {
                Ok(Term::Binary(
                    Box::new(self.subterm(left, s, args)?),
                    op.clone(),
                    Box::new(self.subterm(right, s, args)?),
                ))
            }
            _ => Term::bind(e, s, args),
        }
    }
}
pub(super) fn window(
    name: &str,
    field: Option<usize>,
    w: &WindowSpec,
    scope: &Scope,
    rows: &[Row],
) -> Result<Vec<Cell>> {
    require(
        w.window_name.is_none()
            && w.window_frame.as_ref().is_none_or(|f| {
                matches!(f.start_bound, WindowFrameBound::Preceding(None))
                    && matches!(f.end_bound, None | Some(WindowFrameBound::CurrentRow))
            }),
        "unsupported window frame",
    )?;
    let keys = w
        .partition_by
        .iter()
        .map(|e| col(scope, e))
        .collect::<Result<Vec<_>>>()?;
    let order = w
        .order_by
        .iter()
        .map(|e| Ok((col(scope, &e.expr)?, e.asc.unwrap_or(true))))
        .collect::<Result<Vec<_>>>()?;
    let mut groups = BTreeMap::<Row, Vec<usize>>::new();
    for (i, r) in rows.iter().enumerate() {
        groups
            .entry(keys.iter().map(|&k| r[k].clone()).collect())
            .or_default()
            .push(i);
    }
    let mut result = vec![Cell::Null; rows.len()];
    for ids in groups.values_mut() {
        let cmp = |&a: &usize, &b: &usize| {
            order
                .iter()
                .map(|&(k, asc)| {
                    if asc {
                        rows[a][k].cmp(&rows[b][k])
                    } else {
                        rows[b][k].cmp(&rows[a][k])
                    }
                })
                .find(|c| !c.is_eq())
                .unwrap_or(std::cmp::Ordering::Equal)
        };
        ids.sort_by(cmp);
        let (mut rank, mut dense) = (1, 1);
        for (i, &id) in ids.iter().enumerate() {
            if i > 0 && !cmp(&id, &ids[i - 1]).is_eq() {
                rank = i + 1;
                dense += 1
            }
            if matches!(name, "LAG" | "LEAD") {
                let offset = if name == "LAG" {
                    i.wrapping_sub(1)
                } else {
                    i + 1
                };
                if let Some(&other) = ids.get(offset) {
                    result[id] = rows[other][field.ok_or("expected column")?].clone();
                }
                continue;
            }
            if matches!(name, "SUM" | "COUNT" | "AVG" | "MIN" | "MAX") {
                let mut end = i + 1;
                if !w
                    .window_frame
                    .as_ref()
                    .is_some_and(|f| f.units == WindowFrameUnits::Rows)
                {
                    while end < ids.len() && cmp(&id, &ids[end]).is_eq() {
                        end += 1;
                    }
                }
                let group = ids[..end]
                    .iter()
                    .map(|&i| rows[i].clone())
                    .collect::<Vec<_>>();
                result[id] = query::aggregate(name, field, &group)?;
                continue;
            }
            result[id] = Cell::Num(match name {
                "RANK" => rank,
                "DENSE_RANK" => dense,
                _ => i + 1,
            } as i64);
        }
    }
    Ok(result)
}

// Bind qualified references from the enclosing WHERE scope as typed parameters.
// Uncorrelated subqueries remain evaluated once by subterm.
fn capture(e: &mut Expr, outer: &Scope, inner: &[String], bindings: &mut Vec<usize>) -> Result<()> {
    match e {
        Expr::CompoundIdentifier(parts)
            if parts.len() == 2
                && !inner.contains(&parts[0].value)
                && outer.iter().any(|(owner, _)| owner == &parts[0].value) =>
        {
            bindings.push(col(outer, e)?);
            *e = Expr::Value(Literal::Placeholder("?".into()));
        }
        Expr::BinaryOp { left, right, .. } => {
            capture(left, outer, inner, bindings)?;
            capture(right, outer, inner, bindings)?;
        }
        Expr::Nested(e) | Expr::IsNull(e) | Expr::IsNotNull(e) | Expr::UnaryOp { expr: e, .. } => {
            capture(e, outer, inner, bindings)?
        }
        _ => {}
    }
    Ok(())
}
fn correlated(db: &Database, e: &Expr, s: &Scope) -> Result<Option<Term>> {
    if s.is_empty() {
        return Ok(None);
    }
    let mut expr = e.clone();
    let q = match &mut expr {
        Expr::Subquery(q)
        | Expr::Exists { subquery: q, .. }
        | Expr::InSubquery { subquery: q, .. } => q,
        _ => return Ok(None),
    };
    let SetExpr::Select(select) = &mut *q.body else {
        return Ok(None);
    };
    let Some(filter) = &mut select.selection else {
        return Ok(None);
    };
    let inner = select
        .from
        .iter()
        .flat_map(|f| std::iter::once(&f.relation).chain(f.joins.iter().map(|j| &j.relation)))
        .filter_map(|r| relation(r).ok().map(|(_, a)| a))
        .collect::<Vec<_>>();
    let mut cols = vec![];
    capture(filter, s, &inner, &mut cols)?;
    if cols.is_empty() {
        return Ok(None);
    }
    let db = db.clone();
    let scope = s.clone();
    Ok(Some(Term::Dependent(std::rc::Rc::new(move |row| {
        let args = cols
            .iter()
            .map(|&i| match &row[i] {
                Cell::Num(n) => json!(n),
                v => v.json(),
            })
            .collect::<Vec<_>>();
        let mut it = args.iter();
        let result = db.basic_subterm(&expr, &scope, &mut it)?.eval(row)?;
        require(it.next().is_none(), "correlated parameter mismatch")?;
        Ok(result)
    }))))
}
