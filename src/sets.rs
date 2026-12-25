mod analytic;
pub(super) use analytic::Analytic;
mod range;
pub(crate) mod union;
use super::*;
use std::collections::{BTreeMap, BTreeSet};
impl Database {
    fn materialize(&mut self, alias: &TableAlias, q: &Query, args: &mut Args) -> Result<()> {
        let mut types = Vec::new();
        let (mut names, rows) = self.select_with_types(q, args, false, Some(&mut types), &[])?;
        if !alias.columns.is_empty() {
            require(names.len() == alias.columns.len(), "column count mismatch")?;
            names = alias.columns.iter().map(|c| c.name.value.clone()).collect();
        }
        let name = schema::key(self.schema(), &alias.name.value);
        self.views.remove_mut(&name);
        let mut table =
            Table::virtual_table(&names.iter().map(String::as_str).collect::<Vec<_>>(), rows);
        table.set_projected_types(types);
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
            q.limit.is_none() && q.order_by.is_none() && q.offset.is_none(),
            "recursive UNION modifiers unsupported",
        )?;
        let mut branch = q.clone();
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
                    .insert_mut(key.clone(), Table::virtual_table(&names, rows));
                return Ok(true);
            }
            require(level < 1000, "3636 HY000 Recursive query aborted")?;
            rows.extend_from_slice(&batch);
            self.tables
                .insert_mut(key.clone(), Table::virtual_table(&names, batch));
        }
        Err("3636 HY000 Recursive query aborted".into())
    }
    pub(super) fn expand_sources(
        &self,
        q: &Query,
        args: &mut Args,
        arrays: bool,
        labels: &[(usize, String)],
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
        db.select_with_types(&q, args, arrays, None, labels)
    }
    pub(super) fn union_rows(
        &self,
        q: &Query,
        args: &mut Args,
        arrays: bool,
        labels: &[(usize, String)],
    ) -> Result<(Vec<String>, Vec<Row>)> {
        let columns = union::columns(self, &q.body);
        self.union_rows_as(q, args, arrays, labels, columns.as_deref())
    }

    fn union_rows_as(
        &self,
        q: &Query,
        args: &mut Args,
        arrays: bool,
        labels: &[(usize, String)],
        columns: Option<&[union::Column]>,
    ) -> Result<(Vec<String>, Vec<Row>)> {
        let SetExpr::SetOperation {
            op,
            set_quantifier,
            left,
            right,
        } = &*q.body
        else {
            return Err("expected set operation".into());
        };
        let mut part = q.clone();
        part.limit = None;
        part.offset = None;
        part.order_by = None;
        plain(&part)?;
        let mut branch = |body: &SetExpr, labels: &[(usize, String)]| {
            if let SetExpr::Query(nested) = body {
                return self.select_with_types(nested, args, arrays, None, labels);
            }
            part.body = Box::new(body.clone());
            // A flat UNION ALL chain has one common result type. Converting
            // an intermediate pair first could add decimal zeros to text.
            if columns.is_some() && matches!(body, SetExpr::SetOperation {
                op: SetOperator::Union, set_quantifier: SetQuantifier::All, ..
            }) {
                return self.union_rows_as(&part, args, arrays, labels, columns);
            }
            self.select_with_types(&part, args, arrays, None, labels)
        };
        let (names, mut rows) = branch(left, labels)?;
        let (other, tail) = branch(right, &[])?;
        require(
            names.len() == other.len(),
            "1222 21000 different number of columns",
        )?;
        let split = rows.len();
        rows.extend(tail);
        if let Some(columns) = columns {
            union::convert(&mut rows, columns, &names, self, *op)?;
        }
        let all = *set_quantifier == SetQuantifier::All;
        if !matches!(op, SetOperator::Union) {
            // Compare after common type conversion. NULLs in set operations
            // compare equal, and ALL consumes one right occurrence per match.
            let mut counts = BTreeMap::new();
            for row in rows.drain(split..) {
                *counts.entry(row).or_insert(0usize) += 1;
            }
            rows.retain(|row| {
                let matched = counts.get_mut(row).is_some_and(|count| {
                    if *count == 0 {
                        return false;
                    }
                    if all {
                        *count -= 1;
                    }
                    true
                });
                matched == matches!(op, SetOperator::Intersect)
            });
        }
        if !all {
            let mut seen = BTreeSet::new();
            rows.retain(|r| seen.insert(r.clone()));
        }
        let scope = names.iter().map(|n| (String::new(), n.clone())).collect();
        if let Some(order) = &q.order_by {
            for e in order.exprs.iter().rev() {
                let i =
                    match super::query::positions::ordinal(&e.expr, names.len(), "order clause")? {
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
        if let Some(t) = correlated(self, e, s)? {
            return Ok(t);
        }
        self.basic_subterm(e, s, args)
    }
    fn basic_subterm(&self, e: &Expr, s: &Scope, args: &mut Args) -> Result<Term> {
        match e {
            Expr::Function(f)
                if f.name.to_string().eq_ignore_ascii_case("PS_THREAD_ID") && f.over.is_none() =>
            {
                let invalid="1582 42000 Incorrect parameter count in the call to native function 'PS_THREAD_ID'";
                let FunctionArguments::List(list) = &f.args else {
                    return Err(invalid.into());
                };
                let [FunctionArg::Unnamed(FunctionArgExpr::Expr(arg))] = list.args.as_slice()
                else {
                    return Err(invalid.into());
                };
                let term = match arg {
                    Expr::Function(f)
                        if f.name.to_string().eq_ignore_ascii_case("CONNECTION_ID")
                            && matches!(&f.args,FunctionArguments::List(a) if a.args.is_empty()) =>
                    {
                        Term::Const(Cell::Num(self.session_id.into()))
                    }
                    _ => self.subterm(arg, s, args)?,
                };
                let ids = self.thread_ids();
                Ok(Term::Dependent(std::rc::Rc::new(move |row| {
                    let id = match term.eval(row)? {
                        Cell::Num(n) => Some(n),
                        Cell::Text(t) => t.parse().ok(),
                        _ => None,
                    };
                    Ok(id.filter(|n| ids.contains(n)).map_or(Cell::Null, Cell::Num))
                })))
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
                if matches!(&**right,Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("PS_THREAD_ID"))
                    || matches!(&**left,Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("PS_THREAD_ID"))
                    || matches!(&**right, Expr::Subquery(_))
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

const INVALID_BOUND: &str = "3586 HY000 Window '<unnamed window>': frame start or end is negative, NULL or of non-integral type";
pub(super) struct Window {
    parent: Option<String>,
    keys: Vec<usize>,
    order: Vec<(usize, bool)>,
    framed: bool,
    start: Bound,
    end: Bound,
    physical: bool,
}

enum Bound {
    Edge,
    Before(usize),
    Range(range::Offset, bool),
    Current,
    After(usize),
}

impl Bound {
    fn parse(bound: &WindowFrameBound, rows: bool, args: &mut Args) -> Result<Self> {
        use WindowFrameBound::*;
        match bound {
            Preceding(None) | Following(None) => Ok(Self::Edge),
            CurrentRow => Ok(Self::Current),
            Preceding(Some(e)) | Following(Some(e)) => {
                if !rows {
                    return Ok(Self::Range(
                        range::Offset::parse(e, args)?,
                        matches!(bound, Preceding(_)),
                    ));
                }
                require(!matches!(e.as_ref(),Expr::Interval(_)),"3596 HY000 Window '<unnamed window>': INTERVAL can only be used with RANGE frames.")?;
                let n = match e.as_ref() {
                    Expr::Value(Literal::Number(n, _)) => n.parse().map_err(|_| INVALID_BOUND)?,
                    Expr::Value(Literal::Placeholder(p)) if p == "?" => {
                        let value = args.next().ok_or("missing parameter")?;
                        let n = match value {
                            Value::String(s) => s.parse::<u64>().map_err(|_| INVALID_BOUND)?,
                            Value::Number(n) if n.is_f64() => {
                                let x = n.as_f64().ok_or(INVALID_BOUND)?;
                                require(
                                    x.fract() == 0.,
                                    "1210 HY000 Incorrect arguments to mysqld_stmt_execute",
                                )?;
                                require(x >= 0. && x < u64::MAX as f64, INVALID_BOUND)?;
                                x as u64
                            }
                            _ => value.as_u64().ok_or(INVALID_BOUND)?,
                        };
                        n.try_into().unwrap_or(usize::MAX)
                    }
                    _ => return Err("expected integer frame offset".into()),
                };
                Ok(if matches!(bound, Preceding(_)) {
                    Self::Before(n)
                } else {
                    Self::After(n)
                })
            }
        }
    }

    // Resolve a half-open boundary, clipping only after the offset is applied.
    fn index(
        &self,
        i: usize,
        ids: &[usize],
        end: bool,
        current: usize,
        values: Option<&range::Keys>,
    ) -> Result<usize> {
        let len = ids.len();
        let base = i + usize::from(end);
        Ok(match self {
            Self::Range(offset, preceding) => {
                return values
                    .ok_or("missing RANGE key")?
                    .index(ids, i, end, offset, *preceding)
            }
            Self::Edge => {
                if end {
                    len
                } else {
                    0
                }
            }
            Self::Before(n) => base.saturating_sub(*n),
            Self::Current => current,
            Self::After(n) => base.saturating_add(*n).min(len),
        })
    }
}

type Windows = BTreeMap<String, Window>;

pub(super) enum WindowUse {
    Named(String),
    Inline(Window),
}

fn undefined(name: &str) -> String {
    format!("3579 HY000 Window name '{name}' is not defined.")
}

impl WindowUse {
    pub(super) fn bind(w: &WindowType, scope: &Scope, args: &mut Args) -> Result<Self> {
        match w {
            WindowType::NamedWindow(id) => Ok(Self::Named(id.value.clone())),
            WindowType::WindowSpec(spec) => Ok(Self::Inline(Window::bind(spec, scope, args)?)),
        }
    }

    pub(super) fn resolve(&mut self, windows: &Windows) -> Result<()> {
        if let Self::Inline(w) = self {
            w.inherit("<unnamed window>", windows)?;
        }
        self.get(windows).map(|_| ())
    }

    pub(super) fn get<'a>(&'a self, windows: &'a Windows) -> Result<&'a Window> {
        match self {
            Self::Named(name) => windows
                .get(&name.to_lowercase())
                .ok_or_else(|| undefined(name)),
            Self::Inline(w) => Ok(w),
        }
    }
}

pub(super) fn named_windows(
    defs: &[NamedWindowDefinition],
    scope: &Scope,
    args: &mut Args,
) -> Result<Windows> {
    let mut pending = Windows::new();
    for NamedWindowDefinition(id, expr) in defs {
        let name = id.value.to_lowercase();
        if pending.contains_key(&name) {
            return Err(format!("3591 HY000 Window '{name}' is defined twice."));
        }
        let NamedWindowExpr::WindowSpec(spec) = expr else {
            return Err("expected window specification".into());
        };
        pending.insert(name, Window::bind(spec, scope, args)?);
    }

    for parent in pending.values().filter_map(|w| w.parent.as_ref()) {
        if !pending.contains_key(&parent.to_lowercase()) {
            return Err(undefined(parent));
        }
    }

    // Each definition has at most one parent. Follow forward references
    // iteratively and unwind each path from the first resolved ancestor.
    let mut resolved = Windows::new();
    while let Some(first) = pending.keys().next().cloned() {
        let mut path = Vec::new();
        let mut next = first;
        while !resolved.contains_key(&next) {
            let Some(w) = pending.remove(&next) else {
                return Err(
                    "3580 HY000 There is a circularity in the window dependency graph.".into(),
                );
            };
            let parent = w.parent.clone();
            path.push((next, w));
            let Some(parent) = parent else { break };
            next = parent.to_lowercase();
        }
        for (name, mut w) in path.into_iter().rev() {
            w.inherit(&name, &resolved)?;
            resolved.insert(name, w);
        }
    }
    Ok(resolved)
}

impl Window {
    fn inherit(&mut self, name: &str, windows: &Windows) -> Result<()> {
        let Some(parent) = self.parent.take() else {
            return Ok(());
        };
        let base = windows
            .get(&parent.to_lowercase())
            .ok_or_else(|| undefined(&parent))?;
        require(
            self.keys.is_empty(),
            "3581 HY000 A window which depends on another cannot define partitioning.",
        )?;
        if base.framed {
            return Err(format!("3582 HY000 Window '{parent}' has a frame definition, so cannot be referenced by another window."));
        }
        if !base.order.is_empty() {
            if !self.order.is_empty() {
                return Err(format!("3583 HY000 Window '{name}' cannot inherit '{parent}' since both contain an ORDER BY clause."));
            }
            self.order.clone_from(&base.order);
        }
        self.keys.clone_from(&base.keys);
        Ok(())
    }

    fn bind(w: &WindowSpec, scope: &Scope, args: &mut Args) -> Result<Self> {
        use WindowFrameBound::*;
        let mut window = Self {
            parent: w.window_name.as_ref().map(|id| id.value.clone()),
            keys: w
                .partition_by
                .iter()
                .map(|e| col(scope, e))
                .collect::<Result<_>>()?,
            order: w
                .order_by
                .iter()
                .map(|e| Ok((col(scope, &e.expr)?, e.asc.unwrap_or(true))))
                .collect::<Result<_>>()?,
            framed: w.window_frame.is_some(),
            start: Bound::Edge,
            end: Bound::Current,
            physical: false,
        };
        let Some(f) = &w.window_frame else {
            return Ok(window);
        };
        require(
            f.units != WindowFrameUnits::Groups,
            "1235 42000 This version of MySQL doesn't yet support 'GROUPS'",
        )?;
        let start = &f.start_bound;
        let end = f.end_bound.as_ref().unwrap_or(&CurrentRow);
        require(
            f.end_bound.is_some() || !matches!(start, Following(_)),
            "1064 42000 Invalid frame shorthand",
        )?;
        require(
            !matches!(start, Following(None)),
            "3584 HY000 Window '<unnamed window>': frame start cannot be UNBOUNDED FOLLOWING.",
        )?;
        require(
            !matches!(end, Preceding(None)),
            "3585 HY000 Window '<unnamed window>': frame end cannot be UNBOUNDED PRECEDING.",
        )?;
        require(
            !matches!(
                (start, end),
                (CurrentRow, Preceding(_)) | (Following(_), CurrentRow | Preceding(_))
            ),
            INVALID_BOUND,
        )?;
        window.physical = f.units == WindowFrameUnits::Rows;
        window.start = Bound::parse(start, window.physical, args)?;
        window.end = Bound::parse(end, window.physical, args)?;
        Ok(window)
    }
}

pub(super) fn window(function: &Analytic, window: &Window, rows: &[Row]) -> Result<Vec<Cell>> {
    let Window {
        keys,
        order,
        start,
        end,
        physical,
        ..
    } = window;
    let physical = *physical;
    let range_keys = range::Keys::new(window, rows)?;
    let mut groups = BTreeMap::<Row, Vec<usize>>::new();
    for (i, r) in rows.iter().enumerate() {
        groups
            .entry(keys.iter().map(|&k| r[k].clone()).collect())
            .or_default()
            .push(i);
    }
    // Evaluate each aggregate input once. Overlapping frames share these
    // values, including for non-deterministic scalar expressions.
    let inputs = match function {
        Analytic::Aggregate(_, Some(expr)) => rows
            .iter()
            .map(|row| expr.eval(row))
            .collect::<Result<Vec<_>>>()?,
        _ => Vec::new(),
    };
    let mut result = vec![Cell::Null; rows.len()];
    for ids in groups.values_mut() {
        let cmp = |&a: &usize, &b: &usize| {
            if let Some(values) = &range_keys {
                return values.compare(a, b);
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
        let (mut rank, mut dense, mut peer_end) = (1, 1, 0);
        for (i, &id) in ids.iter().enumerate() {
            if i > 0 && !cmp(&id, &ids[i - 1]).is_eq() {
                rank = i + 1;
                dense += 1
            }
            use Analytic::*;
            if (!physical || matches!(function, CumeDist)) && i >= peer_end {
                peer_end = i + 1;
                while peer_end < ids.len() && cmp(&id, &ids[peer_end]).is_eq() {
                    peer_end += 1;
                }
            }
            result[id] = match function {
                RowNumber => Cell::Num((i + 1) as i64),
                Rank => Cell::Num(rank as i64),
                DenseRank => Cell::Num(dense as i64),
                Ntile(n) => Cell::Num(analytic::bucket(i, ids.len(), *n) as i64),
                PercentRank => analytic::ratio(rank - 1, ids.len() - 1)?,
                CumeDist => analytic::ratio(peer_end, ids.len())?,
                Neighbor {
                    field,
                    preceding,
                    offset,
                    default,
                } => {
                    let index = if *preceding {
                        i.checked_sub(*offset)
                    } else {
                        i.checked_add(*offset)
                    };
                    match index.and_then(|j| ids.get(j)) {
                        Some(&other) => field.eval(&rows[other])?,
                        None => match default {
                            Some(d) => d.eval(&rows[id])?,
                            None => Cell::Null,
                        },
                    }
                }
                Nth(..) | Last(_) | Aggregate(..) => {
                    let lo = start.index(
                        i,
                        ids,
                        false,
                        if physical { i } else { rank - 1 },
                        range_keys.as_ref(),
                    )?;
                    let hi = end.index(
                        i,
                        ids,
                        true,
                        if physical { i + 1 } else { peer_end },
                        range_keys.as_ref(),
                    )?;
                    let members = &ids[lo.min(hi)..hi];
                    match function {
                        Aggregate(_, None) => Cell::Num(members.len() as i64),
                        Aggregate(name, Some(_)) => {
                            query::aggregate_values(name, members.iter().map(|&r| &inputs[r]))?
                        }
                        Nth(t, n) => n
                            .and_then(|n| members.get(n - 1))
                            .map_or(Ok(Cell::Null), |&r| t.eval(&rows[r]))?,
                        Last(t) => match members.last() {
                            Some(&r) => t.eval(&rows[r])?,
                            None => Cell::Null,
                        },
                        _ => unreachable!(),
                    }
                }
            };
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
