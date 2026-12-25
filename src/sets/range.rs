use super::*;
use bigdecimal::BigDecimal;
use chrono::{NaiveDateTime, TimeDelta};

const BAD_ORDER: &str = "3587 HY000 Window '<unnamed window>' with RANGE N PRECEDING/FOLLOWING frame requires exactly one ORDER BY expression, of numeric or temporal type";

pub(super) enum Offset {
    Number(BigDecimal),
    Interval(i64, String),
}

impl Offset {
    pub(super) fn parse(expr: &Expr, args: &mut Args) -> Result<Self> {
        let (value, unit) = match expr {
            Expr::Interval(i) => (
                i.value.as_ref(),
                Some(
                    i.leading_field
                        .as_ref()
                        .ok_or("expected interval unit")?
                        .to_string(),
                ),
            ),
            _ => (expr, None),
        };
        let n = match value {
            Expr::Value(Literal::Number(n, _)) => Cell::Text(n.clone()).big()?,
            Expr::Value(Literal::SingleQuotedString(n)) if unit.is_some() => {
                Cell::Text(n.clone()).big()?
            }
            Expr::Value(Literal::Placeholder(p)) if p == "?" => {
                let cell = Term::bind(value, &vec![], args)?.eval(&[])?;
                cell.big().map_err(|_| INVALID_BOUND)?
            }
            Expr::UnaryOp {
                op: UnaryOperator::Minus,
                ..
            } if unit.is_some() => return Err(INVALID_BOUND.into()),
            _ => return Err("expected a numeric or interval RANGE offset".into()),
        };
        require(n >= BigDecimal::from(0), INVALID_BOUND)?;
        if let Some(unit) = unit {
            use bigdecimal::ToPrimitive;
            if unit == "SECOND" && !n.is_integer() {
                let micros = (n * BigDecimal::from(1_000_000))
                    .to_i64()
                    .ok_or(INVALID_BOUND)?;
                return Ok(Self::Interval(micros, "MICROSECOND".into()));
            }
            require(n.is_integer(), INVALID_BOUND)?;
            Ok(Self::Interval(n.to_i64().ok_or(INVALID_BOUND)?, unit))
        } else {
            Ok(Self::Number(n))
        }
    }

    pub(super) fn validate(&self, kind: &DataType) -> Result<()> {
        use DataType::*;
        let temporal = matches!(kind, Date | Datetime(_) | Timestamp(..) | Time(..));
        let number = numbers::bounds(kind).is_some()
            || matches!(kind, Decimal(_) | Float(_) | Double | DoublePrecision);
        require(temporal || number, BAD_ORDER)?;
        match self {
            Self::Number(_) => require(number, "3588 HY000 Window '<unnamed window>' with RANGE frame has ORDER BY expression of datetime type. Only INTERVAL bound value allowed."),
            Self::Interval(..) => require(temporal, "3589 HY000 Window '<unnamed window>' with RANGE frame has ORDER BY expression of numeric type, INTERVAL bound value not allowed."),
        }
    }
}

impl Window {
    fn offsets(&self) -> impl Iterator<Item = &Offset> {
        [&self.start, &self.end]
            .into_iter()
            .filter_map(|b| match b {
                Bound::Range(offset, _) => Some(offset),
                _ => None,
            })
    }

    pub(crate) fn validate_range<'a>(
        &self,
        kind: impl Fn(usize) -> Option<&'a DataType>,
    ) -> Result<()> {
        for offset in self.offsets() {
            let [(index, _)] = self.order.as_slice() else {
                return Err(BAD_ORDER.into());
            };
            offset.validate(kind(*index).ok_or(BAD_ORDER)?)?;
        }
        Ok(())
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Null,
    Number(BigDecimal),
    DateTime(NaiveDateTime),
}

impl Key {
    fn from_cell(value: &Cell) -> Result<Self> {
        if value == &Cell::Null {
            return Ok(Self::Null);
        }
        if let Cell::Text(s) = value.raw() {
            if s.contains(':') && !s.contains(' ') {
                // Use a common midnight to order signed TIME durations past 24h.
                let (h, m, sec, ns) = temporal::parts(s.trim_start_matches('-'))?;
                let delta =
                    TimeDelta::seconds(h * 3600 + m * 60 + sec) + TimeDelta::nanoseconds(ns.into());
                let midnight = NaiveDateTime::default();
                return Ok(Self::DateTime(if s.starts_with('-') {
                    midnight - delta
                } else {
                    midnight + delta
                }));
            }
            return Ok(Self::DateTime(temporal::datetime(&s)?));
        }
        Ok(Self::Number(value.big()?))
    }

    fn shift(&self, offset: &Offset, subtract: bool) -> Result<Self> {
        match (self, offset) {
            (Self::Null, _) => Ok(Self::Null),
            (Self::Number(n), Offset::Number(d)) => {
                Ok(Self::Number(if subtract { n - d } else { n + d }))
            }
            (Self::DateTime(t), Offset::Interval(n, unit)) => {
                let n = if subtract { -*n } else { *n };
                Ok(Self::DateTime(
                    temporal::shift_datetime(*t, n, unit)?
                        .ok_or("1292 22007 Incorrect datetime value")?,
                ))
            }
            _ => Err(BAD_ORDER.into()),
        }
    }
}

pub(super) struct Keys {
    values: Vec<Key>,
    ascending: bool,
}

impl Keys {
    pub(super) fn new(w: &Window, rows: &[Row]) -> Result<Option<Self>> {
        if w.offsets().next().is_none() {
            return Ok(None);
        }
        let &[(column, ascending)] = w.order.as_slice() else {
            return Err(BAD_ORDER.into());
        };
        Ok(Some(Self {
            values: rows
                .iter()
                .map(|row| Key::from_cell(&row[column]))
                .collect::<Result<_>>()?,
            ascending,
        }))
    }

    fn cmp(&self, a: &Key, b: &Key) -> std::cmp::Ordering {
        if self.ascending {
            a.cmp(b)
        } else {
            b.cmp(a)
        }
    }

    pub(super) fn compare(&self, a: usize, b: usize) -> std::cmp::Ordering {
        self.cmp(&self.values[a], &self.values[b])
    }

    pub(super) fn index(
        &self,
        ids: &[usize],
        i: usize,
        end: bool,
        offset: &Offset,
        preceding: bool,
    ) -> Result<usize> {
        let target = self.values[ids[i]].shift(offset, preceding == self.ascending)?;
        // Include every peer at either endpoint. End is exclusive.
        Ok(ids.partition_point(|&id| {
            let ord = self.cmp(&self.values[id], &target);
            ord.is_lt() || (end && ord.is_eq())
        }))
    }
}
