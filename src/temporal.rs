use super::*;
mod quantity;
pub(crate) use quantity::{compound, quantity};
use chrono::{Datelike, NaiveDate, NaiveDateTime, TimeDelta, Timelike};
use Cell::*;
const BAD: &str = "1292 22007 Incorrect datetime value";
fn date(t: &str) -> Result<NaiveDate> {
    let format = if t.len() == 8 && t.bytes().all(|c| c.is_ascii_digit()) {
        "%Y%m%d"
    } else {
        "%Y-%m-%d"
    };
    let d = NaiveDate::parse_from_str(t, format).map_err(|_| BAD)?;
    require((1000..=9999).contains(&d.year()), BAD)?;
    Ok(d)
}
fn parts(t: &str) -> Result<(i64, i64, i64, u32)> {
    let (t, frac) = t.split_once('.').unwrap_or((t, ""));
    require(
        frac.len() <= 9 && frac.bytes().all(|b| b.is_ascii_digit()),
        BAD,
    )?;
    let mut pieces = t.split(':');
    let mut part = || pieces.next().ok_or(BAD)?.parse::<i64>().map_err(|_| BAD);
    let (h, m, s) = (part()?, part()?, part()?);
    require(
        pieces.next().is_none()
            && (0..839).contains(&h)
            && (0..60).contains(&m)
            && (0..60).contains(&s),
        BAD,
    )?;
    Ok((h, m, s, format!("{frac:0<9}").parse().map_err(|_| BAD)?))
}
fn datetime(t: &str) -> Result<NaiveDateTime> {
    if t.len() == 14 && t.bytes().all(|c| c.is_ascii_digit()) {
        let d = NaiveDateTime::parse_from_str(t, "%Y%m%d%H%M%S").map_err(|_| BAD)?;
        require(d.year() >= 1000, BAD)?;
        return Ok(d);
    }
    let (d, t) = t.split_once([' ', 'T']).unwrap_or((t, "00:00:00"));
    let (h, m, s, n) = parts(t)?;
    date(d)?
        .and_hms_nano_opt(h as u32, m as u32, s as u32, n)
        .ok_or(BAD.into())
}
pub(super) fn normalize(kind: &DataType, t: &str) -> Result<String> {
    let p = match kind {
        DataType::Date => return Ok(date(t)?.to_string()),
        DataType::Time(p, _) | DataType::Timestamp(p, _) | DataType::Datetime(p) => p.unwrap_or(0),
        _ => return Err(BAD.into()),
    };
    require(p <= 6, "1426 42000 Too-big precision")?;
    let unit = 10u32.pow(9 - p as u32);
    let rounding = if TRUNCATE.get() { 0 } else { unit / 2 };
    let suffix = |ns: u32| {
        if p == 0 {
            String::new()
        } else {
            format!(".{:0width$}", ns / unit, width = p as usize)
        }
    };
    if matches!(kind, DataType::Time(..)) {
        let (h, m, s, n) = parts(t.strip_prefix('-').unwrap_or(t))?;
        let n = (n + rounding) / unit * unit;
        let seconds = h * 3600 + m * 60 + s + (n / 1000000000) as i64;
        require(seconds <= 3020399, BAD)?;
        return Ok(format!(
            "{}{:02}:{:02}:{:02}{}",
            if t.starts_with('-') && (seconds != 0 || n != 0) { "-" } else { "" },
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60,
            suffix(n % 1000000000)
        ));
    }
    let mut d = datetime(t)?
        .checked_add_signed(TimeDelta::nanoseconds(rounding as i64))
        .ok_or(BAD)?;
    require(d.year() <= 9999, BAD)?;
    if matches!(kind, DataType::Timestamp(..)) {
        d -= zone_delta();
        require((1..=2147483647).contains(&d.and_utc().timestamp()), BAD)?;
    }
    Ok(format!(
        "{}{}",
        d.format("%Y-%m-%d %H:%M:%S"),
        suffix(d.nanosecond())
    ))
}
pub(super) fn arity(name: &str) -> Option<usize> {
    match name {
        "YEAR" | "MONTH" | "DAY" | "DAYOFMONTH" | "DAYOFYEAR" | "DAYOFWEEK" | "WEEKDAY"
        | "QUARTER" | "DATE" | "HOUR" | "MINUTE" | "SECOND" | "MICROSECOND" | "LAST_DAY" => Some(1),
        "TIME_TO_SEC" | "SEC_TO_TIME" | "DAYNAME" | "MONTHNAME" => Some(1),
        "TIMESTAMPDIFF" | "TIMESTAMPADD" | "CONVERT_TZ" => Some(3),
        "DATEDIFF" | "ADDDATE" | "SUBDATE" | "DATE_FORMAT" => Some(2),
        _ => None,
    }
}
pub(super) fn eval(name: &str, a: &[Cell]) -> Result<Cell> {
    if a.contains(&Null) {
        return Ok(Null);
    }
    if name == "SEC_TO_TIME" {
        use rust_decimal::Decimal;
        let (mut value, scale) = match a[0] {
            Num(n) => (Decimal::from(n), 0),
            Fixed(n) => (n, n.scale().min(6)),
            _ => return Err(BAD.into()),
        };
        let max = Decimal::from(3020399);
        value = value.clamp(-max, max);
        let strategy = if TRUNCATE.get() {
            rust_decimal::RoundingStrategy::ToZero
        } else {
            rust_decimal::RoundingStrategy::MidpointAwayFromZero
        };
        value = value.round_dp_with_strategy(scale, strategy);
        value.rescale(scale);
        let digits = value.mantissa().unsigned_abs();
        let base = 10u128.pow(scale);
        let s = digits / base;
        let mut out = format!("{}{:02}:{:02}:{:02}",
            if value < Decimal::ZERO { "-" } else { "" },
            s / 3600, s / 60 % 60, s % 60);
        if scale > 0 {
            out += &format!(".{:0width$}", digits % base, width = scale as usize);
        }
        return Ok(Text(out));
    }
    if name == "TIMESTAMPDIFF" || name == "TIMESTAMPADD" {
        let Text(unit) = &a[0] else {
            return Err(BAD.into());
        };
        if name == "TIMESTAMPADD" {
            return interval(a[2].clone(), a[1].clone(), unit, false);
        }
        let (Ok(start), Ok(end)) = (
            datetime(&functions::string(&a[1])),
            datetime(&functions::string(&a[2])),
        ) else {
            return Ok(Null);
        };
        return difference(unit, start, end).map(Num);
    }
    let text;
    let t = match &a[0] {
        Num(n) => {
            text = n.to_string();
            &text
        }
        Text(t) => t,
        _ => return Err(BAD.into()),
    };
    if name == "TIME_TO_SEC" {
        let Ok((h, m, s, ns)) = parts(t.strip_prefix('-').unwrap_or(t)) else {
            return Ok(Null);
        };
        let sign = if t.starts_with('-') { -1 } else { 1 };
        let seconds = h * 3600 + m * 60 + s;
        let scale = t.split_once('.').map_or(0, |(_, f)| f.len().min(6) as u32);
        if scale == 0 {
            return Ok(Num(seconds * sign));
        }
        let micros = (ns as i64 + if TRUNCATE.get() { 0 } else { 500 }) / 1000;
        let mut value = rust_decimal::Decimal::new(sign * (seconds * 1_000_000 + micros), 6);
        value.rescale(scale);
        return Ok(Fixed(value));
    }
    if matches!(name, "HOUR" | "MINUTE" | "SECOND" | "MICROSECOND") {
        let (h, m, s, n) = parts(
            t.split_once(' ')
                .map_or(t.as_str(), |(_, t)| t)
                .trim_start_matches('-'),
        )?;
        return Ok(Num(match name {
            "HOUR" => h,
            "MINUTE" => m,
            "SECOND" => s,
            _ => (n / 1000) as i64,
        }));
    }
    let Ok(dt) = datetime(t) else { return Ok(Null) };
    if name == "CONVERT_TZ" {
        let (Text(a), Text(b)) = (&a[1], &a[2]) else {
            return Ok(Null);
        };
        let (Some(from), Some(to)) = (offset(a), offset(b)) else {
            return Ok(Null);
        };
        return Ok(Text((dt + TimeDelta::minutes(to - from)).to_string()));
    }
    let d = dt.date();
    Ok(match name {
        "DAYNAME" => Text(d.format("%A").to_string()),
        "MONTHNAME" => Text(d.format("%B").to_string()),
        "YEAR" => Num(d.year() as i64),
        "MONTH" => Num(d.month() as i64),
        "QUARTER" => Num((d.month0() / 3 + 1) as i64),
        "DAY" | "DAYOFMONTH" => Num(d.day() as i64),
        "DAYOFYEAR" => Num(d.ordinal() as i64),
        "DAYOFWEEK" => Num(d.weekday().number_from_sunday() as i64),
        "WEEKDAY" => Num(d.weekday().num_days_from_monday() as i64),
        "DATE" => Text(d.to_string()),
        "LAST_DAY" => Text(
            d.with_day(1)
                .and_then(|d| d.checked_add_months(chrono::Months::new(1)))
                .and_then(|d| d.pred_opt())
                .ok_or(BAD)?
                .to_string(),
        ),
        "DATEDIFF" => {
            let Text(other) = &a[1] else {
                return Err(BAD.into());
            };
            Num((d - datetime(other)?.date()).num_days())
        }
        "DATE_FORMAT" => {
            let Text(fmt) = &a[1] else {
                return Err(BAD.into());
            };
            let mut out = String::new();
            let mut chars = fmt.chars();
            while let Some(c) = chars.next() {
                if c != '%' {
                    out.push(c);
                    continue;
                }
                let f = match chars.next() {
                    Some('a') => "%a",
                    Some('b') => "%b",
                    Some('c') => "%-m",
                    Some('e') => "%-d",
                    Some('h' | 'I') => "%I",
                    Some('j') => "%j",
                    Some('k') => "%-H",
                    Some('l') => "%-I",
                    Some('p') => "%p",
                    Some('r') => "%I:%M:%S %p",
                    Some('T') => "%H:%M:%S",
                    Some('w') => "%w",
                    Some('v') => "%V",
                    Some('x') => "%G",
                    Some('D') => {
                        let day = d.day();
                        let suffix = match day {
                            1 | 21 | 31 => "st",
                            2 | 22 => "nd",
                            3 | 23 => "rd",
                            _ => "th",
                        };
                        out.push_str(&format!("{day}{suffix}"));
                        continue;
                    }
                    Some('i') => "%M",
                    Some('M') => "%B",
                    Some('s' | 'S') => "%S",
                    Some('Y') => "%Y",
                    Some('m') => "%m",
                    Some('d') => "%d",
                    Some('H') => "%H",
                    Some('f') => "%6f",
                    Some('W') => "%A",
                    Some('y') => "%y",
                    Some('%') => "%%",
                    _ => return Err("unsupported date format".into()),
                };
                out.push_str(&dt.format(f).to_string())
            }
            Text(out)
        }
        _ => {
            let Num(days) = a[1] else {
                return Err(BAD.into());
            };
            let delta = TimeDelta::try_days(days).ok_or(BAD)?;
            let dt = if name == "ADDDATE" {
                dt.checked_add_signed(delta)
            } else {
                dt.checked_sub_signed(delta)
            }
            .ok_or(BAD)?;
            Text(if t.len() > 10 {
                dt.to_string()
            } else {
                dt.date().to_string()
            })
        }
    })
}

