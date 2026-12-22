mod wire;
use super::*;
use std::rc::Rc;
use std::ops::ControlFlow;

// Inspect names without binding functions or executing scalar subqueries.
// Nested queries own their identifiers and need separate name resolution.
struct NameCheck<'a> {
    db: &'a Database,
    scope: &'a Scope,
    depth: usize,
}

impl Visitor for NameCheck<'_> {
    type Break = String;
    fn pre_visit_query(&mut self, _: &Query) -> ControlFlow<String> {
        self.depth += 1;
        ControlFlow::Continue(())
    }
    fn post_visit_query(&mut self, _: &Query) -> ControlFlow<String> {
        self.depth -= 1;
        ControlFlow::Continue(())
    }
    fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<String> {
        if self.depth == 0 && matches!(e, Expr::Identifier(_) | Expr::CompoundIdentifier(_)) {
            if let Err(err) = self.db.query_column(self.scope, e) {
                return ControlFlow::Break(err);
            }
        }
        ControlFlow::Continue(())
    }
}

fn check_names(db: &Database, scope: &Scope, expression: &impl Visit) -> Result<()> {
    match expression.visit(&mut NameCheck { db, scope, depth: 0 }) {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(err) => Err(err),
    }
}

// SELECT parameters precede FROM parameters even though the source schema is
// needed first. A lateral query reuses its own slice for every left row.
pub(super) fn parameters<'a>(part: &impl Visit, args: &mut Args<'a>) -> Result<Args<'a>> {
    let mut count = 0;
    let _ = visit_expressions(part, |e| {
        if matches!(e, Expr::Value(Literal::Placeholder(p)) if p == "?") {
            count += 1;
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
    let (head, tail) = args.as_slice().split_at_checked(count).ok_or("missing parameter")?;
    *args = tail.iter();
    Ok(head.iter())
}

fn columns(alias: &TableAlias, mut names: Vec<String>) -> Result<Scope> {
    if !alias.columns.is_empty() {
        require(names.len() == alias.columns.len(), "1353 HY000 Derived column count mismatch")?;
        names = alias.columns.iter().map(|c| c.name.value.clone()).collect();
    }
    let mut seen = std::collections::BTreeSet::new();
    require(names.iter().all(|n| seen.insert(n.to_ascii_lowercase())), "1060 42S21 Duplicate column name")?;
    Ok(names.into_iter().map(|n| (alias.name.value.clone(), n)).collect())
}

fn condition(db: &Database, scope: &Scope, on: Option<&Expr>, args: &mut Args) -> Result<Term> {
    match on {
        Some(e) => db.subterm(e, scope, args),
        None => Ok(Term::Const(Num(1))),
    }
}

pub(super) fn append_matches<'a>(
    out: &mut Vec<Row>,
    mut left: Row,
    right: impl Iterator<Item = &'a Row>,
    test: &Term,
    outer: bool,
    width: usize,
) -> Result<()> {
    let start = out.len();
    let base = left.len();
    for row in right {
        interrupt::check()?;
        left.extend_from_slice(row);
        if test.matches(&left)? {
            out.push(left.clone());
        }
        left.truncate(base);
    }
    if outer && start == out.len() {
        left.resize(base + width, Null);
        out.push(left);
    }
    Ok(())
}

// Keep both physical key columns for table-qualified expressions. The NUL
// prefix is the binder's existing marker for a qualified-only column.
fn common_keys(
    constraint: &JoinConstraint, scope: &mut Scope, hidden: &[bool],
    star: &mut Vec<usize>, start: usize, preserve_right: bool,
) -> Result<Term> {
    let keys = match constraint {
        JoinConstraint::Using(names) => {
            let mut keys = std::collections::BTreeSet::new();
            for name in names {
                require(keys.insert(name.value.to_ascii_lowercase()), "1060 42S21 Duplicate USING column")?;
            }
            keys
        }
        JoinConstraint::Natural => star.iter()
            .filter(|&&i| !hidden[i] && (start..scope.len()).any(|j|
                !hidden[j] && scope[i].1.eq_ignore_ascii_case(&scope[j].1)))
            .map(|&i| scope[i].1.to_ascii_lowercase()).collect(),
        _ => unreachable!("common key constraint"),
    };
    let mut pairs = Vec::new();
    for &i in star.iter() {
        let name = &scope[i].1;
        if !keys.contains(&name.to_ascii_lowercase()) {
            continue;
        }
        let mut matches = (start..scope.len()).filter(|&j| name.eq_ignore_ascii_case(&scope[j].1));
        let j = matches.next().ok_or("1054 42S22 Unknown column in USING clause")?;
        require(matches.next().is_none() && !pairs.iter().any(|&(_, k)| k == j),
            "1052 23000 Ambiguous column in join")?;
        pairs.push((i,j));
    }
    require(keys.len() == pairs.len(), "1054 42S22 Unknown column in USING clause")?;
    let mut merged = Vec::with_capacity(scope.len());
    let mut test = Term::Const(Num(1));
    for &(i, j) in &pairs {
        let (visible, other) = if preserve_right { (j,i) } else { (i,j) };
        merged.push(visible);
        scope[other].0.insert(0, '\0');
        let eq = Term::Binary(Box::new(Term::Field(i)), BinaryOperator::Eq, Box::new(Term::Field(j)));
        test = Term::Binary(Box::new(test), BinaryOperator::And, Box::new(eq));
    }
    merged.extend(star.iter().copied().filter(|&i| !pairs.iter().any(|&(l,_)| i==l)));
    merged.extend((start..scope.len()).filter(|&j| !pairs.iter().any(|&(_,r)| j==r)));
    *star = merged;
    Ok(test)
}

fn right_rows(rows: &[Row], right: &Table, start: usize, test: &Term) -> Result<Vec<Row>> {
    let mut out = vec![];
    for (_, rhs) in right.rows.iter() {
        interrupt::check()?;
        let before = out.len();
        for lhs in rows {
            interrupt::check()?;
            let mut combined = lhs.clone();
            combined.extend_from_slice(rhs);
            if test.matches(&combined)? {
                out.push(combined);
            }
        }
        if out.len() == before {
            let mut combined = vec![Null; start];
            combined.extend_from_slice(rhs);
            out.push(combined);
        }
    }
    Ok(out)
}

impl Database {
    pub(super) fn derived_table(&self, q: &Query, alias: &TableAlias, args: &mut Args) -> Result<Table> {
        let (names, rows) = self.select_rows(q, args, true)?;
        let scope = columns(alias, names)?;
        let labels = scope.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>();
        Ok(Table::virtual_table(&labels, rows))
    }

    // Build the same physical and visible column lists as a populated join.
    // Only inspect schema here. Evaluating a derived query can take session
    // locks even when the lateral join has no left rows.
    fn empty_source(&self, from: &[TableWithJoins]) -> Result<(Scope, Vec<bool>, Vec<usize>)> {
        let mut scope = vec![];
        let mut hidden = vec![];
        let mut star = vec![];
        for source in from {
            let first = (&source.relation, None);
            for (factor, op) in std::iter::once(first).chain(source.joins.iter()
                .map(|j| (&j.relation, Some(&j.join_operator)))) {
                let start = scope.len();
                if let TableFactor::Derived { subquery, alias, .. } = factor {
                    let alias = alias.as_ref().ok_or("1248 42000 Derived table requires an alias")?;
                    scope.extend(columns(alias, self.empty_query_labels(subquery)?)?);
                    hidden.resize(scope.len(), false);
                } else {
                    let (key, alias) = self.resolve_table(factor)?;
                    let owner = if matches!(factor, TableFactor::Table { alias: Some(_), .. }) {
                        &alias
                    } else {
                        &key
                    };
                    if let Some(view) = self.views.get(&key) {
                        let labels = self.view_context(&key).empty_query_labels(view)?;
                        scope.extend(labels.into_iter().map(|name| (owner.clone(), name)));
                        hidden.resize(scope.len(), false);
                    } else {
                        let table = self.table(&key)?;
                        scope.extend(table.scope(owner));
                        hidden.extend((0..scope.len()-start).map(|i| table.hidden(i)));
                    }
                }
                match op {
                    Some(JoinOperator::Inner(c) | JoinOperator::LeftOuter(c) | JoinOperator::RightOuter(c))
                        if matches!(c, JoinConstraint::Using(_) | JoinConstraint::Natural) => {
                        common_keys(c, &mut scope, &hidden, &mut star, start,
                            matches!(op, Some(JoinOperator::RightOuter(_))))?;
                    }
                    Some(JoinOperator::Inner(JoinConstraint::On(e))
                        | JoinOperator::LeftOuter(JoinConstraint::On(e))
                        | JoinOperator::RightOuter(JoinConstraint::On(e))) => {
                        check_names(self, &scope, e)?;
                        star.extend(start..scope.len());
                    }
                    _ => star.extend(start..scope.len()),
                }
            }
        }
        Ok((scope, hidden, star))
    }

    // Match normal CTE shadowing and aliases in a query-local namespace.
    // UNION labels come from the left branch, including a recursive seed.
    fn empty_query_labels(&self, q: &Query) -> Result<Vec<String>> {
        let Some(with) = &q.with else { return self.empty_labels(&q.body) };
        Self::check_cte_names(with)?;
        let mut local = self.clone();
        for cte in &with.cte_tables {
            let names = local.empty_query_labels(&cte.query)?;
            local.install_cte(&cte.alias, names, vec![], vec![])?;
        }
        local.empty_labels(&q.body)
    }

    // With no left rows, derive labels without executing expressions or
    // invoking session functions on an invented NULL row.
    fn empty_labels(&self, body: &SetExpr) -> Result<Vec<String>> {
        let s = match body {
            SetExpr::Select(s) => s,
            SetExpr::SetOperation { left, .. } => return self.empty_labels(left),
            SetExpr::Query(q) => return self.empty_query_labels(q),
            _ => return Err("expected SELECT".into()),
        };
        let mut names = vec![];
        let (scope, hidden, star) = self.empty_source(&s.from)?;
        check_names(self, &scope, &s.projection)?;
        check_names(self, &scope, &s.selection)?;
        for item in &s.projection {
            match item {
                SelectItem::ExprWithAlias { alias, .. } => names.push(alias.value.clone()),
                SelectItem::UnnamedExpr(Expr::Identifier(id)) => names.push(id.value.clone()),
                SelectItem::UnnamedExpr(Expr::CompoundIdentifier(ids)) => {
                    names.push(ids.last().ok_or("expected column")?.value.clone());
                }
                SelectItem::UnnamedExpr(e) => names.push(e.to_string()),
                SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..) => {
                    let fields = projection(&hidden, &star, std::slice::from_ref(item), &scope,
                        self, &mut [].iter(), true)?;
                    names.extend(fields.into_iter().map(|(name, _)| name));
                }
            }
        }
        Ok(names)
    }

    fn lateral_rows(
        &self, rows: Vec<Row>, scope: &mut Scope, q: &Query, alias: &TableAlias,
        on: Option<&Expr>, outer: bool, args: &mut Args,
    ) -> Result<Vec<Row>> {
        let params = parameters(q, args)?;
        if rows.is_empty() {
            let mut local = self.clone();
            local.outer_rows.push((Rc::new(scope.clone()), Rc::new(vec![Null; scope.len()])));
            scope.extend(columns(alias, local.empty_query_labels(q)?)?);
            condition(self, scope, on, args)?;
            return Ok(vec![]);
        }
        let left = Rc::new(scope.clone());
        let mut out = vec![];
        let mut predicate = None;
        for row in rows {
            interrupt::check()?;
            let mut db = self.clone();
            db.outer_rows.push((left.clone(), Rc::new(row.clone())));
            let mut bound = params.clone();
            let (names, right) = db.select_rows(q, &mut bound, true)?;
            require(bound.len() == 0, "unused lateral parameter")?;
            let width = names.len();
            if predicate.is_none() {
                scope.extend(columns(alias, names)?);
                predicate = Some(condition(self, scope, on, args)?);
            }
            require(scope.len() == left.len() + width, "lateral result width changed")?;
            append_matches(&mut out, row, right.iter(), predicate.as_ref().unwrap(), outer, width)?;
        }
        Ok(out)
    }

    pub(crate) fn join_source(
        &self, rows: Vec<Row>, scope: &mut Scope, hidden: &mut Vec<bool>,
        star: &mut Vec<usize>, source: &TableFactor, op: &JoinOperator, args: &mut Args, track_id: bool,
        dependencies: Option<&mut table::JoinFacts>,
    ) -> Result<Vec<Row>> {
        let preserve_right = matches!(op, JoinOperator::RightOuter(_));
        let outer = matches!(op, JoinOperator::LeftOuter(_));
        let constraint = match op {
            JoinOperator::Inner(c) | JoinOperator::LeftOuter(c) | JoinOperator::RightOuter(c) => c,
            JoinOperator::CrossJoin => &JoinConstraint::None,
            _ => return Err("unsupported join type".into()),
        };
        let (on, shared) = match constraint {
            JoinConstraint::On(e) => (Some(e), false),
            JoinConstraint::None if !outer && !preserve_right => (None, false),
            JoinConstraint::Using(_) | JoinConstraint::Natural => (None, true),
            _ => return Err("1064 42000 Expected join condition".into()),
        };
        let check_alias = |name: &str| require(
            !scope.iter().any(|(owner, _)| schema::parts(owner.trim_start_matches('\0')).1 == name),
            "1066 42000 Duplicate table alias",
        );
        let (mut right, owner) = if let TableFactor::Derived { lateral, subquery, alias } = source {
            let alias = alias.as_ref().ok_or("1248 42000 Derived table requires an alias")?;
            check_alias(&alias.name.value)?;
            if *lateral {
                if let Some(facts) = dependencies { facts.skip(); }
                require(!preserve_right && !shared, "unsupported lateral join condition")?;
                let start = scope.len();
                let result = self.lateral_rows(rows, scope, subquery, alias, on, outer, args)?;
                hidden.resize(scope.len(), false);
                star.extend(start..scope.len());
                return Ok(result);
            }
            (self.derived_table(subquery, alias, args)?, alias.name.value.clone())
        } else {
            let metadata = matches!(source,TableFactor::Table{name,..} if name.0.len()==2 && name.0[0].value.eq_ignore_ascii_case("information_schema"));
            let (key, alias) = if metadata { relation(source)? } else { self.resolve_table(source)? };
            let owner = if matches!(source, TableFactor::Table { alias: Some(_), .. }) {
                alias
            } else {
                key.clone()
            };
            require(!scope.iter().any(|(t, _)| t.trim_start_matches('\0') == owner), "1066 42000 Duplicate table alias")?;
            let table = if metadata { self.metadata(&key)? } else { self.read_relation(&key)? };
            (table, owner)
        };
        let start = scope.len();
        scope.extend(right.scope(&owner));
        let width = scope.len() - start;
        hidden.extend((0..width).map(|i| right.hidden(i)));
        let test = if shared {
            common_keys(constraint, scope, hidden, star, start, preserve_right)?
        } else {
            star.extend(start..scope.len());
            condition(self, scope, on, args)?
        };
        if let Some(facts) = dependencies {
            facts.add(&right, op, &test);
        }
        // Carry physical ids only for write targets. Keeping them outside
        // star and the ON scope prevents them from participating in USING.
        let width = if track_id {
            scope.push(("\0".into(), "\0row_id".into()));
            hidden.push(true);
            let mut annotated = Tree::new();
            for (&id, row) in right.rows.iter() {
                interrupt::check()?;
                let mut row = row.clone();
                row.push(Unsigned(id));
                annotated.insert_mut(id, row);
            }
            right.rows = annotated;
            width + 1
        } else {
            width
        };
        if preserve_right {
            return right_rows(&rows, &right, start, &test);
        }
        // Keep the index and temporary lookup paths for ordinary equijoins.
        if let Some(Expr::BinaryOp { left, op: BinaryOperator::Eq, right: rhs }) = on {
            if let (Ok(mut l), Ok(mut r)) = (col(scope, left), col(scope, rhs)) {
                if l >= start {
                    std::mem::swap(&mut l, &mut r);
                }
                if l < start && r >= start {
                    return join(rows, &right, l, r-start, outer, width);
                }
            }
        }
        let mut out = vec![];
        for row in rows {
            interrupt::check()?;
            append_matches(&mut out, row, right.rows.iter().map(|(_, r)| r), &test, outer, width)?;
        }
        Ok(out)
    }
}
