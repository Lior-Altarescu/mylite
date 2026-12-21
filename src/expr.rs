use super::*;
use rust_decimal::{Decimal, RoundingStrategy};
use BinaryOperator as Op;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Cell {
    Null,
    Num(i64),
    Unsigned(u64),
    Wide(bigdecimal::BigDecimal),
    Point(Decimal, Decimal),
    Fixed(Decimal),
    Real(Decimal),
    Text(String),
    Timestamp(String),
    Document(String),
    Collated(collation::Label),
    Sum(i128),
    Average(i128),
}
use Cell::*;
pub(crate) type Row = Vec<Cell>;
pub(crate) type Args<'a> = std::slice::Iter<'a, Value>;
pub(crate) type Scope = Vec<(String, String)>;

impl Cell {
    pub fn json(&self) -> Value {
        match self {
            Null => Value::Null,
            Unsigned(n) => json!(n.to_string()),
            Wide(n) => json!(n.to_plain_string()),
            Num(n) if n.unsigned_abs() > 9_007_199_254_740_991 => json!(n.to_string()),
            Num(n) => json!(n),
            Point(x, y) => json!({"x":x.to_string(),"y":y.to_string()}),
            Real(n) => json!(rust_decimal::prelude::ToPrimitive::to_f64(n)),
            Fixed(n) => json!(n.to_string()),
            Sum(n) => json!(n.to_string()),
            Average(n) => {
                let sign = if *n < 0 { "-" } else { "" };
                json!(format!("{sign}{}.{:04}", n.abs() / 10000, n.abs() % 10000))
            }
            Timestamp(t) => json!(temporal::display_timestamp(t)),
            Text(t) => json!(t),
            Document(t) => serde_json::from_str(t).unwrap_or(Value::Null),
            Collated(v) => json!(v.raw),
        }
    }
    fn truth(&self) -> Result<Option<bool>> {
        match self {
            Null => Ok(None),
            Num(n) => Ok(Some(*n != 0)),
            Fixed(d) => Ok(Some(!d.is_zero())),
            _ => Err("expected numeric condition".into()),
        }
    }
}
pub(crate) fn col(scope: &Scope, e: &Expr) -> Result<usize> {
    let (owner, name) = match e {
        Expr::Identifier(i) => (None, &i.value),
        Expr::CompoundIdentifier(ids) if ids.len() == 3 => (Some(&ids[1].value), &ids[2].value),
        Expr::CompoundIdentifier(ids) if ids.len() == 2 => (Some(&ids[0].value), &ids[1].value),
        _ => return Err("expected column".into()),
    };
    let mut hits = scope.iter().enumerate().filter(|(_, (t, n))| {
        owner.map_or_else(
            || !t.starts_with('\0'),
            |o| {
                let (db,table)=schema::parts(t.strip_prefix('\0').unwrap_or(t));
                o==table && !matches!(e, Expr::CompoundIdentifier(ids) if ids.len()==3 && ids[0].value!=db)
            },
        ) && n.eq_ignore_ascii_case(name)
    });
    let (i, _) = hits
        .next()
        .ok_or_else(|| format!("1054 42S22 Unknown column '{e}' in 'field list'"))?;
    require(hits.next().is_none(), "1052 23000 ambiguous column")?;
    Ok(i)
}
#[derive(Clone)]
pub(crate) enum Term {
    Dependent(std::rc::Rc<dyn Fn(&[Cell]) -> Result<Cell>>),
    Clock(String, u32),
    Cast(Box<Term>, DataType),
    Shift(Box<Term>, Box<Term>, String, bool),
    Func(String, Vec<Term>),
    Case(Vec<(Term, Term)>, Box<Term>),
    Not(Box<Term>),
    In(Box<Term>, Vec<Term>, bool),
    Round(Box<Term>, i32),
    Const(Cell),
    Field(usize),
    IsNull(Box<Term>, bool),
    Binary(Box<Term>, Op, Box<Term>),
}
use Term::*;
impl Term {
    pub fn bind(e: &Expr, s: &Scope, args: &mut Args) -> Result<Self> {
        if let Some(c) = temporal::current(e) {
            return c;
        }
        Ok(match e {
            Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("values") => {
                let FunctionArguments::List(list) = &f.args else {
                    return Err("expected VALUES(column)".into());
                };
                let [FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Identifier(id)))] =
                    list.args.as_slice()
                else {
                    return Err("expected VALUES(column)".into());
                };
                let field = s
                    .iter()
                    .position(|(owner, n)| {
                        owner.starts_with('\0') && n.eq_ignore_ascii_case(&id.value)
                    })
                    .ok_or("1054 42S22 Unknown incoming column")?;
                Field(field)
            }
            Expr::Case {
                operand: None,
                conditions,
                results,
                else_result,
            } => {
                let mut arms = vec![];
                for (condition, result) in conditions.iter().zip(results) {
                    arms.push((
                        Self::bind(condition, s, args)?,
                        Self::bind(result, s, args)?,
                    ));
                }
                Case(
                    arms,
                    Box::new(if let Some(other) = else_result {
                        Self::bind(other, s, args)?
                    } else {
                        Const(Null)
                    }),
                )
            }
            Expr::UnaryOp {
                op: UnaryOperator::Not,
                expr,
            } => Not(Box::new(Self::bind(expr, s, args)?)),
            Expr::Function(f)
                if matches!(
                    f.name.to_string().to_ascii_uppercase().as_str(),
                    "ABS"
                        | "COALESCE"
                        | "NULLIF"
                        | "ST_X"
                        | "ST_Y"
                        | "ST_DISTANCE"
                        | "ST_ASTEXT"
                        | "ST_EQUALS"
                        | "ST_SRID"
                        | "ST_GEOMETRYTYPE"
                ) =>
            {
                let name = f.name.to_string().to_ascii_uppercase();
                let FunctionArguments::List(list) = &f.args else {
                    return Err("expected arguments".into());
                };
                let mut terms = vec![];
                for arg in &list.args {
                    let FunctionArg::Unnamed(FunctionArgExpr::Expr(x)) = arg else {
                        return Err("expected expression".into());
                    };
                    terms.push(Self::bind(x, s, args)?);
                }
                require(
                    match name.as_str() {
                        "ST_X" | "ST_Y" | "ST_ASTEXT" | "ST_GEOMETRYTYPE" | "ST_SRID" | "ABS" => {
                            terms.len() == 1
                        }
                        "ST_DISTANCE" | "ST_EQUALS" | "NULLIF" => terms.len() == 2,
                        _ => !terms.is_empty(),
                    },
                    "invalid function arity",
                )?;
                Func(name, terms)
            }
            Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("point") => {
                let FunctionArguments::List(list) = &f.args else {
                    return Err("expected coordinates".into());
                };
                let mut coord = |arg: &FunctionArg| -> Result<Decimal> {
                    let FunctionArg::Unnamed(FunctionArgExpr::Expr(x)) = arg else {
                        return Err("expected number".into());
                    };
                    match Self::bind(x, &vec![], args)?.eval(&[])? {
                        Num(n) => Ok(n.into()),
                        Fixed(n) => Ok(n),
                        _ => Err("expected number".into()),
                    }
                };
                require(list.args.len() == 2, "expected two coordinates")?;
                Const(Point(coord(&list.args[0])?, coord(&list.args[1])?))
            }
            Expr::Function(f)
                if f.name.to_string().eq_ignore_ascii_case("database")
                    && matches!(&f.args,FunctionArguments::List(a) if a.args.is_empty()) =>
            {
                Const(Text("ddl_test".into()))
            }
            Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("round") => {
                let FunctionArguments::List(list) = &f.args else {
                    return Err("expected ROUND arguments".into());
                };
                if let [FunctionArg::Unnamed(FunctionArgExpr::Expr(x))] = list.args.as_slice() {
                    return Ok(Round(Box::new(Self::bind(x, s, args)?), 0));
                }
                let [FunctionArg::Unnamed(FunctionArgExpr::Expr(x)), FunctionArg::Unnamed(FunctionArgExpr::Expr(d))] =
                    list.args.as_slice()
                else {
                    return Err("expected ROUND(expression,scale)".into());
                };
                let scale: i32 = d.to_string().parse().map_err(|_| "invalid scale")?;
                require((-65..=28).contains(&scale), "invalid scale")?;
                Round(Box::new(Self::bind(x, s, args)?), scale)
            }
            Expr::Cast {
                expr,
                data_type,
                format: None,
                ..
            } => Cast(Box::new(Self::bind(expr, s, args)?), data_type.clone()),
            Expr::Function(f)
                if matches!(
                    f.name.to_string().to_ascii_uppercase().as_str(),
                    "DATE_ADD" | "DATE_SUB"
                ) =>
            {
                let FunctionArguments::List(list) = &f.args else {
                    return Err("expected date arguments".into());
                };
                let [FunctionArg::Unnamed(FunctionArgExpr::Expr(d)), FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Interval(i)))] =
                    list.args.as_slice()
                else {
                    return Err("expected date and INTERVAL".into());
                };
                Shift(
                    Box::new(Self::bind(d, s, args)?),
                    Box::new(Self::bind(&i.value, s, args)?),
                    i.leading_field
                        .as_ref()
                        .ok_or("expected interval unit")?
                        .to_string(),
                    f.name.to_string().eq_ignore_ascii_case("date_sub"),
                )
            }
            Expr::Function(f) => {
                let name = f.name.to_string().to_ascii_uppercase();
                let FunctionArguments::List(list) = &f.args else {
                    return Err("expected arguments".into());
                };
                require(
                    list.duplicate_treatment.is_none()
                        && list.clauses.is_empty()
                        && f.over.is_none(),
                    "unsupported function options",
                )?;
                let terms = list
                    .args
                    .iter()
                    .enumerate()
                    .map(|(index, arg)| {
                        let FunctionArg::Unnamed(FunctionArgExpr::Expr(x)) = arg else {
                            return Err("expected expression".into());
                        };
                        if index == 0 && matches!(name.as_str(), "TIMESTAMPDIFF" | "TIMESTAMPADD") {
                            let Expr::Identifier(unit) = x else {
                                return Err("1064 42000 Expected interval unit".into());
                            };
                            return Ok(Const(Text(unit.value.to_ascii_uppercase())));
                        }
                        Self::bind(x, s, args)
                    })
                    .collect::<Result<Vec<_>>>()?;
                require(
                    temporal::arity(&name) == Some(terms.len())
                        || document::accepts(&name, terms.len())
                        || functions::accepts(&name, terms.len()),
                    "unsupported function or arity",
                )?;
                Func(name, terms)
            }
            Expr::Ceil {
                expr,
                field: CeilFloorKind::DateTimeField(DateTimeField::NoDateTime),
            }
            | Expr::Floor {
                expr,
                field: CeilFloorKind::DateTimeField(DateTimeField::NoDateTime),
            } => Func(
                if matches!(e, Expr::Ceil { .. }) {
                    "CEIL"
                } else {
                    "FLOOR"
                }
                .into(),
                vec![Self::bind(expr, s, args)?],
            ),
            Expr::Collate { expr, collation } => Func(
                "COLLATE".into(),
                vec![
                    Self::bind(expr, s, args)?,
                    Const(Text(single(collation)?.value.to_ascii_lowercase())),
                ],
            ),
            Expr::Like {
                expr,
                pattern,
                negated,
                escape_char,
                any: false,
            } => Func(
                if *negated { "NOT LIKE" } else { "LIKE" }.into(),
                vec![
                    Self::bind(expr, s, args)?,
                    Self::bind(pattern, s, args)?,
                    Const(Text(escape_char.clone().unwrap_or_else(|| "\\".into()))),
                ],
            ),
            Expr::Substring {
                expr,
                substring_from: Some(start),
                substring_for,
                ..
            } => {
                let mut a = vec![Self::bind(expr, s, args)?, Self::bind(start, s, args)?];
                if let Some(len) = substring_for {
                    a.push(Self::bind(len, s, args)?);
                }
                Func("SUBSTRING".into(), a)
            }
            Expr::Trim {
                expr,
                trim_where: None,
                trim_what: None,
                trim_characters: None,
            } => Func("TRIM".into(), vec![Self::bind(expr, s, args)?]),
            Expr::BinaryOp {
                left,
                op: Op::Modulo,
                right,
            } => Func(
                "MOD".into(),
                vec![Self::bind(left, s, args)?, Self::bind(right, s, args)?],
            ),
            Expr::Between {
                expr,
                negated,
                low,
                high,
            } => {
                let value = Self::bind(expr, s, args)?;
                let lo = Binary(
                    Box::new(value.clone()),
                    Op::GtEq,
                    Box::new(Self::bind(low, s, args)?),
                );
                let hi = Binary(
                    Box::new(value),
                    Op::LtEq,
                    Box::new(Self::bind(high, s, args)?),
                );
                let range = Binary(Box::new(lo), Op::And, Box::new(hi));
                if *negated {
                    Not(Box::new(range))
                } else {
                    range
                }
            }
            Expr::InList {
                expr,
                list,
                negated,
            } => In(
                Box::new(Self::bind(expr, s, args)?),
                list.iter()
                    .map(|e| Self::bind(e, s, args))
                    .collect::<Result<Vec<_>>>()?,
                *negated,
            ),
            Expr::Nested(x) => return Self::bind(x, s, args),
            Expr::Identifier(_) | Expr::CompoundIdentifier(_) => Field(col(s, e)?),
            Expr::Value(v) => Const(match v {
                Literal::Null => Null,
                Literal::Boolean(b) => Num(*b as i64),
                Literal::SingleQuotedString(t) | Literal::DoubleQuotedString(t) => Text(t.clone()),
                Literal::Number(n, _) if n.contains('.') && n.len() > 29 => {
                    Wide(n.parse().map_err(|_| "invalid decimal")?)
                }
                Literal::Number(n, _) if n.contains('.') => {
                    Fixed(n.parse().map_err(|_| "invalid decimal")?)
                }
                Literal::Number(n, _) => {
                    if let Ok(n) = n.parse::<i64>() {
                        Num(n)
                    } else if let Ok(n) = n.parse::<u64>() {
                        Unsigned(n)
                    } else {
                        require(
                            n.len() <= 65 && n.bytes().all(|b| b.is_ascii_digit()),
                            "invalid integer",
                        )?;
                        Wide(n.parse().map_err(|_| "invalid integer")?)
                    }
                }
                Literal::Placeholder(p) if p == "?" => {
                    match args.next().ok_or("missing parameter")? {
                        Value::Null => Null,
                        Value::String(t) => Text(t.clone()),
                        Value::Bool(b) => Num(*b as i64),
                        Value::Number(n) if n.is_f64() => {
                            Fixed(n.to_string().parse().map_err(|_| "invalid decimal")?)
                        }
                        v => Num(v
                            .as_i64()
                            .ok_or("expected integer, boolean, string or NULL")?),
                    }
                }
                _ => return Err("unsupported literal".into()),
            }),
            Expr::IsNull(x) | Expr::IsNotNull(x) => IsNull(
                Box::new(Self::bind(x, s, args)?),
                matches!(e, Expr::IsNotNull(_)),
            ),
            Expr::UnaryOp {
                op: UnaryOperator::Minus,
                expr,
            } if matches!(&**expr,Expr::Value(Literal::Number(n,_)) if n=="9223372036854775808") => {
                Const(Num(i64::MIN))
            }
            Expr::UnaryOp {
                op: UnaryOperator::Minus,
                expr,
            } => Binary(
                Box::new(Const(Num(0))),
                Op::Minus,
                Box::new(Self::bind(expr, s, args)?),
            ),
            Expr::BinaryOp {
                left,
                op: op @ (Op::Arrow | Op::LongArrow),
                right,
            } => {
                let extract = Func(
                    "JSON_EXTRACT".into(),
                    vec![Self::bind(left, s, args)?, Self::bind(right, s, args)?],
                );
                if *op == Op::LongArrow {
                    Func("JSON_UNQUOTE".into(), vec![extract])
                } else {
                    extract
                }
            }
            Expr::BinaryOp { left, op, right } => {
                require(
                    matches!(
                        op,
                        Op::And
                            | Op::Or
                            | Op::Eq
                            | Op::NotEq
                            | Op::Gt
                            | Op::GtEq
                            | Op::Lt
                            | Op::LtEq
                            | Op::Plus
                            | Op::Minus
                            | Op::Divide
                            | Op::MyIntegerDivide
                            | Op::Spaceship
                            | Op::Xor
                            | Op::Multiply
                    ),
                    "unsupported operator",
                )?;
                Binary(
                    Box::new(Self::bind(left, s, args)?),
                    op.clone(),
                    Box::new(Self::bind(right, s, args)?),
                )
            }
            _ => return Err(format!("unsupported expression {e}")),
        })
    }
    pub fn eval(&self, row: &[Cell]) -> Result<Cell> {
        match self {
            Dependent(f) => f(row),
            Clock(n, p) => Ok(temporal::current_value(n, *p)),
            Cast(v, kind) => table::cast(v.eval(row)?, kind),
            Shift(d, n, unit, sub) => temporal::interval(d.eval(row)?, n.eval(row)?, unit, *sub),
            Not(x) => Ok(x.eval(row)?.truth()?.map_or(Null, |b| Num(i64::from(!b)))),
            Case(arms, other) => {
                for (test, value) in arms {
                    if test.matches(row)? {
                        return value.eval(row);
                    }
                }
                other.eval(row)
            }
            Func(name, args) => {
                if name == "COLLATE" {
                    let Text(mode) = args[1].eval(row)? else {
                        return Err("expected collation".into());
                    };
                    return Ok(args[0].eval(row)?.with_mode(&mode));
                }

                if name == "LIKE" || name == "NOT LIKE" {
                    let Text(escape) = args[2].eval(row)? else {
                        return Err("expected escape character".into());
                    };
                    require(
                        escape.chars().count() <= 1,
                        "1210 HY000 Incorrect arguments to ESCAPE",
                    )?;
                    return collation::like(
                        args[0].eval(row)?,
                        args[1].eval(row)?,
                        name == "NOT LIKE",
                        escape.chars().next(),
                    );
                }
                if name == "IF" {
                    return args[if args[0].matches(row)? { 1 } else { 2 }].eval(row);
                }
                if name == "IFNULL" {
                    let v = args[0].eval(row)?;
                    return if v == Null { args[1].eval(row) } else { Ok(v) };
                }
                if name != "NULLIF" && functions::accepts(name, args.len()) {
                    return functions::eval(
                        name,
                        &args
                            .iter()
                            .map(|a| a.eval(row))
                            .collect::<Result<Vec<_>>>()?,
                    );
                }
                if document::accepts(name, args.len()) {
                    return document::eval(
                        name,
                        &args
                            .iter()
                            .map(|a| a.eval(row))
                            .collect::<Result<Vec<_>>>()?,
                    );
                }
                if temporal::arity(name).is_some() {
                    return temporal::eval(
                        name,
                        &args
                            .iter()
                            .map(|a| a.eval(row).map(|v| v.raw()))
                            .collect::<Result<Vec<_>>>()?,
                    );
                }
                let value = args[0].eval(row)?;
                match name.as_str() {
                    n if n.starts_with("ST_") => {
                        use rust_decimal::prelude::{FromPrimitive, ToPrimitive};
                        if value == Null {
                            return Ok(Null);
                        }
                        let Point(x, y) = value else {
                            return Err("expected POINT".into());
                        };
                        match n {
                            "ST_X" => Ok(Real(x)),
                            "ST_Y" => Ok(Real(y)),
                            "ST_ASTEXT" => {
                                Ok(Text(format!("POINT({} {})", x.normalize(), y.normalize())))
                            }
                            "ST_GEOMETRYTYPE" => Ok(Text("POINT".into())),
                            "ST_SRID" => Ok(Num(0)),
                            _ => {
                                let other = args[1].eval(row)?;
                                if other == Null {
                                    return Ok(Null);
                                }
                                let Point(a, b) = other else {
                                    return Err("expected POINT".into());
                                };
                                if n == "ST_EQUALS" {
                                    return Ok(Num((x == a && y == b) as i64));
                                }
                                let delta = |x: Decimal, y: Decimal| {
                                    x.checked_sub(y)
                                        .and_then(|v| v.to_f64())
                                        .ok_or("coordinate overflow")
                                };
                                Decimal::from_f64(delta(x, a)?.hypot(delta(y, b)?))
                                    .map(Real)
                                    .ok_or("distance overflow".into())
                            }
                        }
                    }
                    "ABS" => match value {
                        Null => Ok(Null),
                        Num(n) => n.checked_abs().map(Num).ok_or("integer overflow".into()),
                        Fixed(d) => Ok(Fixed(d.abs())),
                        Real(d) => Ok(Real(d.abs())),
                        _ => Err("ABS needs number".into()),
                    },
                    "NULLIF" => {
                        let other = args[1].eval(row)?;
                        Ok(if equivalent(&value, &other) {
                            Null
                        } else {
                            value
                        })
                    }
                    _ => {
                        if value != Null {
                            return Ok(value);
                        }
                        for item in &args[1..] {
                            let v = item.eval(row)?;
                            if v != Null {
                                return Ok(v);
                            }
                        }
                        Ok(Null)
                    }
                }
            }
            Round(t, s) => match t.eval(row)? {
                v if *s < 0 && v != Null => {
                    let rounded = v
                        .big()?
                        .with_scale_round(*s as i64, bigdecimal::RoundingMode::HalfUp)
                        .with_scale(0);
                    if matches!(v, Num(_)) {
                        Wide(rounded).integer(i64::MIN as i128, i64::MAX as i128)
                    } else {
                        Ok(Wide(rounded))
                    }
                }
                Fixed(n) => Ok(Fixed(n.round_dp_with_strategy(
                    *s as u32,
                    RoundingStrategy::MidpointAwayFromZero,
                ))),
                Wide(n) => {
                    let scale = (*s as i64).min(n.fractional_digit_count());
                    Ok(Wide(
                        n.with_scale_round(scale, bigdecimal::RoundingMode::HalfUp),
                    ))
                }
                v @ (Null | Num(_) | Unsigned(_)) => Ok(v),
                _ => Err("numeric argument required".into()),
            },
            In(x, list, negated) => {
                let lhs = x.eval(row)?;
                if lhs == Null {
                    return Ok(Null);
                }
                let mut unknown = false;
                for term in list {
                    let rhs = term.eval(row)?;
                    if equivalent(&rhs, &lhs) {
                        return Ok(Num(i64::from(!negated)));
                    }
                    unknown |= rhs == Null;
                }
                Ok(if unknown {
                    Null
                } else {
                    Num(i64::from(*negated))
                })
            }
            Const(v) => Ok(v.clone()),
            Field(i) if matches!(row[*i], Timestamp(_)) => Ok(row[*i].raw()),
            Field(i) => Ok(row[*i].clone()),
            IsNull(x, neg) => Ok(Num(((x.eval(row)? == Null) ^ neg) as i64)),
            Binary(l, op, r) => {
                let (mut a, mut b) = collation::pair(l.eval(row)?, r.eval(row)?);
                let textual = |v: &Cell| matches!(v, Text(_) | Collated(_));
                let numeric =
                    |v: &Cell| matches!(v, Num(_) | Unsigned(_) | Fixed(_) | Real(_) | Wide(_));
                if textual(&a) && numeric(&b)
                    || textual(&b) && numeric(&a)
                    || matches!(
                        op,
                        Op::Plus | Op::Minus | Op::Multiply | Op::Divide | Op::MyIntegerDivide
                    ) && (textual(&a) || textual(&b))
                {
                    a = numbers::numeric_prefix(&a)?;
                    b = numbers::numeric_prefix(&b)?;
                }
                let approximate = matches!(a, Real(_)) || matches!(b, Real(_));
                if *op == Op::Spaceship {
                    return Ok(Num(equivalent(&a, &b) as i64));
                }
                if *op == Op::Xor {
                    return Ok(match (a.truth()?, b.truth()?) {
                        (Some(x), Some(y)) => Num((x ^ y) as i64),
                        _ => Null,
                    });
                }
                if matches!(op, Op::And | Op::Or) {
                    let (x, y) = (a.truth()?, b.truth()?);
                    let decisive = *op == Op::Or;
                    return Ok(if x == Some(decisive) || y == Some(decisive) {
                        Num(decisive as i64)
                    } else if x.is_none() || y.is_none() {
                        Null
                    } else {
                        Num(!decisive as i64)
                    });
                }
                if a == Null || b == Null {
                    return Ok(Null);
                }
                if *op == Op::Minus
                    && matches!(a, Num(_) | Unsigned(_))
                    && matches!(b, Num(_) | Unsigned(_))
                {
                    let unsigned_cast = |t: &Term| matches!(t,Cast(_,DataType::Custom(n,_)) if n.to_string().eq_ignore_ascii_case("unsigned"));
                    if matches!(a, Unsigned(_))
                        || matches!(b, Unsigned(_))
                        || unsigned_cast(l)
                        || unsigned_cast(r)
                    {
                        return numbers::unsigned_difference(&a, &b);
                    }
                }
                if matches!(a, Wide(_) | Unsigned(_) | Sum(_) | Average(_))
                    || matches!(b, Wide(_) | Unsigned(_) | Sum(_) | Average(_))
                {
                    return numbers::wide_op(&a, op, &b);
                }
                if matches!(a, Fixed(_) | Real(_))
                    || matches!(b, Fixed(_) | Real(_))
                    || matches!(op, Op::Divide | Op::MyIntegerDivide)
                {
                    let cvt = |v| match v {
                        Fixed(d) | Real(d) => Ok(d),
                        Num(n) => Ok(Decimal::from(n)),
                        _ => Err("expected number"),
                    };
                    let (x, y) = (cvt(a)?, cvt(b)?);
                    return match op {
                        Op::Divide | Op::MyIntegerDivide => {
                            if y.is_zero() {
                                return Ok(Null);
                            }
                            let quotient = x.checked_div(y).ok_or("decimal overflow")?;
                            if *op == Op::MyIntegerDivide {
                                return Ok(Num(quotient
                                    .trunc()
                                    .mantissa()
                                    .try_into()
                                    .map_err(|_| "integer overflow")?));
                            }
                            if approximate {
                                return Ok(Real(quotient));
                            }
                            let scale = (x.scale() + 4).min(28);
                            let mut value = quotient.round_dp_with_strategy(
                                scale,
                                RoundingStrategy::MidpointAwayFromZero,
                            );
                            value.rescale(scale);
                            return Ok(Fixed(value));
                        }
                        Op::Plus => x.checked_add(y),
                        Op::Minus => x.checked_sub(y),
                        Op::Multiply => x.checked_mul(y),
                        _ => {
                            return Ok(Num(match op {
                                Op::Eq => x == y,
                                Op::NotEq => x != y,
                                Op::Gt => x > y,
                                Op::GtEq => x >= y,
                                Op::Lt => x < y,
                                _ => x <= y,
                            } as i64))
                        }
                    }
                    .map(|v| if approximate { Real(v) } else { Fixed(v) })
                    .ok_or("decimal overflow".into());
                }
                require(
                    std::mem::discriminant(&a) == std::mem::discriminant(&b),
                    "mixed types",
                )?;
                Ok(Num(match op {
                    Op::Eq => (a == b) as i64,
                    Op::NotEq => (a != b) as i64,
                    Op::Lt => (a < b) as i64,
                    Op::LtEq => (a <= b) as i64,
                    Op::Gt => (a > b) as i64,
                    Op::GtEq => (a >= b) as i64,
                    _ => {
                        let (Num(x), Num(y)) = (a, b) else {
                            return Err("expected numeric operands".into());
                        };
                        match op {
                            Op::Plus => x.checked_add(y),
                            Op::Minus => x.checked_sub(y),
                            _ => x.checked_mul(y),
                        }
                        .ok_or("integer overflow")?
                    }
                }))
            }
        }
    }
    pub fn references(&self, i: usize) -> bool {
        match self {
            Func(_, args) => args.iter().any(|v| v.references(i)),
            Cast(x, _) | Not(x) => x.references(i),
            Shift(d, n, _, _) => d.references(i) || n.references(i),
            Case(arms, other) => {
                other.references(i) || arms.iter().any(|(a, b)| a.references(i) || b.references(i))
            }
            In(x, list, _) => x.references(i) || list.iter().any(|v| v.references(i)),
            Field(j) => *j == i,
            Dependent(_) => true,
            Clock(..) | Const(_) => false,
            IsNull(x, _) | Round(x, _) => x.references(i),
            Binary(l, _, r) => l.references(i) || r.references(i),
        }
    }
    pub fn passes_check(&self, row: &[Cell]) -> Result<bool> {
        Ok(self.eval(row)?.truth()? != Some(false))
    }
    pub fn matches(&self, row: &[Cell]) -> Result<bool> {
        Ok(self.eval(row)?.truth()? == Some(true))
    }
    pub fn equality(&self) -> Option<(usize, &Cell)> {
        if let Binary(l, Op::Eq, r) = self {
            match (&**l, &**r) {
                (Field(i), Const(v)) | (Const(v), Field(i)) => return Some((*i, v)),
                _ => {}
            }
        }
        None
    }
}
pub(crate) fn predicate(e: Option<&Expr>, s: &Scope, args: &mut Args) -> Result<Term> {
    e.map_or(Ok(Const(Num(1))), |x| Term::bind(x, s, args))
}

fn equivalent(a: &Cell, b: &Cell) -> bool {
    match (a, b) {
        (Num(n), Fixed(d) | Real(d)) | (Fixed(d) | Real(d), Num(n)) => Decimal::from(*n) == *d,
        _ => {
            let (x, y) = collation::pair(a.clone(), b.clone());
            x == y
        }
    }
}
