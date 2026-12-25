use super::*;
#[cfg(not(target_arch = "wasm32"))]
use chrono::{NaiveDateTime, TimeDelta};

#[derive(Clone)]
enum Base {
    Literal(String),
    Now,
    Today,
    Null,
}

#[derive(Clone)]
pub(super) struct TimeSpec {
    base: Base,
    offsets: Vec<(i64, String)>,
}

fn interval(
    t: &mut &[Token],
    subtract: bool,
    warnings: &mut Vec<(u16, String)>,
) -> Result<(i64, String)> {
    require(consume(t, "INTERVAL"), BAD)?;
    let (n, unit) = quantity(t, false, warnings)?;
    Ok((
        if subtract {
            n.checked_neg().ok_or(BAD)?
        } else {
            n
        },
        unit,
    ))
}

// Recurrences retain their original field for SHOW CREATE. For date
// arithmetic, convert compound fields to seconds or calendar months.
pub(super) fn quantity(
    t: &mut &[Token],
    recurring: bool,
    warnings: &mut Vec<(u16, String)>,
) -> Result<(i64, String)> {
    use rust_decimal::{Decimal, RoundingStrategy};
    let negative = matches!(t.first(), Some(Token::Minus));
    if matches!(t.first(), Some(Token::Minus | Token::Plus)) {
        take(t)?;
    }
    let (text, quoted) = match take(t)? {
        token if recurring && word(token) == "NULL" => {
            return Err("1525 HY000 Incorrect INTERVAL value: 'NULL'".into());
        }
        Token::Number(n, _) => (n, false),
        Token::SingleQuotedString(n) | Token::DoubleQuotedString(n) => (n, true),
        _ => return Err(BAD.into()),
    };
    let unit = word(take(t)?);
    let (n, unit) = match unit.as_str() {
        "MICROSECOND" | "SECOND_MICROSECOND" | "MINUTE_MICROSECOND" | "HOUR_MICROSECOND"
        | "DAY_MICROSECOND"
            if recurring =>
        {
            return Err(
                "1235 42000 This version of MySQL doesn't yet support 'MICROSECOND'".into(),
            );
        }
        "MICROSECOND" | "SECOND" | "MINUTE" | "HOUR" | "DAY" | "WEEK" | "MONTH" | "QUARTER"
        | "YEAR" => {
            let value = text
                .trim()
                .parse::<Decimal>()
                .map_err(|_| if recurring { INVALID_PERIOD } else { BAD })?;
            if quoted && unit != "SECOND" && text.contains('.') {
                warnings.push((1292, format!("Truncated incorrect INTEGER value: '{text}'")));
            }
            if unit == "SECOND" && !recurring && !value.fract().is_zero() {
                let micros = value.checked_mul(Decimal::from(1_000_000)).ok_or(BAD)?;
                (
                    i64::try_from(micros.trunc()).map_err(|_| BAD)?,
                    "MICROSECOND".into(),
                )
            } else {
                let rounded = if quoted || unit == "SECOND" {
                    value.trunc()
                } else {
                    value.round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero)
                };
                (i64::try_from(rounded).map_err(|_| BAD)?, unit)
            }
        }
        _ => {
            let (n, normalized) = compound::interval(text, &unit)?;
            if recurring {
                (n / compound::scale(&unit), unit)
            } else {
                (n, normalized)
            }
        }
    };
    Ok((
        if negative {
            n.checked_neg().ok_or(BAD)?
        } else {
            n
        },
        unit,
    ))
}

impl TimeSpec {
    pub(super) fn parse(t: &mut &[Token], warnings: &mut Vec<(u16, String)>) -> Result<Self> {
        Self::expression(t, 0, warnings)
    }

    fn expression(t: &mut &[Token], depth: u8, warnings: &mut Vec<(u16, String)>) -> Result<Self> {
        require(depth < 32, BAD)?;
        let name = t.first().map(word).unwrap_or_default();
        let mut spec = match name.as_str() {
            "DATE_ADD" | "DATE_SUB" | "ADDDATE" | "SUBDATE" | "TIMESTAMP" | ""
                if matches!(t.first(), Some(Token::LParen)) || !name.is_empty() =>
            {
                if !name.is_empty() {
                    take(t)?;
                }
                require(take(t)? == &Token::LParen, BAD)?;
                let mut inner = Self::expression(t, depth + 1, warnings)?;
                if !matches!(name.as_str(), "" | "TIMESTAMP") {
                    require(take(t)? == &Token::Comma, BAD)?;
                    inner.offsets.push(interval(
                        t,
                        matches!(name.as_str(), "DATE_SUB" | "SUBDATE"),
                        warnings,
                    )?);
                }
                require(take(t)? == &Token::RParen, BAD)?;
                inner
            }
            _ => {
                let base = match name.as_str() {
                    "CURRENT_TIMESTAMP" | "NOW" | "LOCALTIME" | "LOCALTIMESTAMP"
                    | "CURRENT_DATE" | "CURDATE" => {
                        take(t)?;
                        let today = matches!(name.as_str(), "CURRENT_DATE" | "CURDATE");
                        if matches!(t.first(), Some(Token::LParen)) {
                            take(t)?;
                            if let Some(Token::Number(p, _)) = t.first() {
                                require(!today, BAD)?;
                                if p.parse::<u32>().map_err(|_| BAD)? > 6 {
                                    return Err(format!(
                                        "1426 42000 Too-big precision {p} specified for 'now'. Maximum is 6."
                                    ));
                                }
                                take(t)?;
                            }
                            require(take(t)? == &Token::RParen, BAD)?;
                        }
                        if today { Base::Today } else { Base::Now }
                    }
                    "NULL" => {
                        take(t)?;
                        Base::Null
                    }
                    _ => Base::Literal(literal(t)?),
                };
                Self {
                    base,
                    offsets: Vec::new(),
                }
            }
        };
        while matches!(t.first(), Some(Token::Plus | Token::Minus)) {
            let subtract = take(t)? == &Token::Minus;
            spec.offsets.push(interval(t, subtract, warnings)?);
        }
        Ok(spec)
    }

