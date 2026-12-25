use super::*;
use bigdecimal::{BigDecimal, RoundingMode};

#[derive(Clone, Copy)]
pub(crate) struct DecimalType {
    precision: u32,
    scale: u32,
    unsigned: bool,
}

impl DecimalType {
    pub(super) fn parse(tokens: &[Token]) -> Result<(Self, &[Token])> {
        let (precision, scale, rest) = match tokens {
            [Token::LParen, Token::Number(p, _), Token::Comma, Token::Number(s, _), Token::RParen, rest @ ..] => {
                (p.as_str(), s.as_str(), rest)
            }
            [Token::LParen, Token::Number(p, _), Token::RParen, rest @ ..] => {
                (p.as_str(), "0", rest)
            }
            [Token::LParen, ..] => return Err("1064 42000 Invalid decimal declaration".into()),
            _ => ("10", "0", tokens),
        };
        let precision = precision
            .parse::<u32>()
            .map_err(|_| "invalid decimal precision")?;
        let scale = scale.parse::<u32>().map_err(|_| "invalid decimal scale")?;
        let precision = if precision == 0 && scale == 0 {
            10
        } else {
            precision
        };
        require(scale <= 30, "1425 42000 Decimal scale exceeds 30")?;
        require(precision <= 65, "1426 42000 Decimal precision exceeds 65")?;
        require(
            scale <= precision,
            "1427 42000 Decimal scale exceeds precision",
        )?;
        let (unsigned, rest) = match rest {
            [t, rest @ ..] if word(t) == "UNSIGNED" => (true, rest),
            [t, rest @ ..] if word(t) == "SIGNED" => (false, rest),
            _ => (false, rest),
        };
        Ok((
            Self {
                precision,
                scale,
                unsigned,
            },
            rest,
        ))
    }

    pub(super) fn metadata(self) -> Value {
        let length = self.precision + u32::from(!self.unsigned) + u32::from(self.scale != 0);
        json!({"type":246,"length":length,"charset":63,"decimals":self.scale,"flags":if self.unsigned {32} else {0}})
    }

    pub(super) fn convert(
        self,
        value: Cell,
        relaxed: bool,
        warnings: &mut Vec<(u16, String)>,
    ) -> Result<Cell> {
        let mut truncated = false;
        let number = match &value {
            Cell::Text(t) => {
                let text = t.trim();
                // Bound exponent expansion before rescaling a supplied string.
                let parsed = text.len() <= 128
                    && text.split_once(['e', 'E']).is_none_or(|(_, e)| {
                        e.parse::<i32>().is_ok_and(|n| n.unsigned_abs() <= 1000)
                    });
                match parsed.then(|| text.parse::<BigDecimal>().ok()).flatten() {
                    Some(n) => n,
                    None if relaxed => {
                        let prefix = text.trim_start_matches(['+', '-']).trim_start_matches('.');
                        if prefix.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                            truncated = true;
                            numbers::numeric_prefix(&value)?.big()?
                        } else {
                            warnings.push((1366, "Incorrect decimal value".into()));
                            BigDecimal::from(0)
                        }
                    }
                    None => return Err("1366 HY000 Incorrect decimal value".into()),
                }
            }
            _ => value.big()?,
        };
        let scale = i64::from(self.scale);
        let rounded = number.with_scale_round(scale, RoundingMode::HalfUp);
        if rounded.digits() > u64::from(self.precision) || (self.unsigned && number < 0i32) {
            require(relaxed, "1264 22003 Out of range decimal value")?;
            warnings.push((1264, "Out of range decimal value".into()));
            let max = BigDecimal::new("9".repeat(self.precision as usize).parse().unwrap(), scale);
            return Ok(Cell::Wide(if self.unsigned && number < 0i32 {
                BigDecimal::from(0).with_scale(scale)
            } else if rounded < 0i32 {
                -max
            } else {
                max
            }));
        }
        if truncated || rounded != number {
            warnings.push((1265, diagnostics::DECIMAL_TRUNCATION.into()));
        }
        Ok(Cell::Wide(rounded))
    }
}
