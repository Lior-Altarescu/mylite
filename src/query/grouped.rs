use super::*;
use std::{borrow::Cow, ops::ControlFlow};

pub(super) fn is_aggregate(e: &Expr) -> bool {
    matches!(e,Expr::Function(f) if f.over.is_none() && matches!(f.name.to_string().to_ascii_uppercase().as_str(),"COUNT"|"SUM"|"AVG"|"MIN"|"MAX"))
}

// Group aggregates inside OVER and its arguments are evaluated once per group.
// Append the results after the original columns so ordinary column indices stay valid.
pub(super) struct Inputs<'a> {
    pub scope: Cow<'a, Scope>,
    pub values: Vec<Output>,
}
impl<'a> Inputs<'a> {
    pub fn new(scope: &'a Scope) -> Self {
        Self {
            scope: Cow::Borrowed(scope),
            values: vec![],
        }
    }
    pub fn extract(&mut self, exprs: &mut impl VisitMut, db: &Database) -> Result<()> {
        let flow = visit_expressions_mut(exprs, |e| {
            if matches!(e,Expr::Function(f) if f.over.is_some()) {
                return ControlFlow::Break("3595 HY000 You cannot nest a window function in the specification of window '<unnamed window>'.".into());
            }
            if is_aggregate(e) {
                let out = match Output::parse(e, &self.scope, db, &mut [].iter()) {
                    Ok(out) => out,
                    Err(err) => return ControlFlow::Break(err),
                };
                if matches!(out,Output::Aggregate(_,Some(i),_) if i>=self.scope.len()-self.values.len())
                {
                    return ControlFlow::Break("1111 HY000 Invalid use of group function".into());
                }
                let name = format!("\0window{}", self.values.len());
                self.values.push(out);
                self.scope.to_mut().push((String::new(), name.clone()));
                *e = Expr::Identifier(Ident::new(name));
            }
            ControlFlow::Continue(())
        });
        match flow {
            ControlFlow::Continue(()) => Ok(()),
            ControlFlow::Break(err) => Err(err),
        }
    }

    pub fn parse(&mut self, expr: &Expr, db: &Database, args: &mut Args) -> Result<Output> {
        let mut expr = expr.clone();
        if let Expr::Function(f) = &mut expr {
            self.extract(&mut f.args, db)?;
            self.extract(&mut f.over, db)?;
        }
        Output::parse(&expr, &self.scope, db, args)
    }

    pub fn row(&self, group: &[Row], width: usize, keys: &[usize], db: &Database) -> Result<Row> {
        let mut row = vec![Null; width];
        if let Some(first) = group.first() {
            for &k in keys {
                row[k] = first[k].clone();
            }
        }
        for value in &self.values {
            row.push(value.compute(group, db)?);
        }
        Ok(row)
    }
}

// A nested SELECT has its own window scope.
pub(super) fn check_filter(expr: &Expr, outputs: &[(String, Output)]) -> Result<()> {
    struct Check<'a> {
        outputs: &'a [(String, Output)],
        depth: usize,
    }
    impl Visitor for Check<'_> {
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
            if self.depth == 0 {
                match e {
                    Expr::Function(f) if f.over.is_some()=>return ControlFlow::Break(format!("3593 HY000 You cannot use the window function '{}' in this context.", f.name.to_string().to_lowercase())),
                    Expr::Identifier(id) if self.outputs.iter().any(|(n,o)|n.eq_ignore_ascii_case(&id.value)&&matches!(o,Output::Window(..)))=>return ControlFlow::Break(format!("3594 HY000 You cannot use the alias '{}' of an expression containing a window function in this context.",id.value)),
                    _=>{}
                }
            }
            ControlFlow::Continue(())
        }
    }
    match expr.visit(&mut Check { outputs, depth: 0 }) {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(err) => Err(err),
    }
}

