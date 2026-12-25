use super::*;

pub(crate) enum Analytic {
    RowNumber,
    Rank,
    DenseRank,
    PercentRank,
    CumeDist,
    Ntile(usize),
    Neighbor {
        field: Term,
        preceding: bool,
        offset: usize,
        default: Option<Box<Term>>,
    },
    Nth(Term, Option<usize>),
    Last(Term),
    Aggregate(String, Option<Term>),
}

fn position(name: &str, e: &Expr, args: &mut Args) -> Result<Option<usize>> {
    let bad = || {
        format!(
            "1210 HY000 Incorrect arguments to {}",
            name.to_ascii_lowercase()
        )
    };
    let n = match e {
        Expr::Value(Literal::Number(s, _)) if s.bytes().all(|b| b.is_ascii_digit()) => {
            s.parse::<u64>().map_err(|_| bad())?
        }
        Expr::Value(Literal::Placeholder(p)) if p == "?" => {
            match args.next().ok_or("missing parameter")? {
                Value::Null if name == "NTH_VALUE" => return Ok(None),
                Value::String(s) => s.parse::<u64>().map_err(|_| bad())?,
                Value::Number(n) if n.is_f64() => {
                    let x = n.as_f64().ok_or_else(bad)?;
                    require(
                        x.fract() == 0.,
                        "1210 HY000 Incorrect arguments to mysqld_stmt_execute",
                    )?;
                    if x < 0. || x >= u64::MAX as f64 {
                        return Err(bad());
                    }
                    x as u64
                }
                n => n.as_u64().ok_or_else(bad)?,
            }
        }
        _ if name == "NTH_VALUE" => return Err(bad()),
        Expr::Identifier(id) => {
            return Err(format!("1327 42000 Undeclared variable: {}", id.value))
        }
        _ => return Err("1064 42000 Expected an unsigned integer position".into()),
    };
    if n == 0 && !matches!(name, "LAG" | "LEAD") {
        return Err(bad());
    }
    Ok(Some(n.try_into().unwrap_or(usize::MAX)))
}

impl Analytic {
    pub(crate) fn bind(
        name: &str,
        list: &[FunctionArg],
        scope: &Scope,
        args: &mut Args,
    ) -> Result<Self> {
        use FunctionArg::Unnamed;
        use FunctionArgExpr::{Expr as Arg, Wildcard};
        Ok(match (name, list) {
            ("RANK", []) => Self::Rank,
            ("DENSE_RANK", []) => Self::DenseRank,
            ("ROW_NUMBER", []) => Self::RowNumber,
            ("PERCENT_RANK", []) => Self::PercentRank,
            ("CUME_DIST", []) => Self::CumeDist,
            ("NTILE", [Unnamed(Arg(n))]) => {
                Self::Ntile(position(name, n, args)?.ok_or("missing bucket count")?)
            }
            ("COUNT", [Unnamed(Wildcard)]) => Self::Aggregate(name.into(), None),
            ("COUNT" | "SUM" | "MIN" | "MAX" | "AVG", [Unnamed(Arg(e))]) => {
                Self::Aggregate(name.into(), Some(Term::bind(e, scope, args)?))
            }
            ("FIRST_VALUE", [Unnamed(Arg(e))]) => Self::Nth(Term::bind(e, scope, args)?, Some(1)),
            ("LAST_VALUE", [Unnamed(Arg(e))]) => Self::Last(Term::bind(e, scope, args)?),
            ("NTH_VALUE", [Unnamed(Arg(e)), Unnamed(Arg(n))]) => {
                Self::Nth(Term::bind(e, scope, args)?, position(name, n, args)?)
            }
            ("LAG" | "LEAD", [Unnamed(Arg(e)), rest @ ..]) if rest.len() <= 2 => {
                let field = Term::bind(e, scope, args)?;
                let offset = match rest.first() {
                    Some(Unnamed(Arg(n))) => position(name, n, args)?.ok_or("missing offset")?,
                    None => 1,
                    _ => return Err("invalid offset".into()),
                };
                let default = match rest.get(1) {
                    Some(Unnamed(Arg(d))) => Some(Box::new(Term::bind(d, scope, args)?)),
                    None => None,
                    _ => return Err("invalid default".into()),
                };
                Self::Neighbor {
                    field,
                    preceding: name == "LAG",
                    offset,
                    default,
                }
            }
            _ => return Err("unsupported window function".into()),
        })
    }
}

// The first remainder buckets get one extra row each. Empty buckets trail
// the nonempty ones when the partition has fewer rows than buckets.
pub(super) fn bucket(i: usize, len: usize, n: usize) -> usize {
    if n >= len {
        return i + 1;
    }
    let size = len / n;
    let large = len % n;
    let split = large * (size + 1);
    if i < split {
        1 + i / (size + 1)
    } else {
        1 + large + (i - split) / size
    }
}

pub(super) fn ratio(n: usize, d: usize) -> Result<Cell> {
    let value = if d == 0 { 0. } else { n as f64 / d as f64 };
    Ok(Cell::Real(
        value
            .to_string()
            .parse()
            .map_err(|_| "invalid window ratio")?,
    ))
}

impl Window {
    pub(crate) fn validate_group(
        &self,
        function: &Analytic,
        keys: &[usize],
        width: usize,
        error: &str,
    ) -> Result<()> {
        use Analytic::*;
        for i in 0..width {
            if keys.contains(&i) {
                continue;
            }
            let used = match function {
                Nth(t, _) | Last(t) => t.references(i),
                Aggregate(_, Some(t)) => t.references(i),
                Neighbor { field, default, .. } => {
                    field.references(i) || default.as_ref().is_some_and(|t| t.references(i))
                }
                _ => false,
            };
            require(
                !used && !self.keys.contains(&i) && !self.order.iter().any(|(j, _)| *j == i),
                error,
            )?;
        }
        Ok(())
    }
}
