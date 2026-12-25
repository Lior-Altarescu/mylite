use super::*;
use chrono::Timelike;

#[derive(Clone, Copy)]
pub(crate) enum TemporalType {
    Date,
    Time(u8),
    Datetime(u8),
    Timestamp(u8),
    Year,
}

impl TemporalType {
    pub(super) fn parse<'a>(name: &str, rest: &'a [Token]) -> Result<(Self, &'a [Token])> {
        if name == "DATE" {
            return Ok((Self::Date, rest));
        }
        let (p, rest) = match rest {
            [Token::LParen, Token::Number(size, _), Token::RParen, tail @ ..] => {
                let p = size
                    .parse::<u32>()
                    .map_err(|_| "invalid temporal precision")?;
                if name == "YEAR" {
                    require(p == 4, "1818 HY000 Invalid YEAR column length")?;
                }
                require(p <= 6, "1426 42000 Too-big temporal precision")?;
                (p as u8, tail)
            }
            _ => (0, rest),
        };
        let ty = match name {
            "TIME" => Self::Time(p),
            "DATETIME" => Self::Datetime(p),
            "TIMESTAMP" => Self::Timestamp(p),
            "YEAR" => Self::Year,
            _ => unreachable!(),
        };
        Ok((ty, rest))
    }

    pub(super) fn metadata(self, charset: u16, binary: bool) -> Value {
        let (ty, width, p) = match self {
            Self::Date => (10, 10, 0),
            Self::Time(p) => (11, 10, p),
            Self::Datetime(p) => (12, 19, p),
            Self::Timestamp(p) => (7, 19, p),
            Self::Year => return json!({"type":13,"length":4,"charset":63,"flags":96,"decimals":0}),
        };
        // Only 8.4 function columns use the connection character width.
        // Newer releases and all binary OUT fields use the display width.
        let length = (width + p + u8::from(p != 0)) * if binary { 1 } else { 4 };
        json!({"type":ty,"length":length,"charset":if binary {63} else {charset},"flags":128,"decimals":p})
    }

    pub(super) fn convert(
        self,
        value: Cell,
        relaxed: bool,
        warnings: &mut Vec<(u16, String)>,
    ) -> Result<Cell> {
        if matches!(self, Self::Year) {
            let short_zero = matches!(&value, Cell::Text(t) if t.trim().len() < 4);
            let year = integer::IntegerType::year_input(value, relaxed, warnings)?;
            return Ok(Cell::Num(match year {
                0 if !short_zero => 0,
                0..=69 => year + 2000,
                70..=99 => year + 1900,
                1901..=2155 => year,
                _ => {
                    require(relaxed, "1264 22003 Out of range year value")?;
                    warnings.push((1264, "Out of range year value".into()));
                    0
                }
            }));
        }
        let text = functions::string(&value);
        let text = text.trim();
        let kind = match self {
            Self::Date => {
                let d = temporal::datetime(text)?;
                if d.num_seconds_from_midnight() != 0 || d.nanosecond() != 0 {
                    warnings.push((1292, diagnostics::DATE_TRUNCATION.into()));
                }
                return Ok(Cell::Text(d.date().to_string()));
            }
            Self::Time(p) => DataType::Time(Some(p.into()), TimezoneInfo::None),
            Self::Datetime(p) => DataType::Datetime(Some(p.into())),
            Self::Timestamp(p) => DataType::Timestamp(Some(p.into()), TimezoneInfo::None),
            Self::Year => unreachable!(),
        };
        let normalized = temporal::normalize(&kind, text)?;
        if matches!(self, Self::Timestamp(_)) {
            Ok(Cell::Timestamp(normalized))
        } else {
            Ok(Cell::Text(normalized))
        }
    }
}