pub(super) fn range_key(value: &Cell) -> Result<NaiveDateTime> {
    let Text(t) = value.raw() else { return Err(BAD.into()) };
    if t.contains(':') && !t.contains([' ', 'T']) {
        // TIME is a signed duration and may exceed 24 hours.
        let (h, m, s, ns) = parts(t.strip_prefix('-').unwrap_or(&t))?;
        let delta = TimeDelta::seconds(h * 3600 + m * 60 + s) + TimeDelta::nanoseconds(ns as i64);
        let origin = chrono::DateTime::UNIX_EPOCH.naive_utc();
        return Ok(if t.starts_with('-') { origin - delta } else { origin + delta });
    }
    datetime(&t)
}

pub(super) fn shift_datetime(dt: NaiveDateTime, n: i64, unit: &str) -> Result<Option<NaiveDateTime>> {
    let new = match unit {
        "MICROSECOND" => dt.checked_add_signed(TimeDelta::microseconds(n)),
        "YEAR" | "QUARTER" | "MONTH" => {
            let months = n
                .unsigned_abs()
                .checked_mul(match unit {
                    "YEAR" => 12,
                    "QUARTER" => 3,
                    _ => 1,
                })
                .ok_or(BAD)?;
            let m = chrono::Months::new(months.try_into().map_err(|_| BAD)?);
            if n < 0 {
                dt.checked_sub_months(m)
            } else {
                dt.checked_add_months(m)
            }
        }
        _ => {
            let multiplier = match unit {
                "DAY" => 86400,
                "HOUR" => 3600,
                "MINUTE" => 60,
                "SECOND" => 1,
                "WEEK" => 604800,
                _ => return Err("unsupported interval".into()),
            };
            dt.checked_add_signed(
                TimeDelta::try_seconds(n.checked_mul(multiplier).ok_or(BAD)?).ok_or(BAD)?,
            )
        }
    };
    Ok(new)
}