pub(super) fn parameterized(e: &Expr) -> bool {
    visit_expressions(e, |part| {
        if matches!(part, Expr::Value(Literal::Placeholder(_))) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_break()
}

// Track fields with a single value per group separately from the actual
// grouping key. Adding these fields to the key would change empty aggregates.
pub(super) struct Dependencies {
    known: Vec<bool>,
    nonnull: Vec<bool>,
    // ON can exclude NULL keys from matches without eliminating the
    // all-NULL row supplied by a LEFT JOIN.
    matched_nonnull: Vec<bool>,
}

impl Dependencies {
    pub fn new(width: usize, keys: &[usize], strict: bool) -> Self {
        let mut d = Self {
            known: vec![!strict; width],
            nonnull: vec![false; width],
            matched_nonnull: vec![false; width],
        };
        for &k in keys {
            d.known[k] = true;
        }
        d
    }

    pub fn fields(&self) -> Vec<usize> {
        self.known
            .iter()
            .enumerate()
            .filter_map(|(i, &known)| known.then_some(i))
            .collect()
    }

    pub fn expand(&mut self, table: &Table, start: usize, width: usize) {
        if table.group_key(
            &self.known[start..start + width],
            &self.matched_nonnull[start..start + width],
        ) {
            self.known[start..start + width].fill(true);
        }
    }

    pub fn close(&mut self, mut step: impl FnMut(&mut Self)) {
        loop {
            let before = (self.known.clone(), self.nonnull.clone());
            step(self);
            if before.0 == self.known && before.1 == self.nonnull {
                break;
            }
        }
    }

    pub fn join(
        &mut self,
        term: &Term,
        start: usize,
        width: usize,
        outer: bool,
        on: Option<&Expr>,
    ) {
        // A WHERE condition rejecting null-extended rows turns this into
        // an inner join. Otherwise every left-side input to ON must be fixed.
        let weak = outer && !self.nonnull[start..start + width].iter().any(|v| *v);
        if weak && (0..start).any(|i| !self.known[i] && term.references(i)) {
            return;
        }
        self.predicate(term, weak.then_some(start), on);
    }

    pub fn predicate(&mut self, t: &Term, weak: Option<usize>, mut expr: Option<&Expr>) {
        while let Some(Expr::Nested(inner)) = expr {
            expr = Some(inner);
        }
        // MySQL checks grouping at prepare time, before parameter values
        // are known. Inspect the original expression alongside the bound term.
        let parameterized = || expr.is_some_and(parameterized);
        use BinaryOperator as Op;
        use Term::*;
        match t {
            Binary(l, Op::And, r) => {
                let (left, right) = match expr {
                    Some(Expr::BinaryOp {
                        left,
                        op: Op::And,
                        right,
                    }) => (Some(left.as_ref()), Some(right.as_ref())),
                    _ => (expr, expr),
                };
                self.predicate(l, weak, left);
                self.predicate(r, weak, right);
            }
            Binary(l, op @ (Op::Eq | Op::NotEq | Op::Lt | Op::LtEq | Op::Gt | Op::GtEq), r) => {
                for (side, other) in [(l, r), (r, l)] {
                    let Field(i) = side.as_ref() else { continue };
                    if weak.is_some_and(|start| *i < start) {
                        continue;
                    }
                    self.matched_nonnull[*i] = true;
                    if weak.is_none() {
                        self.nonnull[*i] = true;
                    }
                    if *op == Op::Eq && self.fixed(other) && !parameterized() {
                        self.known[*i] = true;
                    }
                }
            }
            IsNull(e, true) if weak.is_none() => {
                if let Field(i) = e.as_ref() {
                    self.nonnull[*i] = true;
                    self.matched_nonnull[*i] = true;
                }
            }
            In(e, values, false) if weak.is_none() => {
                if let Field(i) = e.as_ref() {
                    self.nonnull[*i] = true;
                    self.matched_nonnull[*i] = true;
                    if values.len() == 1 && self.fixed(&values[0]) && !parameterized() {
                        self.known[*i] = true;
                    }
                }
            }
            _ => {}
        }
    }

    fn fixed(&self, t: &Term) -> bool {
        match t {
            Term::Const(_) | Term::BinaryString(_) => true,
            Term::Field(i) => self.known[*i],
            Term::Binary(l, _, r) => self.fixed(l) && self.fixed(r),
            Term::Cast(e, _) | Term::Convert(e, _) => self.fixed(e),
            _ => false,
        }
    }
}
