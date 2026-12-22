use super::*;

const WIDTH: &str = "1241 21000 Operand should contain the same number of columns";

fn inner(mut e: &Expr) -> &Expr {
    while let Expr::Nested(x) = e {
        e = x;
    }
    e
}

fn constructor(e: &Expr) -> bool {
    match inner(e) {
        Expr::Tuple(_) => true,
        Expr::Function(f) => f.name.0.len() == 1 && f.name.0[0].quote_style.is_none()
            && f.name.0[0].value.eq_ignore_ascii_case("ROW"),
        _ => false,
    }
}

fn subquery(e: &Expr) -> bool {
    matches!(inner(e), Expr::Subquery(_))
}

fn comparable(op: &Op) -> bool {
    matches!(op, Op::Eq | Op::NotEq | Op::Spaceship | Op::Lt | Op::LtEq | Op::Gt | Op::GtEq)
}

fn nested_query(e: &Expr) -> bool {
    constructor(e) && visit_expressions(e, |item| {
        if matches!(item, Expr::Subquery(_)) {
            std::ops::ControlFlow::Break(())
        } else {
            std::ops::ControlFlow::Continue(())
        }
    }).is_break()
}

// Scope detection must inspect every subquery operand. For example, only
// the second operand may refer to a field of the containing query.
pub(crate) fn query_predicate(e: &Expr) -> bool {
    match e {
        Expr::BinaryOp { left, op, right } if comparable(op) => {
            (subquery(left) && (constructor(right) || subquery(right)))
                || (constructor(left) && subquery(right))
                || nested_query(left) || nested_query(right)
        }
        Expr::InList { expr, list, .. } => {
            (constructor(expr) && (list.iter().any(subquery) || nested_query(expr) || list.iter().any(nested_query)))
                || (subquery(expr) && (list.iter().any(constructor) || list.iter().all(subquery)))
        }
        _ => false,
    }
}

// Record arities in preorder before flattening. Equal leaf counts alone
// cannot distinguish ((a,b),c) from (a,(b,c)). Once the shapes match,
// comparison visits scalar leaves in the same order as nested SQL rows.
struct Operand {
    shape: Vec<usize>,
    terms: Vec<Term>,
}

impl Operand {
    fn bind(e: &Expr, db: Option<&Database>, scope: &Scope, args: &mut Args) -> Result<Self> {
        let mut value = Self { shape: vec![], terms: vec![] };
        require(constructor(e) || (db.is_some() && subquery(e)), WIDTH)?;
        value.append(e, db, scope, args)?;
        Ok(value)
    }

    fn append(&mut self, e: &Expr, db: Option<&Database>, scope: &Scope, args: &mut Args) -> Result<()> {
        if let (Some(db), Expr::Subquery(q)) = (db, inner(e)) {
            let (names, mut rows) = db.select_rows(q, args, true)?;
            require(rows.len() <= 1, "1242 21000 Subquery returns more than 1 row")?;
            let cells = rows.pop().unwrap_or_else(|| vec![Null; names.len()]);
            // A one-column query inside a constructor occupies a scalar slot.
            // At the root retain its arity for flat IN subquery validation.
            if self.shape.is_empty() || cells.len() != 1 {
                self.shape.push(cells.len());
            }
            self.shape.resize(self.shape.len() + cells.len(), 0);
            self.terms.extend(cells.into_iter().map(Const));
            return Ok(());
        }
        if !constructor(e) {
            self.shape.push(0);
            self.terms.push(Term::bind_query(db, e, scope, args)?);
            return Ok(());
        }
        let items: Vec<_> = match inner(e) {
            Expr::Tuple(items) => items.iter().collect(),
            Expr::Function(f) => {
                let FunctionArguments::List(list) = &f.args else { return Err(WIDTH.into()) };
                require(list.duplicate_treatment.is_none() && list.clauses.is_empty()
                    && f.over.is_none() && f.filter.is_none() && f.within_group.is_empty(),
                    "1064 42000 Invalid row constructor")?;
                list.args.iter().map(|a| match a {
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Ok(e),
                    _ => Err(WIDTH),
                }).collect::<std::result::Result<_, _>>()?
            }
            _ => unreachable!(),
        };
        require(items.len() >= 2, "1064 42000 ROW requires at least two values")?;
        self.shape.push(items.len());
        for item in items {
            self.append(item, db, scope, args)?;
        }
        Ok(())
    }
}