pub(super) fn interval(value: Cell, amount: Cell, unit: &str, subtract: bool) -> Result<Cell> {
    if value == Null || amount == Null {
        return Ok(Null);
    }
    let Text(t) = value.raw() else { return Err(BAD.into()) };
    let (mut n, unit) = quantity(&functions::string(&amount), unit)?;
    if subtract {
        n = n.checked_neg().ok_or(BAD)?;
    }
    let dt = datetime(&t)?;
    let new = shift_datetime(dt, n, unit)?;
    Ok(match new {
        Some(d) if (1000..=9999).contains(&d.year()) => Text(if unit == "MICROSECOND" {
            d.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
        } else if matches!(t.len(), 8 | 10) && !matches!(unit, "HOUR" | "MINUTE" | "SECOND") {
            d.date().to_string()
        } else {
            d.to_string()
        }),
        _ => Null,
    })
}

// Read the host clock lazily once per top-level statement. Nested triggers and
// multiple rows in a batch INSERT must see the same timestamp.
thread_local! {static START:std::cell::Cell<Option<NaiveDateTime>>=const{std::cell::Cell::new(None)};}
thread_local! {static TRUNCATE:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};}
pub(crate) fn begin_statement(zone: Option<&str>, mode: Option<&str>) {
    TRUNCATE.set(mode.is_some_and(|s| s.contains("TIME_TRUNCATE_FRACTIONAL")));
    OFFSET.with(|v| v.set(zone.and_then(offset).unwrap_or(0)));
    START.with(|t| t.set(None))
}
fn clock() -> NaiveDateTime {
    START.with(|t| {
        if let Some(d) = t.get() {
            return d;
        }
        #[cfg(target_arch = "wasm32")]
        let ms = {
            #[wasm_bindgen]
            extern "C" {
                #[wasm_bindgen(js_namespace=Date,js_name=now)]
                fn millis() -> f64;
            }
            millis() as i64
        };
        #[cfg(not(target_arch = "wasm32"))]
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        let d = chrono::DateTime::from_timestamp_millis(ms)
            .unwrap_or_default()
            .naive_utc();
        t.set(Some(d));
        d
    })
}
pub(super) fn current(e: &Expr) -> Option<Result<Term>> {
    let (name, args) = match e {
        Expr::Function(f) => (f.name.to_string().to_ascii_uppercase(), Some(&f.args)),
        Expr::Identifier(i)
            if i.quote_style.is_none()
                && matches!(
                    i.value.to_ascii_uppercase().as_str(),
                    "CURRENT_TIMESTAMP" | "CURRENT_DATE" | "CURRENT_TIME"
                ) =>
        {
            (i.value.to_ascii_uppercase(), None)
        }
        _ => return None,
    };
    if !matches!(
        name.as_str(),
        "NOW"
            | "CURDATE"
            | "CURTIME"
            | "CURRENT_DATE"
            | "CURRENT_TIME"
            | "CURRENT_TIMESTAMP"
            | "UTC_TIMESTAMP"
            | "UTC_DATE"
            | "UTC_TIME"
    ) {
        return None;
    }
    let p = match args {
        None | Some(FunctionArguments::None) => Some(0),
        Some(FunctionArguments::List(l)) => match l.args.as_slice() {
            [] => Some(0),
            [FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Value(Literal::Number(n, _))))] => {
                n.parse::<u32>().ok()
            }
            _ => None,
        },
        _ => None,
    };
    Some(
        p.filter(|&p| p <= 6)
            .map(|p| Term::Clock(name, p))
            .ok_or("1426 42000 Invalid timestamp precision".into()),
    )
}
pub(super) fn current_value(name: &str, p: u32) -> Cell {
    let d = if name.starts_with("UTC_") {
        clock()
    } else {
        clock() + zone_delta()
    };
    if matches!(name, "CURRENT_DATE" | "UTC_DATE" | "CURDATE") {
        return Text(d.date().to_string());
    }
    let mut out = d
        .format(if matches!(name, "CURRENT_TIME" | "UTC_TIME" | "CURTIME") {
            "%H:%M:%S"
        } else {
            "%Y-%m-%d %H:%M:%S"
        })
        .to_string();
    if p > 0 {
        out.push_str(&format!(
            ".{:0width$}",
            d.nanosecond() / 10u32.pow(9 - p),
            width = p as usize
        ));
    }
    Text(out)
}