    fn resolve(self, now: &str, clause: &str) -> Result<String> {
        let invalid = |text: &str| format!("1525 HY000 Incorrect {clause} value: '{text}'");
        let source = match &self.base {
            Base::Literal(s) => s.as_str(),
            Base::Now => now,
            Base::Today => now.get(..10).ok_or(BAD)?,
            Base::Null => return Err(invalid("NULL")),
        };
        let mut dt = temporal::datetime(source).map_err(|_| invalid(source))?;
        for (amount, unit) in self.offsets {
            dt = temporal::shift_datetime(dt, amount, &unit)
                .map_err(|_| invalid("NULL"))?
                .ok_or_else(|| invalid("NULL"))?;
        }
        if !temporal::valid_event_time(dt) {
            return Err(invalid(source));
        }
        Ok(dt.format("%Y-%m-%d %H:%M:%S").to_string())
    }
}
impl Schedule<TimeSpec> {
    pub(super) fn resolve(self, now: &str) -> Result<Schedule> {
        Ok(match self {
            Self::Once(at) => Schedule::Once(at.resolve(now, "AT")?),
            Self::Every {
                amount,
                unit,
                start,
                end,
            } => Schedule::Every {
                amount,
                unit,
                start: start.map(|t| t.resolve(now, "STARTS")).transpose()?,
                end: end.map(|t| t.resolve(now, "ENDS")).transpose()?,
            },
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn seconds(unit: &str) -> Option<i64> {
    Some(match unit {
        "SECOND" | "DAY_SECOND" | "DAY_MINUTE" | "DAY_HOUR" | "HOUR_SECOND" | "HOUR_MINUTE"
        | "MINUTE_SECOND" => compound::scale(unit),
        "MINUTE" => 60,
        "HOUR" => 3600,
        "DAY" => 86400,
        "WEEK" => 604800,
        _ => return None,
    })
}
#[cfg(not(target_arch = "wasm32"))]
impl Schedule {
    // Anchor recurring invocations to STARTS. When the scheduler is resumed,
    // skip missed periods instead of replaying a backlog of writes.
    pub(super) fn due(&self, now: NaiveDateTime, last: Option<&str>) -> Result<(bool, bool)> {
        let Self::Every {
            amount,
            unit,
            start,
            end,
        } = self
        else {
            let Self::Once(at) = self else { unreachable!() };
            let due = temporal::datetime(at)? <= now;
            return Ok((due, due));
        };
        let start = temporal::datetime(start.as_deref().ok_or(BAD)?)?;
        if now < start {
            return Ok((false, false));
        }
        let end = end.as_deref().map(temporal::datetime).transpose()?;
        if end.is_some_and(|e| now > e) {
            return Ok((false, true));
        }
        let slot = if let Some(scale) = seconds(unit) {
            let period = scale * i64::from(*amount);
            let elapsed = (now - start).num_seconds();
            start + TimeDelta::seconds(elapsed - elapsed % period)
        } else {
            use chrono::Datelike;
            let months =
                (now.year() - start.year()) * 12 + now.month() as i32 - start.month() as i32;
            let period = u64::from(*amount)
                * match unit.as_str() {
                    "QUARTER" => 3,
                    "YEAR" => 12,
                    _ => 1,
                };
            let mut offset = (months as u64 / period) * period;
            let mut slot = temporal::shift_datetime(start, offset as i64, "MONTH")?.ok_or(BAD)?;
            if slot > now {
                offset -= period;
                slot = temporal::shift_datetime(start, offset as i64, "MONTH")?.ok_or(BAD)?;
            }
            slot
        };
        let due = last
            .map(temporal::datetime)
            .transpose()?
            .is_none_or(|t| t < slot);
        Ok((due, end == Some(now)))
    }
}
