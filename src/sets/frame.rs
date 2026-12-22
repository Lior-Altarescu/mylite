use super::*;
use bigdecimal::BigDecimal;
use chrono::NaiveDateTime;

const INVALID: &str = "3586 HY000 Invalid window frame";
const ORDER: &str = "3587 HY000 RANGE offset requires one compatible ORDER BY column";

enum Edge {
    Start,
    End,
    Current,
    Rows(i64),
    Number(BigDecimal),
    Interval(i64, String),
}

impl Edge {
    fn parse(bound: &WindowFrameBound, range: bool) -> Result<Self> {
        use WindowFrameBound::*;
        let e = match bound {
            Preceding(None) => return Ok(Self::Start),
            Following(None) => return Ok(Self::End),
            CurrentRow => return Ok(Self::Current),
            Preceding(Some(e)) | Following(Some(e)) => &**e,
        };
        let preceding = matches!(bound, Preceding(_));
        if let Expr::Interval(interval) = e {
            require(range && interval.last_field.is_none(), INVALID)?;
            let unit = interval.leading_field.as_ref().ok_or(INVALID)?.to_string().to_uppercase();
            let value = match interval.value.as_ref() {
                Expr::Value(Literal::Number(n, _) | Literal::SingleQuotedString(n)) => n,
                _ => return Err(INVALID.into()),
            };
            let (n, unit) = temporal::quantity(value, &unit).map_err(|_| INVALID)?;
            require(n >= 0, INVALID)?;
            return Ok(Self::Interval(if preceding { -n } else { n }, unit.to_owned()));
        }
        let Expr::Value(Literal::Number(n, _)) = e else { return Err(INVALID.into()) };
        if range {
            require(n.len() <= 66 && n.bytes().all(|c| c.is_ascii_digit() || c == b'.'), INVALID)?;
            let value = n.parse::<BigDecimal>().map_err(|_| INVALID)?;
            Ok(Self::Number(if preceding { -value } else { value }))
        } else {
            let n = n.parse::<u32>().map_err(|_| INVALID)? as i64;
            Ok(Self::Rows(if preceding { -n } else { n }))
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Number(BigDecimal),
    Temporal(NaiveDateTime),
}

// Convert each ORDER BY value only once. Use these same keys for sorting,
// identifying peers, and searching for inclusive frame boundaries.
pub(super) struct Frame {
    start: Edge,
    end: Edge,
    range: bool,
    keys: Option<Vec<Option<Key>>>,
    asc: bool,
}

impl Frame {
    pub fn bind(spec: Option<&WindowFrame>, order: &[(usize, bool)], rows: &[Row]) -> Result<Self> {
        let Some(f) = spec else {
            return Ok(Self { start: Edge::Start, end: Edge::Current, range: true, keys: None, asc: true });
        };
        let range = f.units == WindowFrameUnits::Range;
        require(range || f.units == WindowFrameUnits::Rows, "unsupported window frame")?;
        let last = f.end_bound.as_ref().unwrap_or(&WindowFrameBound::CurrentRow);
        use WindowFrameBound::*;
        require(!matches!(f.start_bound, Following(None)) && !matches!(last, Preceding(None))
            && !matches!((&f.start_bound, last), (Following(_), CurrentRow | Preceding(_)) | (CurrentRow, Preceding(_))), INVALID)?;
        let start = Edge::parse(&f.start_bound, range)?;
        let end = Edge::parse(last, range)?;
        let edges = [&start, &end];
        let numeric = edges.iter().any(|e| matches!(e, Edge::Number(_)));
        let temporal = edges.iter().any(|e| matches!(e, Edge::Interval(..)));
        let mut keys = None;
        let mut asc = true;
        if numeric || temporal {
            require(!(numeric && temporal) && order.len() == 1, ORDER)?;
            let (k, direction) = order[0];
            asc = direction;
            let mut values = Vec::with_capacity(rows.len());
            for row in rows {
                interrupt::check()?;
                let v = &row[k];
                values.push(if *v == Cell::Null {
                    None
                } else if temporal {
                    Some(Key::Temporal(temporal::range_key(v).map_err(|_| ORDER)?))
                } else {
                    require(!matches!(v, Cell::Text(_) | Cell::Collated(_)), ORDER)?;
                    Some(Key::Number(v.big().map_err(|_| ORDER)?))
                });
            }
            keys = Some(values);
        }
        Ok(Self { start, end, range, keys, asc })
    }

    pub fn compare(&self, a: usize, b: usize) -> Option<std::cmp::Ordering> {
        let keys = self.keys.as_ref()?;
        let cmp = keys[a].cmp(&keys[b]);
        Some(if self.asc { cmp } else { cmp.reverse() })
    }

    pub fn bounds(&self, ids: &[usize], i: usize, first: usize, after: usize) -> Result<(usize, usize)> {
        let bound = |edge: &Edge, upper: bool| -> Result<usize> {
            let position = i + usize::from(upper);
            let peer = if upper { after } else { first };
            match edge {
                Edge::Start => return Ok(0),
                Edge::End => return Ok(ids.len()),
                Edge::Current => return Ok(if self.range { peer } else { position }),
                Edge::Rows(n) => return Ok((position as i64 + n).clamp(0, ids.len() as i64) as usize),
                _ => {}
            }
            let keys = self.keys.as_ref().ok_or(ORDER)?;
            let Some(value) = &keys[ids[i]] else { return Ok(peer) };
            let limit = match (edge, value) {
                (Edge::Number(delta), Key::Number(x)) => Key::Number(if self.asc { x + delta } else { x - delta }),
                (Edge::Interval(n, unit), Key::Temporal(x)) => {
                    let amount = if self.asc { *n } else { -*n };
                    let Some(limit) = temporal::shift_datetime(*x, amount, unit)? else {
                        return Ok(if *n < 0 { 0 } else { ids.len() });
                    };
                    Key::Temporal(limit)
                }
                _ => return Err(ORDER.into()),
            };
            Ok(ids.partition_point(|&j| {
                let Some(other) = &keys[j] else { return self.asc };
                let cmp = other.cmp(&limit);
                if cmp.is_eq() { upper } else { cmp.is_lt() == self.asc }
            }))
        };
        let start = bound(&self.start, false)?;
        let end = bound(&self.end, true)?;
        // Two bounds pointing the same way may delimit an empty frame.
        Ok((start.min(end), end))
    }
}
