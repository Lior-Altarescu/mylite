use super::*;
use rust_decimal::{Decimal, RoundingStrategy};

// MySQL's 64-bit conversion functions extend beyond the TIMESTAMP
// column range, up to 3001-01-18 23:59:59.999999 UTC.
const MAX_SECONDS: i64 = 32_536_771_199;

fn render(dt: NaiveDateTime, precision: u32) -> String {
    let mut value = dt.format("%Y-%m-%d %H:%M:%S").to_string();
    if precision != 0 {
        value.push_str(&format!(
            ".{:0width$}",
            dt.nanosecond() / 10u32.pow(9 - precision),
            width = precision as usize
        ));
    }
    value
}

pub(super) fn from_unix(a: &[Cell]) -> Result<Cell> {
    let (number, precision) = match &a[0] {
        Num(n) => (Decimal::from(*n), 0),
        Unsigned(n) => (Decimal::from(*n), 0),
        Fixed(n) => (*n, n.scale().min(6)),
        Real(n) => (*n, 6),
        Text(_) => match numbers::numeric_prefix(&a[0]) {
            Ok(Real(n)) => (n, 6),
            _ => return Ok(Null),
        },
        _ => return Ok(Null),
    };
    if number < Decimal::ZERO || number >= Decimal::from(MAX_SECONDS + 1) {
        return Ok(Null);
    }
    let strategy = if TRUNCATE.get() {
        RoundingStrategy::ToZero
    } else {
        RoundingStrategy::MidpointAwayFromZero
    };
    let mut seconds = number.round_dp_with_strategy(6, strategy);
    seconds.rescale(6);
    let micros = seconds.mantissa() as i64;
    if micros / 1_000_000 > MAX_SECONDS {
        return Ok(Null);
    }
    let utc = chrono::DateTime::from_timestamp_micros(micros)
        .ok_or(BAD)?
        .naive_utc();
    let result = Text(render(ZONE.get().local(utc), precision));
    if let Some(format) = a.get(1) {
        return eval("DATE_FORMAT", &[result, format.clone()]);
    }
    Ok(result)
}

pub(super) fn convert(name: &str, t: &str, a: &[Cell]) -> Result<Cell> {
    let Ok(mut local) = datetime(t) else {
        return Ok(if name == "UNIX_TIMESTAMP" {
            Fixed(Decimal::new(0, 6))
        } else {
            Null
        });
    };
    let precision = fraction_width(t);
    if !TRUNCATE.get() {
        local += TimeDelta::nanoseconds(500);
    }
    let (from, to) = if name == "CONVERT_TZ" {
        let (Text(src), Text(dest)) = (&a[1], &a[2]) else {
            return Ok(Null);
        };
        let (Some(src), Some(dest)) = (Zone::find(src), Zone::find(dest)) else {
            return Ok(Null);
        };
        (src, dest)
    } else {
        (ZONE.get(), Zone::UTC)
    };
    let utc = from.utc(local, false)?;
    let seconds = utc.and_utc().timestamp();
    let valid = (1..=MAX_SECONDS).contains(&seconds);
    if name == "CONVERT_TZ" {
        return Ok(Text(render(
            if valid { to.local(utc) } else { local },
            precision,
        )));
    }
    unix(utc, precision)
}
pub(super) fn unix(utc: NaiveDateTime, precision: u32) -> Result<Cell> {
    let seconds = utc.and_utc().timestamp();
    let valid = (1..=MAX_SECONDS).contains(&seconds);
    if precision == 0 {
        return Ok(Num(if valid { seconds } else { 0 }));
    }
    let micros = if valid {
        utc.and_utc().timestamp_micros()
    } else {
        0
    };
    let mut result = Decimal::new(micros, 6);
    result.rescale(precision);
    Ok(Fixed(result))
}
