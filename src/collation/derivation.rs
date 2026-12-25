use super::*;
use Term::*;

// MySQL derives comparison precedence from the expression type, even
// when a nullable column happens to contain NULL.
#[derive(Clone, Copy)]
pub(crate) struct Derivation<'a>(pub &'a str, pub i64);
const NUMBER: Derivation = Derivation("binary", 5);
const NULL: Derivation = Derivation("binary", 6);
const SYSTEM: Derivation = Derivation("utf8mb3_general_ci", 3);

pub(crate) fn inspect(name: &str) -> bool {
    matches!(name, "CHARSET" | "COLLATION" | "COERCIBILITY")
}
impl Derivation<'_> {
    pub(crate) fn result(self, name: &str) -> Cell {
        match name {
            "COLLATION" => Text(self.0.into()),
            "CHARSET" => Text(self.0.split('_').next().unwrap().into()),
            _ => Num(self.1),
        }
    }
}

pub(crate) fn system_metadata(name: &str, arg: &Expr) -> Option<Cell> {
    if let Expr::Function(f) = arg {
        if f.over.is_none()
            && matches!(&f.args,FunctionArguments::List(a) if a.args.is_empty() && a.clauses.is_empty())
            && matches!(
                f.name.to_string().to_ascii_uppercase().as_str(),
                "DATABASE" | "VERSION" | "USER" | "CURRENT_USER" | "SESSION_USER" | "CURRENT_ROLE"
            )
        {
            return Some(SYSTEM.result(name));
        }
    }
    None
}

pub(crate) fn validate_mode(mode: &str, charset: &str) -> Result<()> {
    if !SUPPORTED.contains(&mode)
        && !include_str!("../table/catalog/collations.tsv")
            .lines()
            .skip(1)
            .any(|line| line.split('\t').next() == Some(mode))
    {
        return Err(format!("1273 HY000 Unknown collation: '{mode}'"));
    }
    if mode.split('_').next() != Some(charset) {
        return Err(format!(
            "1253 42000 COLLATION '{mode}' is not valid for CHARACTER SET '{charset}'"
        ));
    }
    Ok(())
}

fn derive<'a, 'b: 'a>(
    term: &'a Term,
    field: &impl Fn(usize) -> Result<Derivation<'b>>,
) -> Result<Derivation<'a>> {
    let literal = Derivation(CONNECTION.get(), 4);
    Ok(match term {
        Convert(_, mode) => Derivation(mode, 2),
        Cast(_, DataType::Char(_) | DataType::Varchar(_)) => Derivation(CONNECTION.get(), 2),
        Cast(_, DataType::Binary(_) | DataType::Varbinary(_)) => Derivation("binary", 2),
        Func(n, _) if matches!(n.as_str(), "INET6_ATON" | "UUID_TO_BIN") => Derivation("binary", 4),
        Func(n, _) if n == "UUID" => Derivation("utf8mb3_general_ci", 4),
        Func(n, _) if matches!(n.as_str(), "INET6_NTOA" | "INET_NTOA" | "BIN_TO_UUID") => literal,
        Const(Null) => NULL,
        Const(Text(_)) => literal,
        Const(Bytes(_)) | BinaryString(_) => Derivation("binary", 4),
        Const(Collated(v)) => Derivation(&v.collation, 4),
        Field(i) => field(*i)?,
        Func(n, args) if n == "COLLATE" => {
            let Const(Text(mode)) = &args[1] else {
                return Err("expected collation".into());
            };
            let input = derive(&args[0], field)?;
            let charset = match input {
                Derivation(_, 5) => "utf8mb4",
                Derivation(name, _) => name.split('_').next().unwrap(),
            };
            validate_mode(mode, charset)?;
            Derivation(mode, 0)
        }
        Func(n, args) if matches!(n.as_str(), "COLLATION" | "CHARSET") => {
            derive(&args[0], field)?;
            Derivation(SYSTEM.0, 4)
        }
        Func(n, args)
            if matches!(
                n.as_str(),
                "UPPER"
                    | "LOWER"
                    | "LCASE"
                    | "UCASE"
                    | "TRIM"
                    | "LTRIM"
                    | "RTRIM"
                    | "REVERSE"
                    | "SUBSTRING"
                    | "SUBSTR"
                    | "LEFT"
                    | "RIGHT"
                    | "REPEAT"
            ) =>
        {
            derive(&args[0], field)?
        }
        Func(n, args) if matches!(n.as_str(), "CONCAT" | "CONCAT_WS" | "COALESCE" | "IFNULL") => {
            let mut best = NULL;
            for arg in args {
                let d = derive(arg, field)?;
                if d.1 < best.1 || (d.1 == best.1 && d.0.ends_with("_bin")) {
                    best = d;
                }
            }
            if best.1 == 5 {
                literal
            } else {
                best
            }
        }
        _ => NUMBER,
    })
}

// VALUES and other scalar contexts have no source table. Never infer
// a field's declared type from a single runtime value.
pub(crate) fn scalar_metadata(name: &str, arg: &Term) -> Result<Cell> {
    Ok(derive(arg, &|_| {
        Err("column metadata unavailable in this context".into())
    })?
    .result(name))
}

// Resolve metadata before row evaluation so empty and NULL rows do not
// influence the result. Walk nested calls, including predicates in WHERE.
pub(crate) fn bind_metadata<'a>(
    term: &mut Term,
    field: &impl Fn(usize) -> Result<Derivation<'a>>,
) -> Result<()> {
    if explicit_mode(term).is_some() {
        derive(term, field)?;
    }
    match term {
        Func(n, args) if inspect(n) => *term = Const(derive(&args[0], field)?.result(n)),
        Func(_, args) | TimeMath(_, args, _) => {
            for arg in args {
                bind_metadata(arg, field)?
            }
        }
        Convert(x, _) | Cast(x, _) | Not(x) | IsNull(x, _) | Round(x, _) => {
            bind_metadata(x, field)?
        }
        Shift(x, y, _, _) | Binary(x, _, y) => {
            bind_metadata(x, field)?;
            bind_metadata(y, field)?;
        }
        Case(arms, other) => {
            for (x, y) in arms {
                bind_metadata(x, field)?;
                bind_metadata(y, field)?;
            }
            bind_metadata(other, field)?;
        }
        In(x, list, _) => {
            bind_metadata(x, field)?;
            for arg in list {
                bind_metadata(arg, field)?;
            }
        }
        _ => (),
    }
    Ok(())
}

pub(crate) fn explicit_mode(t: &Term) -> Option<&str> {
    if let Func(name, args) = t {
        if let ("COLLATE", [_, Const(Text(mode))]) = (name.as_str(), args.as_slice()) {
            return Some(mode);
        }
    }
    None
}

pub(crate) fn compare(left: &Term, right: &Term, a: Cell, b: Cell) -> Result<(Cell, Cell)> {
    let mode = match (explicit_mode(left), explicit_mode(right)) {
        (Some(x), Some(y)) if x != y => {
            return Err(format!(
                "1267 HY000 Illegal mix of collations ({x},EXPLICIT) and ({y},EXPLICIT)"
            ))
        }
        (Some(x), _) | (_, Some(x)) => x,
        _ => return Ok(pair(a, b)),
    };
    Ok((a.with_mode(mode), b.with_mode(mode)))
}
