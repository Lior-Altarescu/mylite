use super::*;

#[derive(Clone)]
pub(crate) struct Signature {
    pub inputs: Vec<VariableType>,
    pub output: VariableType,
}

#[derive(Clone, Copy)]
pub(crate) enum VariableType {
    Integer(integer::IntegerType),
    Decimal(decimal::DecimalType),
    Temporal(dates::TemporalType),
    Varchar(usize),
    Text,
}

impl VariableType {
    pub(super) fn parse<'a>(ty: &Token, rest: &'a [Token]) -> Result<(Self, &'a [Token])> {
        match word(ty).as_str() {
            "DECIMAL" | "NUMERIC" | "DEC" | "FIXED" => {
                let (ty, rest) = decimal::DecimalType::parse(rest)?;
                Ok((Self::Decimal(ty), rest))
            }
            name @ ("DATE" | "TIME" | "DATETIME" | "TIMESTAMP" | "YEAR") => {
                let (ty, rest) = dates::TemporalType::parse(name, rest)?;
                Ok((Self::Temporal(ty), rest))
            }
            "VARCHAR" => {
                let [Token::LParen, Token::Number(size, _), Token::RParen, tail @ ..] = rest else {
                    return Err("1064 42000 Expected VARCHAR length".into());
                };
                let size = size.parse().map_err(|_| "invalid VARCHAR length")?;
                require(size <= 16383, "1074 42000 Column length too big")?;
                Ok((Self::Varchar(size), tail))
            }
            "TEXT" => Ok((Self::Text, rest)),
            _ => {
                let (ty, rest) = integer::IntegerType::parse(ty, rest)?;
                Ok((Self::Integer(ty), rest))
            }
        }
    }

    pub(crate) fn convert(
        self,
        value: Cell,
        input: bool,
        relaxed: bool,
        warnings: &mut Vec<(u16, String)>,
    ) -> Result<Cell> {
        if value == Cell::Null {
            return Ok(value);
        }
        if let Self::Integer(ty) = self {
            return ty.convert(value, relaxed, warnings);
        }
        if let Self::Decimal(ty) = self {
            return ty.convert(value, relaxed, warnings);
        }
        if let Self::Temporal(ty) = self {
            return ty.convert(value, relaxed, warnings);
        }
        let mut text = functions::string(&value);
        // VARCHAR counts Unicode characters. TEXT limits the encoded bytes.
        let end = match self {
            Self::Varchar(size) => text.char_indices().nth(size).map(|(i, _)| i),
            Self::Text if text.len() > 65535 => {
                let mut end = 65535;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                Some(end)
            }
            _ => None,
        };
        if let Some(end) = end {
            if !relaxed {
                if !input {
                    return Err("1265 01000 Data truncated for routine variable".into());
                }
                require(
                    text[end..].bytes().all(|c| c == b' '),
                    "1406 22001 Data too long for routine parameter",
                )?;
            }
            warnings.push((1265, "Data truncated for routine variable".into()));
            text.truncate(end);
        }
        Ok(Cell::Text(text))
    }

    pub(crate) fn metadata(self, version: Version, charset: u16, out: bool) -> Value {
        let (ty, length, flags) = match self {
            Self::Temporal(t) => {
                return t.metadata(charset, out || !matches!(version, Version::V84))
            }
            Self::Decimal(d) => return d.metadata(),
            Self::Integer(i) => {
                let (ty, length, flags) = i.metadata();
                return json!({"type":ty, "length":length, "flags":flags, "charset":63});
            }
            Self::Varchar(size) => (253, size * 4, 0),
            Self::Text => (252, if out { 65535 } else { 65535 * 4 }, 16),
        };
        json!({"type":ty, "length":length, "flags":flags, "charset":if out {63} else {charset}})
    }
}
