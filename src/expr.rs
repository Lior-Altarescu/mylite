pub(crate) mod tuple;
use super::*;
use rust_decimal::{Decimal, RoundingStrategy};
use BinaryOperator as Op;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "replication", derive(serde::Serialize, serde::Deserialize))]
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
    fn insert_id(id: u64) -> Self {
        i64::try_from(id).map(Num).unwrap_or(Unsigned(id))
    }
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
            Fixed(d) | Real(d) => Ok(Some(!d.is_zero())),
            Unsigned(n) => Ok(Some(*n != 0)),
            Sum(n) | Average(n) => Ok(Some(*n != 0)),
            Wide(n) => Ok(Some(n != &bigdecimal::BigDecimal::from(0))),
            Text(_) | Collated(_) => numbers::numeric_prefix(self)?.truth(),
            _ => Err("expected numeric condition".into()),
        }
    }
}
pub(crate) fn col(scope: &Scope, e: &Expr) -> Result<usize> {
    match lookup(scope, e)? {
        Some(index) => Ok(index),
        None => Err(unknown_column(e)),
    }
}
fn unknown_column(e: &Expr) -> String {
    format!("1054 42S22 Unknown column '{e}' in 'field list'")
}
fn lookup(scope: &Scope, e: &Expr) -> Result<Option<usize>> {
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
    let first = hits.next().map(|(i, _)| i);
    require(hits.next().is_none(), "1052 23000 ambiguous column")?;
    Ok(first)
}

// A qualified reference cannot skip a nearer binding of the same table alias.
pub(super) fn owns_name(scope: &Scope, e: &Expr) -> bool {
    match e {
        Expr::Identifier(id) => scope.iter().any(|(t, n)|
            !t.starts_with('\0') && n.eq_ignore_ascii_case(&id.value)),
        Expr::CompoundIdentifier(ids) if matches!(ids.len(), 2 | 3) => {
            scope.iter().any(|(t, _)| {
                let (db, table) = schema::parts(t.trim_start_matches('\0'));
                table == ids[ids.len() - 2].value && (ids.len() == 2 || db == ids[0].value)
            })
        }
        _ => false,
    }
}