thread_local! {static OFFSET:std::cell::Cell<i64>=const{std::cell::Cell::new(0)};}
pub(crate) fn offset(label: &str) -> Option<i64> {
    if label == "SYSTEM" {
        return Some(0);
    }
    if !matches!(label.as_bytes().first(), Some(b'+' | b'-')) {
        return None;
    }
    let (h, m) = label[1..].split_once(':')?;
    if h.len() > 2 || m.len() != 2 || !h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (h, m) = (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?);
    let minutes = (60 * h + m) * if label.starts_with('-') { -1 } else { 1 };
    (m < 60 && (-839..=840).contains(&minutes)).then_some(minutes)
}
fn zone_delta() -> TimeDelta {
    TimeDelta::minutes(OFFSET.with(|v| v.get()))
}
pub(crate) fn display_timestamp(utc: &str) -> String {
    if let Ok(dt) = datetime(utc) {
        format!(
            "{}{}",
            (dt + zone_delta()).format("%Y-%m-%d %H:%M:%S"),
            utc.get(19..).unwrap_or("")
        )
    } else {
        utc.into()
    }
}

fn difference(unit: &str, start: NaiveDateTime, end: NaiveDateTime) -> Result<i64> {
    // Calendar units count complete anniversaries. Sub-month units use elapsed time.
    if matches!(unit, "YEAR" | "QUARTER" | "MONTH") {
        let (lo, hi, sign) = if start <= end {
            (start, end, 1)
        } else {
            (end, start, -1)
        };
        let months = i64::from(hi.year() - lo.year()) * 12 + i64::from(hi.month())
            - i64::from(lo.month())
            - i64::from((hi.day(), hi.time()) < (lo.day(), lo.time()));
        return Ok(sign * months
            / match unit {
                "YEAR" => 12,
                "QUARTER" => 3,
                _ => 1,
            });
    }
    let duration = end - start;
    Ok(match unit {
        "MICROSECOND" => duration.num_microseconds().ok_or(BAD)?,
        "SECOND" => duration.num_seconds(),
        "MINUTE" => duration.num_minutes(),
        "HOUR" => duration.num_hours(),
        "DAY" => duration.num_days(),
        "WEEK" => duration.num_weeks(),
        _ => return Err("1064 42000 Unknown interval unit".into()),
    })
}
