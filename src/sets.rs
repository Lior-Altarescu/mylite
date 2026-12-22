use super::*;
use std::collections::{BTreeMap, BTreeSet};
impl Database {
    // Validate each WITH list independently so an inner query can still
    // shadow an outer CTE, table or view.
    pub(super) fn check_cte_names(with: &With) -> Result<()> {
        let mut names = BTreeSet::new();
        for cte in &with.cte_tables {
            require(names.insert(cte.alias.name.value.to_ascii_lowercase()),
                "1066 42000 Not unique table/alias")?;
        }
        Ok(())
    }

    fn materialize(&mut self, alias: &TableAlias, q: &Query, args: &mut Args) -> Result<()> {
        let (names, rows) = self.select_rows(q, args, true)?;
        self.install_cte(alias, names, rows, self.set_types(q))
    }

    pub(super) fn install_cte(&mut self, alias: &TableAlias, mut names: Vec<String>, rows: Vec<Row>, types: Vec<WireType>) -> Result<()> {
        if !alias.columns.is_empty() {
            require(names.len() == alias.columns.len(), "1353 HY000 CTE column count mismatch")?;
            names = alias.columns.iter().map(|c| c.name.value.clone()).collect();
        }
        let mut seen = BTreeSet::new();
        require(names.iter().all(|n| seen.insert(n.to_ascii_lowercase())),
            "1060 42S21 Duplicate column name")?;
        let name = schema::key(self.schema(), &alias.name.value);
        self.views.remove_mut(&name);
        let mut table = Table::virtual_table(&names.iter().map(String::as_str).collect::<Vec<_>>(), rows);
        if types.len() == names.len() {
            table.projected_types = Some(std::rc::Rc::new(types));
        }
        self.tables.insert_mut(name, table);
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
            q.order_by.is_none() && q.offset.is_none(),
            "recursive UNION modifiers unsupported",
        )?;
        let mut branch = q.clone();
        branch.limit = None;
        branch.body = left.clone();
        self.materialize(alias, &branch, args)?;
        let key = schema::key(self.schema(), name);
        let seed = self.table(&key)?;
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
        // LIMIT applies to the union, including the seed. Count placeholders
        // without executing a recursive step when the seed fills the limit.
        let mut step_args = 0;
        let _ = visit_expressions(&**right, |e| {
            if matches!(e, Expr::Value(Literal::Placeholder(p)) if p == "?") {
                step_args += 1;
            }
            std::ops::ControlFlow::<()>::Continue(())
        });
        let mut tail = initial.clone();
        for _ in 0..step_args {
            tail.next().ok_or("missing parameter")?;
        }
        let (limit, _) = query::page_bounds(q, &mut tail)?;
        for level in 0..=1000 {
            interrupt::check()?;
            if rows.len() >= limit {
                rows.truncate(limit);
                break;
            }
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
                break;
            }
            require(level < 1000, "3636 HY000 Recursive query aborted")?;
            rows.extend_from_slice(&batch);
            self.tables
                .insert_mut(key.clone(), Table::virtual_table(&names, batch));
        }
        *args = tail;
        self.tables.insert_mut(key.clone(), Table::virtual_table(&names, rows));
        Ok(true)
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
            Self::check_cte_names(&with)?;
            for c in with.cte_tables {
                if with.recursive && db.recursive_union(&c.alias, &c.query, args)? {
                    continue;
                }
                db.materialize(&c.alias, &c.query, args)?;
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
            op,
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
        let (other, mut tail) = branch(right)?;
        require(
            names.len() == other.len(),
            "1222 21000 different number of columns",
        )?;
        require(
            matches!(set_quantifier, SetQuantifier::All | SetQuantifier::Distinct | SetQuantifier::None),
            "unsupported set quantifier",
        )?;
        coercion::align_columns(&mut rows, &mut tail, names.len(), &self.set_types(q))?;
        let all = *set_quantifier == SetQuantifier::All;
        if *op == SetOperator::Union {
            rows.append(&mut tail);
        }
        if !all {
            let mut seen = BTreeSet::new();
            rows.retain(|r| seen.insert(r.clone()));
        }
        if *op != SetOperator::Union {
            let mut counts = BTreeMap::new();
            for row in tail {
                *counts.entry(row).or_insert(0usize) += 1;
            }
            rows.retain(|r| {
                let matched = counts.get_mut(r).is_some_and(|n| {
                    if *n == 0 {
                        return false;
                    }
                    *n -= 1;
                    true
                });
                matched == (*op == SetOperator::Intersect)
            });
        }
        let scope = names.iter().map(|n| (String::new(), n.clone())).collect();
        if let Some(order) = &q.order_by {
            for e in order.exprs.iter().rev() {
                let i = match query::ordinal(&e.expr, names.len(), "order")? {
                    Some(i) => i,
                    None => col(&scope, &e.expr)?,
                };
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
        if let Some(t) = correlated(self, e, s, args)? {
            return Ok(t);
        }
        self.basic_subterm(e, s, args)
    }
    fn basic_subterm(&self, e: &Expr, s: &Scope, args: &mut Args) -> Result<Term> {
        match e {
            _ if tuple::query_predicate(e) => {
                tuple::predicate(e, Some(self), s, args)
            }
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
            Expr::AnyOp { left, compare_op, right, .. } | Expr::AllOp { left, compare_op, right } => {
                let q = quantified_query(right)?;
                check_membership_limit(q)?;
                let lhs = self.subterm(left, s, args)?;
                let (names, rows) = self.select_rows(q, args, true)?;
                require(names.len() == 1, "1241 21000 Operand should contain 1 column(s)")?;
                Ok(Term::Quantified(
                    Box::new(lhs), compare_op.clone(), rows.into_iter().flatten().collect(),
                    matches!(e, Expr::AllOp { .. }),
                ))
            }
            Expr::InSubquery {
                expr,
                subquery,
                negated,
            } => {
                check_membership_limit(subquery)?;
                if let Some(lhs) = tuple::fields(expr, Some(self), s, args)? {
                    let (names, rows) = self.select_rows(subquery, args, true)?;
                    require(names.len() == lhs.len(), "1241 21000 Operand should contain the same number of columns")?;
                    let terms = rows.into_iter().map(|r| r.into_iter().map(Term::Const).collect()).collect();
                    return Ok(Term::RowIn(lhs, terms, *negated));
                }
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
            _ => Term::bind_query(Some(self), e, s, args),
        }
    }
}
// Convert inclusive SQL frame bounds to half-open partition offsets.
mod frame;

pub(super) fn window(
    name: &str,
    fields: &[usize],
    frame: Option<&WindowFrame>,
    keys: &[usize],
    order: &[(usize, bool)],
    rows: &[Row],
    distance: usize,
    fallback: &Cell,
) -> Result<Vec<Cell>> {
    let field = fields.first().copied();
    let frame = frame::Frame::bind(frame, order, rows)?;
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
            if let Some(cmp) = frame.compare(a, b) {
                return cmp;
            }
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
        // Integer totals and non-null counts are differences of prefix
        // values. Avoid materializing a copy of every overlapping frame.
        let mut prefix = vec![(0i128, 0i128)];
        if matches!(name, "COUNT" | "SUM" | "AVG") {
            for &id in ids.iter() {
                let (sum, count) = *prefix.last().unwrap();
                let delta = match field.map(|k| &rows[id][k]) {
                    Some(Cell::Null) => (0, 0),
                    Some(Cell::Num(n)) => (*n as i128, 1),
                    _ if name == "COUNT" => (0, 1),
                    _ => break,
                };
                prefix.push((sum + delta.0, count + delta.1));
            }
        }
        let mut moments = query::statistic(name).then(query::Moments::default);
        let mut peer_end = 0;
        // Both frame boundaries move forward. Keep only potential extrema.
        let mut candidates = std::collections::VecDeque::<usize>::new();
        let mut scanned = 0;
        let (mut rank, mut dense) = (1, 1);
        for (i, &id) in ids.iter().enumerate() {
            interrupt::check()?;
            if i > 0 && !cmp(&id, &ids[i - 1]).is_eq() {
                rank = i + 1;
                dense += 1
            }
            if name == "NTILE" {
                // The remainder goes to the earliest buckets.
                let size = ids.len() / distance;
                let large = ids.len() % distance;
                let cutoff = large * (size + 1);
                let bucket = if i < cutoff { i / (size + 1) }
                    else { large + (i - cutoff) / size };
                result[id] = Cell::Num(bucket as i64 + 1);
                continue;
            }
            if matches!(name, "PERCENT_RANK" | "CUME_DIST") {
                use rust_decimal::{Decimal, prelude::FromPrimitive};
                let ratio = if name == "CUME_DIST" {
                    if i >= peer_end {
                        peer_end = i + 1;
                        while peer_end < ids.len() && cmp(&id, &ids[peer_end]).is_eq() {
                            peer_end += 1;
                        }
                    }
                    peer_end as f64 / ids.len() as f64
                } else {
                    (rank - 1) as f64 / (ids.len() - 1).max(1) as f64
                };
                result[id] = Cell::Real(Decimal::from_f64(ratio).unwrap());
                continue;
            }
            if matches!(name, "LAG" | "LEAD") {
                let offset = if name == "LAG" {
                    i.checked_sub(distance)
                } else {
                    i.checked_add(distance)
                };
                let k = field.ok_or("expected column")?;
                result[id] = offset.and_then(|pos| ids.get(pos))
                    .map_or_else(|| fallback.clone(), |&other| rows[other][k].clone());
                continue;
            }
            if moments.is_some() || matches!(name, "JSON_ARRAYAGG" | "JSON_OBJECTAGG" | "SUM" | "COUNT" | "AVG" | "MIN" | "MAX" | "FIRST_VALUE" | "LAST_VALUE" | "NTH_VALUE") {
                if i >= peer_end {
                    peer_end = i + 1;
                    while peer_end < ids.len() && cmp(&id, &ids[peer_end]).is_eq() {
                        peer_end += 1;
                    }
                }
                let (start, end) = frame.bounds(ids, i, rank - 1, peer_end)?;
                let slice = &ids[start..end];
                result[id] = if let Some(state) = &mut moments {
                    state.slide(name, start, end, ids, rows, field.ok_or("expected column")?)?
                } else if matches!(name, "JSON_ARRAYAGG" | "JSON_OBJECTAGG") {
                    let mut json = document::JsonGroup::default();
                    for &index in slice {
                        interrupt::check()?;
                        let row = &rows[index];
                        match fields {
                            [key, value] => json.push(Some(&row[*key]), &row[*value])?,
                            [value] => json.push(None, &row[*value])?,
                            _ => return Err("invalid JSON window arguments".into()),
                        }
                    }
                    json.finish()
                } else if matches!(name, "FIRST_VALUE" | "LAST_VALUE" | "NTH_VALUE") {
                    let at = match name {
                        "FIRST_VALUE" => slice.first(),
                        "NTH_VALUE" => slice.get(distance - 1),
                        _ => slice.last(),
                    };
                    let k = field.ok_or("expected column")?;
                    at.map_or(Cell::Null, |&j| rows[j][k].clone())
                } else if prefix.len() == ids.len() + 1 {
                    let sum = prefix[end].0 - prefix[start].0;
                    let count = prefix[end].1 - prefix[start].1;
                    query::integer_total(name, sum, count)
                } else if matches!(name, "MIN" | "MAX") {
                    let k = field.ok_or("expected column")?;
                    while candidates.front().is_some_and(|&pos| pos < start) {
                        candidates.pop_front();
                    }
                    for pos in scanned.max(start)..end {
                        let value = &rows[ids[pos]][k];
                        if *value == Cell::Null {
                            continue;
                        }
                        while candidates.back().is_some_and(|&prev| {
                            let old = &rows[ids[prev]][k];
                            if name == "MIN" { old > value } else { old < value }
                        }) {
                            candidates.pop_back();
                        }
                        candidates.push_back(pos);
                    }
                    scanned = end;
                    candidates.front().map_or(Cell::Null, |&pos| rows[ids[pos]][k].clone())
                } else {
                    let k = field.ok_or("expected column")?;
                    query::aggregate_cells(name, slice.iter().map(|&j| &rows[j][k]))?
                };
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

// This visitor only decides whether a query might depend on the current row.
// The binder resolves names against the actual inner scope after materializing
// views, derived tables and CTEs. Unknown sources cannot rule out dependence.
struct Dependency<'a> {
    db: &'a Database,
    outer: &'a Scope,
    locals: Vec<Scope>,
}
use std::ops::ControlFlow;
impl Visitor for Dependency<'_> {
    type Break = ();
    fn pre_visit_query(&mut self, q: &Query) -> ControlFlow<()> {
        let mut local = vec![];
        if let SetExpr::Select(select) = &*q.body {
            for from in &select.from {
                for source in std::iter::once(&from.relation).chain(from.joins.iter().map(|j| &j.relation)) {
                    if let Ok((key, alias)) = self.db.resolve_table(source) {
                        if q.with.is_none() && self.db.catalog.is_none() && !self.db.views.contains_key(&key) {
                            if let Some(table) = self.db.tables.get(&key) {
                                let owner = if matches!(source, TableFactor::Table { alias: Some(_), .. }) {
                                    alias
                                } else {
                                    key
                                };
                                local.extend(table.scope(&owner));
                            }
                        }
                    }
                }
            }
        }
        self.locals.push(local);
        ControlFlow::Continue(())
    }
    fn post_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
        self.locals.pop();
        ControlFlow::Continue(())
    }
    fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
        if !self.locals.is_empty() && owns_name(self.outer, e) && !self.locals.iter().rev().any(|scope| owns_name(scope, e)) {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }
}
fn quantified_query(mut expr: &Expr) -> Result<&Query> {
    while let Expr::Nested(inner) = expr {
        expr = inner;
    }
    match expr {
        Expr::Subquery(q) => Ok(q),
        _ => Err("1064 42000 Expected subquery after ANY, SOME or ALL".into()),
    }
}

fn check_membership_limit(q: &Query) -> Result<()> {
    require(q.limit.is_none() && q.offset.is_none(),
        "1235 42000 LIMIT with IN/ALL/ANY/SOME subquery is unsupported")
}

fn correlated(db: &Database, e: &Expr, s: &Scope, args: &mut Args) -> Result<Option<Term>> {
    if s.is_empty() {
        return Ok(None);
    }
    let mut dependency = Dependency { db, outer: s, locals: vec![] };
    let progress = match e {
        Expr::AnyOp { right, .. } | Expr::AllOp { right, .. } => {
            Visit::visit(quantified_query(right)?, &mut dependency)
        }
        Expr::Exists { subquery: q, .. } | Expr::Subquery(q) => Visit::visit(q, &mut dependency),
        Expr::InSubquery { .. } => Visit::visit(e, &mut dependency),
        _ if tuple::query_predicate(e) => Visit::visit(e, &mut dependency),
        _ => return Ok(None),
    };
    if progress.is_continue() {
        return Ok(None);
    }
    let expr = e.clone();
    let mut params = vec![];
    let progress = visit_expressions(&expr, |e| {
        if matches!(e, Expr::Value(Literal::Placeholder(p)) if p == "?") {
            let Some(v) = args.next() else { return ControlFlow::Break(()) };
            params.push(v.clone());
        }
        ControlFlow::Continue(())
    });
    require(progress.is_continue(), "missing parameter")?;
    let db = db.clone();
    let scope = std::rc::Rc::new(s.clone());
    Ok(Some(Term::Dependent(std::rc::Rc::new(move |row| {
        let mut local = db.clone();
        local.outer_rows.push((scope.clone(), std::rc::Rc::new(row.to_vec())));
        let mut it = params.iter();
        let result = local.basic_subterm(&expr, &scope, &mut it)?.eval(row)?;
        require(it.next().is_none(), "correlated parameter mismatch")?;
        Ok(result)
    }))))
}