// A SELECT list is flat even when the result set is empty.
pub(crate) fn fields(
    e: &Expr, db: Option<&Database>, scope: &Scope, args: &mut Args,
) -> Result<Option<Vec<Term>>> {
    if !constructor(e) && !subquery(e) {
        return Ok(None);
    }
    let operand = Operand::bind(e, db, scope, args)?;
    require(operand.shape[0] == operand.terms.len(), WIDTH)?;
    Ok(Some(operand.terms))
}

pub(crate) fn predicate(
    e: &Expr, db: Option<&Database>, scope: &Scope, args: &mut Args,
) -> Result<Term> {
    match e {
        Expr::BinaryOp { left, op, right } => {
            require(comparable(op), WIDTH)?;
            let a = Operand::bind(left, db, scope, args)?;
            let b = Operand::bind(right, db, scope, args)?;
            require(a.shape == b.shape, WIDTH)?;
            if a.terms.len() == 1 {
                return Ok(Binary(Box::new(a.terms.into_iter().next().unwrap()), op.clone(),
                    Box::new(b.terms.into_iter().next().unwrap())));
            }
            Ok(RowCompare(a.terms, op.clone(), b.terms))
        }
        Expr::InList { expr, list, negated } => {
            let lhs = Operand::bind(expr, db, scope, args)?;
            let mut rows = Vec::with_capacity(list.len());
            for item in list {
                let rhs = Operand::bind(item, db, scope, args)?;
                require(rhs.shape == lhs.shape, WIDTH)?;
                rows.push(rhs.terms);
            }
            Ok(RowIn(lhs.terms, rows, *negated))
        }
        _ => Err(WIDTH.into()),
    }
}

pub(super) fn bind(
    e: &Expr, db: Option<&Database>, scope: &Scope, args: &mut Args,
) -> Result<Option<Term>> {
    if let Some(db) = db {
        if query_predicate(e) {
            return db.subterm(e, scope, args).map(Some);
        }
    }
    match e {
        Expr::BinaryOp { left, right, .. } if constructor(left) || constructor(right) => {
            predicate(e, db, scope, args).map(Some)
        }
        Expr::InList { expr, .. } if constructor(expr) => predicate(e, db, scope, args).map(Some),
        _ if constructor(e) => Err("1241 21000 Operand should contain 1 column(s)".into()),
        _ => Ok(None),
    }
}

// Equality is a conjunction: a later mismatch overrides an earlier unknown.
// Ordered predicates stop at the first different or unknown component.
pub(super) fn compare(
    a: &[Term], op: &Op, b: &[Term], row: &[Cell],
) -> Result<Cell> {
    let mut unknown = false;
    for (l, r) in a.iter().zip(b) {
        let x = l.eval(row)?;
        let y = r.eval(row)?;
        if *op == Op::Spaceship {
            if !equivalent(&x, &y)? {
                return Ok(Num(0));
            }
        } else if matches!(op, Op::Eq | Op::NotEq) {
            if x == Null || y == Null {
                unknown = true;
            } else if !equivalent(&x, &y)? {
                return Ok(Num(i64::from(*op == Op::NotEq)));
            }
        } else {
            if x == Null || y == Null {
                return Ok(Null);
            }
            if !equivalent(&x, &y)? {
                return Binary(Box::new(Const(x)), op.clone(), Box::new(Const(y))).eval(&[]);
            }
        }
    }
    Ok(if unknown { Null } else { Num(i64::from(matches!(op, Op::Eq | Op::Spaceship | Op::LtEq | Op::GtEq))) })
}