impl Database {
    pub(super) fn query_column(&self, local: &Scope, e: &Expr) -> Result<Term> {
        if let Some(i) = lookup(local, e)? {
            return Ok(Field(i));
        }
        if !owns_name(local, e) {
            for (scope, row) in self.outer_rows.iter().rev() {
                if owns_name(scope, e) {
                    let i = col(scope, e)?;
                    return Ok(Const(row[i].clone()));
                }
            }
        }
        Err(unknown_column(e))
    }
}
#[derive(Clone)]
#[cfg_attr(feature = "replication", derive(serde::Serialize, serde::Deserialize))]
pub(crate) enum Term {
    #[cfg_attr(feature = "replication", serde(skip))]
    Dependent(std::rc::Rc<dyn Fn(&[Cell]) -> Result<Cell>>),
    #[cfg_attr(feature = "replication", serde(skip))]
    SetInsertId(Box<Term>, std::rc::Rc<std::cell::Cell<Option<u64>>>),
    Clock(String, u32),
    Cast(Box<Term>, DataType),
    Shift(Box<Term>, Box<Term>, String, bool),
    Func(String, Vec<Term>),
    Case(Vec<(Term, Term)>, Box<Term>),
    Not(Box<Term>),
    In(Box<Term>, Vec<Term>, bool),
    Quantified(Box<Term>, Op, Vec<Cell>, bool),
    RowCompare(Vec<Term>, Op, Vec<Term>),
    RowIn(Vec<Term>, Vec<Vec<Term>>, bool),
    Round(Box<Term>, i32),
    Const(Cell),
    Field(usize),
    IsNull(Box<Term>, bool),
    Binary(Box<Term>, Op, Box<Term>),
    SimpleCase(Box<Term>, Vec<(Term, Term)>, Box<Term>),
    Truth(Box<Term>, bool, bool),
}
use Term::*;
impl Term {
    pub fn bind(e: &Expr, s: &Scope, args: &mut Args) -> Result<Self> {
        Self::bind_query(None, e, s, args)
    }
    pub(super) fn bind_query(db: Option<&Database>, e: &Expr, s: &Scope, args: &mut Args) -> Result<Self> {
        if let Some(db) = db {
            match e {
                Expr::AnyOp { .. } | Expr::AllOp { .. }
                | Expr::Exists { .. } | Expr::InSubquery { .. } | Expr::Subquery(_) => {
                    return db.subterm(e, s, args);
                }
                Expr::Identifier(_) | Expr::CompoundIdentifier(_) => {
                    return db.query_column(s, e);
                }
                Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("LAST_INSERT_ID") => {
                    let err = "1582 42000 Incorrect parameter count for LAST_INSERT_ID";
                    let FunctionArguments::List(list) = &f.args else { return Err(err.into()) };
                    require(f.over.is_none() && f.filter.is_none() && list.duplicate_treatment.is_none()
                        && list.clauses.is_empty(), err)?;
                    return match list.args.as_slice() {
                        [] => Ok(Const(Cell::insert_id(db.last_insert_id))),
                        [FunctionArg::Unnamed(FunctionArgExpr::Expr(arg))] => {
                            let value = Self::bind_query(Some(db), arg, s, args)?;
                            Ok(SetInsertId(Box::new(value), db.assigned_id.clone()))
                        }
                        _ => Err(err.into()),
                    };
                }
                Expr::Function(f) if f.over.is_none() && f.filter.is_none()
                    && matches!(&f.args, FunctionArguments::List(a) if a.args.is_empty() && a.clauses.is_empty()) => {
                    match f.name.to_string().to_ascii_uppercase().as_str() {
                        "ROW_COUNT" => return Ok(Const(Num(db.row_count))),
                        "CONNECTION_ID" => return Ok(Const(Num(db.session_id as i64))),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        if let Some(test) = tuple::bind(e, db, s, args)? {
            return Ok(test);
        }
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
                operand,
                conditions,
                results,
                else_result,
            } => {
                let operand = operand.as_ref()
                    .map(|x| Self::bind_query(db, x, s, args)).transpose()?;
                let mut arms = vec![];
                for (condition, result) in conditions.iter().zip(results) {
                    arms.push((
                        Self::bind_query(db, condition, s, args)?,
                        Self::bind_query(db, result, s, args)?,
                    ));
                }
                let fallback = Box::new(if let Some(other) = else_result {
                    Self::bind_query(db, other, s, args)?
                } else {
                    Const(Null)
                });
                match operand {
                    Some(value) => SimpleCase(Box::new(value), arms, fallback),
                    None => Case(arms, fallback),
                }
            }
            Expr::UnaryOp {
                op: UnaryOperator::Not,
                expr,
            } => Not(Box::new(Self::bind_query(db, expr, s, args)?)),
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
                    terms.push(Self::bind_query(db, x, s, args)?);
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
                    match Self::bind_query(db, x, &vec![], args)?.eval(&[])? {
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
                    return Ok(Round(Box::new(Self::bind_query(db, x, s, args)?), 0));
                }
                let [FunctionArg::Unnamed(FunctionArgExpr::Expr(x)), FunctionArg::Unnamed(FunctionArgExpr::Expr(d))] =
                    list.args.as_slice()
                else {
                    return Err("expected ROUND(expression,scale)".into());
                };
                let value = Self::bind_query(db, x, s, args)?;
                let scale: i32 = if matches!(d, Expr::Value(Literal::Placeholder(_))) {
                    let scale = args.next().ok_or("missing parameter")?;
                    if scale.is_null() {
                        return Ok(Const(Null));
                    }
                    scale.as_i64().and_then(|n| n.try_into().ok()).ok_or("invalid scale")?
                } else {
                    d.to_string().parse().map_err(|_| "invalid scale")?
                };
                require((-65..=28).contains(&scale), "invalid scale")?;
                Round(Box::new(value), scale)
            }
            Expr::Cast {
                expr,
                data_type,
                format: None,
                ..
            } => Cast(Box::new(Self::bind_query(db, expr, s, args)?), data_type.clone()),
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
                    Box::new(Self::bind_query(db, d, s, args)?),
                    Box::new(Self::bind_query(db, &i.value, s, args)?),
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
                        Self::bind_query(db, x, s, args)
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
                vec![Self::bind_query(db, expr, s, args)?],
            ),
            Expr::Collate { expr, collation } => Func(
                "COLLATE".into(),
                vec![
                    Self::bind_query(db, expr, s, args)?,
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
                    Self::bind_query(db, expr, s, args)?,
                    Self::bind_query(db, pattern, s, args)?,
                    Const(Text(escape_char.clone().unwrap_or_else(|| "\\".into()))),
                ],
            ),
            Expr::Substring {
                expr,
                substring_from: Some(start),
                substring_for,
                ..
            } => {
                let mut a = vec![Self::bind_query(db, expr, s, args)?, Self::bind_query(db, start, s, args)?];
                if let Some(len) = substring_for {
                    a.push(Self::bind_query(db, len, s, args)?);
                }
                Func("SUBSTRING".into(), a)
            }
            Expr::Trim {
                expr,
                trim_where: None,
                trim_what: None,
                trim_characters: None,
            } => Func("TRIM".into(), vec![Self::bind_query(db, expr, s, args)?]),
            Expr::BinaryOp {
                left,
                op: Op::Modulo,
                right,
            } => Func(
                "MOD".into(),
                vec![Self::bind_query(db, left, s, args)?, Self::bind_query(db, right, s, args)?],
            ),
            Expr::Between {
                expr,
                negated,
                low,
                high,
            } => {
                let value = Self::bind_query(db, expr, s, args)?;
                let lo = Binary(
                    Box::new(value.clone()),
                    Op::GtEq,
                    Box::new(Self::bind_query(db, low, s, args)?),
                );
                let hi = Binary(
                    Box::new(value),
                    Op::LtEq,
                    Box::new(Self::bind_query(db, high, s, args)?),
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
                Box::new(Self::bind_query(db, expr, s, args)?),
                list.iter()
                    .map(|e| Self::bind_query(db, e, s, args))
                    .collect::<Result<Vec<_>>>()?,
                *negated,
            ),
            Expr::Nested(x) => return Self::bind_query(db, x, s, args),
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
            Expr::IsTrue(x) | Expr::IsFalse(x) | Expr::IsNotTrue(x) | Expr::IsNotFalse(x) => Truth(
                Box::new(Self::bind_query(db, x, s, args)?),
                matches!(e, Expr::IsTrue(_) | Expr::IsNotTrue(_)),
                matches!(e, Expr::IsNotTrue(_) | Expr::IsNotFalse(_)),
            ),
            Expr::IsUnknown(x) | Expr::IsNotUnknown(x) |
            Expr::IsNull(x) | Expr::IsNotNull(x) => IsNull(
                Box::new(Self::bind_query(db, x, s, args)?),
                matches!(e, Expr::IsNotNull(_) | Expr::IsNotUnknown(_)),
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
                Box::new(Self::bind_query(db, expr, s, args)?),
            ),
            Expr::BinaryOp {
                left,
                op: op @ (Op::Arrow | Op::LongArrow),
                right,
            } => {
                let extract = Func(
                    "JSON_EXTRACT".into(),
                    vec![Self::bind_query(db, left, s, args)?, Self::bind_query(db, right, s, args)?],
                );
                if *op == Op::LongArrow {
                    Func("JSON_UNQUOTE".into(), vec![extract])
                } else {
                    extract
                }
            }
            Expr::BinaryOp { left, op: op @ (Op::Plus | Op::Minus), right }
                if matches!(&**right, Expr::Interval(_)) || (*op == Op::Plus && matches!(&**left, Expr::Interval(_))) =>
            {
                // Bind in source order even for INTERVAL ? DAY + ?.
                let (date, amount, interval) = match (&**left, &**right) {
                    (d, Expr::Interval(i)) => {
                        let date = Self::bind_query(db, d, s, args)?;
                        let amount = Self::bind_query(db, &i.value, s, args)?;
                        (date, amount, i)
                    }
                    (Expr::Interval(i), d) => {
                        let amount = Self::bind_query(db, &i.value, s, args)?;
                        let date = Self::bind_query(db, d, s, args)?;
                        (date, amount, i)
                    }
                    _ => unreachable!(),
                };
                Shift(Box::new(date), Box::new(amount),
                    interval.leading_field.as_ref().ok_or("expected interval unit")?.to_string(), *op == Op::Minus)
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
                    Box::new(Self::bind_query(db, left, s, args)?),
                    op.clone(),
                    Box::new(Self::bind_query(db, right, s, args)?),
                )
            }
            _ => return Err(format!("unsupported expression {e}")),
        })
    }
    pub fn eval(&self, row: &[Cell]) -> Result<Cell> {
        interrupt::check()?;
        match self {
            Dependent(f) => f(row),
            SetInsertId(term, slot) => {
                let value = term.eval(row)?;
                if value == Null {
                    slot.set(Some(0));
                    return Ok(Null);
                }
                let n = numbers::numeric_prefix(&value)?.big()?
                    .with_scale_round(0, bigdecimal::RoundingMode::HalfUp)
                    .to_plain_string().parse::<i128>().map_err(|_| "1690 22003 Insert id out of range")?;
                require((i64::MIN as i128..=u64::MAX as i128).contains(&n), "1690 22003 Insert id out of range")?;
                let id = n as u64;
                slot.set(Some(id));
                Ok(Cell::insert_id(id))
            }
            Clock(n, p) => Ok(temporal::current_value(n, *p)),
            Cast(v, kind) => table::cast(v.eval(row)?, kind),
            Shift(d, n, unit, sub) => temporal::interval(d.eval(row)?, n.eval(row)?, unit, *sub),
            Not(x) => Ok(x.eval(row)?.truth()?.map_or(Null, |b| Num(i64::from(!b)))),
            Truth(x, expected, negated) => {
                let matched = x.eval(row)?.truth()? == Some(*expected);
                Ok(Num(i64::from(matched ^ negated)))
            }
            SimpleCase(x, arms, other) => {
                let operand = x.eval(row)?;
                if operand != Null {
                    for (test, value) in arms {
                        if equivalent(&operand, &test.eval(row)?)? {
                            return value.eval(row);
                        }
                    }
                }
                other.eval(row)
            }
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
                        Ok(if equivalent(&value, &other)? {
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
                v @ (Wide(_) | Sum(_) | Average(_)) => {
                    let n = v.big()?;
                    let scale = (*s as i64).min(n.fractional_digit_count());
                    Ok(Wide(
                        n.with_scale_round(scale, bigdecimal::RoundingMode::HalfUp),
                    ))
                }
                v @ (Null | Num(_) | Unsigned(_)) => Ok(v),
                _ => Err("numeric argument required".into()),
            },
            Quantified(lhs, op, values, all) => {
                // ANY stops at the first true comparison and ALL at the first
                // false one. NULL matters only if no comparison decides it.
                let probe = lhs.eval(row)?;
                let test = Binary(Box::new(Field(0)), op.clone(), Box::new(Field(1)));
                let mut pair = [probe, Null];
                let mut unknown = false;
                for value in values {
                    pair[1] = value.clone();
                    match test.eval(&pair)? {
                        Null => unknown = true,
                        Num(n) if (n != 0) != *all => return Ok(Num(n)),
                        _ => {}
                    }
                }
                Ok(if unknown { Null } else { Num(i64::from(*all)) })
            }
            RowCompare(a, op, b) => tuple::compare(a, op, b, row),
            RowIn(lhs, list, negated) => {
                let mut unknown = false;
                for rhs in list {
                    match tuple::compare(lhs, &Op::Eq, rhs, row)? {
                        Num(1) => return Ok(Num(i64::from(!negated))),
                        Null => unknown = true,
                        _ => {}
                    }
                }
                Ok(if unknown { Null } else { Num(i64::from(*negated)) })
            }
            In(x, list, negated) => {
                let lhs = x.eval(row)?;
                if list.is_empty() {
                    return Ok(Num(i64::from(*negated)));
                }
                if lhs == Null {
                    return Ok(Null);
                }
                let mut unknown = false;
                for term in list {
                    let rhs = term.eval(row)?;
                    if equivalent(&rhs, &lhs)? {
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
                let a = l.eval(row)?;
                if matches!(op, Op::And | Op::Or) {
                    let decisive = *op == Op::Or;
                    let x = a.truth()?;
                    if x == Some(decisive) {
                        return Ok(Num(i64::from(decisive)));
                    }
                    let y = r.eval(row)?.truth()?;
                    return Ok(if y == Some(decisive) {
                        Num(i64::from(decisive))
                    } else if x.is_none() || y.is_none() {
                        Null
                    } else {
                        Num(i64::from(!decisive))
                    });
                }
                let b = r.eval(row)?;
                if *op == Op::Spaceship {
                    return Ok(Num(i64::from(equivalent(&a, &b)?)));
                }
                if *op == Op::Xor {
                    return Ok(match (a.truth()?, b.truth()?) {
                        (Some(x), Some(y)) => Num(i64::from(x ^ y)),
                        _ => Null,
                    });
                }
                let arithmetic = matches!(op, Op::Plus | Op::Minus | Op::Multiply | Op::Divide | Op::MyIntegerDivide);
                let (a, b) = operands(a, b, arithmetic)?;
                let approximate = matches!(a, Real(_)) || matches!(b, Real(_));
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
            Cast(x, _) | Not(x) | Truth(x, ..) | SetInsertId(x, _) => x.references(i),
            Shift(d, n, _, _) => d.references(i) || n.references(i),
            SimpleCase(x, ..) if x.references(i) => true,
            Case(arms, other) | SimpleCase(_, arms, other) => {
                other.references(i) || arms.iter().any(|(a, b)| a.references(i) || b.references(i))
            }
            Quantified(lhs, ..) => lhs.references(i),
            RowCompare(a, _, b) => a.iter().chain(b).any(|v| v.references(i)),
            RowIn(a, list, _) => a.iter().chain(list.iter().flatten()).any(|v| v.references(i)),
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

fn numeric(value: &Cell) -> bool {
    matches!(value, Num(_) | Unsigned(_) | Fixed(_) | Real(_) | Wide(_) | Sum(_) | Average(_))
}

// String pairs retain their collation. A numeric comparison instead consumes
// the numeric prefix of a string, independently of which side it appears on.
fn operands(a: Cell, b: Cell, arithmetic: bool) -> Result<(Cell, Cell)> {
    let text = |v: &Cell| matches!(v, Text(_) | Collated(_));
    if text(&a) && (arithmetic || numeric(&b)) || text(&b) && (arithmetic || numeric(&a)) {
        Ok((numbers::numeric_prefix(&a)?, numbers::numeric_prefix(&b)?))
    } else {
        Ok(collation::pair(a, b))
    }
}

fn equivalent(a: &Cell, b: &Cell) -> Result<bool> {
    let (x, y) = operands(a.clone(), b.clone(), false)?;
    if numeric(&x) && numeric(&y) && std::mem::discriminant(&x) != std::mem::discriminant(&y) {
        return Ok(x.big()? == y.big()?);
    }
    Ok(x == y)
}
