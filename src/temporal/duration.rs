use super::*;
use rust_decimal::{Decimal, RoundingStrategy};

pub(super) const SECOND: i128 = 1_000_000;
pub(super) const LIMIT: i128 = 3_020_399 * SECOND;

pub(super) fn warn(raw: &str) {
    diagnostics::expression_warning(1292, format!("Truncated incorrect time value: '{raw}'"));
}

fn seconds(value: &Cell) -> (Decimal, u32) {
    match value {
        Num(v) => (Decimal::from(*v), 0),
        Unsigned(v) => (Decimal::from(*v), 0),
        Fixed(d) => (*d, d.scale().min(6)),
        Real(d) => (*d, 6),
        _ => {
            let s = functions::string(value);
            if let Ok(d) = s.trim().parse::<Decimal>() {
                return (d, 6);
            }
            diagnostics::expression_warning(
                1292,
                format!("Truncated incorrect DECIMAL value: '{s}'"),
            );
            match numbers::numeric_prefix(value) {
                Ok(Real(d)) => (d, 6),
                _ => (Decimal::ZERO, 6),
            }
        }
    }
}

fn micros(d: Decimal) -> i128 {
    let strategy = if TRUNCATE.get() {
        RoundingStrategy::ToZero
    } else {
        RoundingStrategy::MidpointAwayFromZero
    };
    let rounded = d.round_dp_with_strategy(6, strategy);
    rounded.mantissa() * 10i128.pow(6 - rounded.scale())
}

pub(super) fn render(negative: bool, us: i128, scale: u32) -> String {
    let s = us / SECOND;
    let sign = if negative { "-" } else { "" };
    let mut time = format!("{sign}{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    if scale > 0 {
        let frac = us % SECOND / 10i128.pow(6 - scale);
        time.push_str(&format!(".{frac:0width$}", width = scale as usize));
    }
    time
}

pub(super) fn make(args: &[Cell]) -> Cell {
    let h = days::integer(&args[0]);
    let m = days::integer(&args[1]);
    let (s, scale) = seconds(&args[2]);
    if !(0..60).contains(&m) || s < Decimal::ZERO || s >= Decimal::from(60) {
        return Null;
    }
    let us = (i128::from(h.unsigned_abs()) * 3600 + i128::from(m) * 60) * SECOND + micros(s);
    if us > LIMIT {
        let signed = h < 0 && matches!(CALENDAR.get().1, Version::V84);
        warn(&render(signed, us, scale));
    }
    Text(render(h < 0, us.min(LIMIT), scale))
}

pub(super) fn from_seconds(value: &Cell) -> Cell {
    let (d, scale) = seconds(value);
    let mut us = micros(d).abs();
    let legacy = matches!(CALENDAR.get().1, Version::V84);
    // Later SEC_TO_TIME permits fractions of the last second.
    if us > LIMIT && (legacy || us >= LIMIT + SECOND) {
        warn(&functions::string(value));
        us = LIMIT;
    }
    Text(render(
        d.is_sign_negative() && (legacy || us != 0),
        us,
        scale,
    ))
}

pub(super) fn parse_clock(raw: &str) -> Option<i128> {
    let s = raw.trim();
    if (s.contains('-') && s.contains([' ', 'T'])) || s.len() == 14 {
        if let Ok(dt) = datetime(s) {
            return Some(
                i128::from(dt.num_seconds_from_midnight()) * SECOND
                    + i128::from(dt.nanosecond() / 1000),
            );
        }
    }
    let negative = s.starts_with('-');
    let s = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (clock, fraction) = s.split_once('.').unwrap_or((s, ""));
    let (days, clock) = match clock.split_once(' ') {
        Some((days, clock)) => (days.parse::<u64>().ok()?, clock.trim_start()),
        None => (0, clock),
    };
    let (h, m, sec) = if clock.contains(':') {
        let mut it = clock.split(':');
        let parts = (
            it.next()?.parse::<u64>().ok()?,
            it.next()?.parse::<u64>().ok()?,
            it.next().unwrap_or("0").parse::<u64>().ok()?,
        );
        if it.next().is_some() {
            return None;
        }
        parts
    } else {
        let n = clock.parse::<u64>().ok()?;
        (n / 10000, n / 100 % 100, n % 100)
    };
    if m >= 60 || sec >= 60 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let sub = if fraction.is_empty() {
        0
    } else {
        micros(format!("0.{fraction}").parse().ok()?)
    };
    let us = (((i128::from(days) * 24 + i128::from(h)) * 60 + i128::from(m)) * 60
        + i128::from(sec))
        * SECOND
        + sub;
    Some(if negative { -us } else { us })
}

pub(super) fn to_seconds(value: &Cell) -> Cell {
    let raw = functions::string(value);
    let Some(us) = parse_clock(&raw) else {
        warn(&raw);
        return Null;
    };
    if us.abs() > LIMIT {
        warn(&raw)
    }
    Num((us.clamp(-LIMIT, LIMIT) / SECOND) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_clock_and_day_prefix() {
        assert_eq!(parse_clock("-1 02:03:04.5"), Some(-93784500000));
        assert_eq!(parse_clock("00:00:59.9999999"), Some(60000000));
        assert_eq!(parse_clock("12:60:00"), None);
    }
}
