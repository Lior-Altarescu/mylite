pub(crate) mod arithmetic;
mod days;
mod duration;
mod epoch;
pub(crate) mod format;
mod period;
mod week;
mod zones;
use super::*;
use chrono::{Datelike, NaiveDate, NaiveDateTime, TimeDelta, Timelike};
pub(crate) use zones::Zone;
use Cell::*;
const BAD: &str = "1292 22007 Incorrect datetime value";
pub(super) fn date(t: &str) -> Result<NaiveDate> {
    let format = if t.len() == 8 && t.bytes().all(|c| c.is_ascii_digit()) {
        "%Y%m%d"
    } else {
        "%Y-%m-%d"
    };
    let d = NaiveDate::parse_from_str(t, format).map_err(|_| BAD)?;
    require((1000..=9999).contains(&d.year()), BAD)?;
    Ok(d)
}
pub(super) fn fraction_width(t: &str) -> u32 {
    t.split_once('.').map_or(0, |(_, s)| {
        s.bytes().take_while(u8::is_ascii_digit).take(6).count() as u32
    })
}
pub(super) fn parts(t: &str) -> Result<(i64, i64, i64, u32)> {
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
pub(super) fn datetime(t: &str) -> Result<NaiveDateTime> {
    let (local, displacement) = parse_datetime(t)?;
    let local = match displacement {
        Some(delta) => ZONE.get().local(local - delta),
        None => local,
    };
    require((1000..=9999).contains(&local.year()), BAD)?;
    Ok(local)
}
fn parse_datetime(t: &str) -> Result<(NaiveDateTime, Option<TimeDelta>)> {
    if t.len() == 14 && t.bytes().all(|c| c.is_ascii_digit()) {
        let d = NaiveDateTime::parse_from_str(t, "%Y%m%d%H%M%S").map_err(|_| BAD)?;
        require(d.year() >= 1000, BAD)?;
        return Ok((d, None));
    }
    let (d, t) = t.split_once([' ', 'T']).unwrap_or((t, "00:00:00"));
    // A literal displacement is exactly ±HH:MM. Interpret it in the
    // current session before applying the target column's storage rules.
    let (time, delta) = if let Some(i) = t.find(['+', '-']) {
        let (time, zone) = t.split_at(i);
        require(
            zone.len() == 6 && zone.as_bytes()[3] == b':' && zone != "-00:00",
            BAD,
        )?;
        (time, Some(TimeDelta::minutes(offset(zone).ok_or(BAD)?)))
    } else {
        (t, None)
    };
    let (h, m, s, n) = parts(time)?;
    let local = date(d)?
        .and_hms_nano_opt(h as u32, m as u32, s as u32, n)
        .ok_or(BAD)?;
    Ok((local, delta))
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
        // TIME ends at exactly ±838:59:59, even with fractional precision.
        require(
            seconds < 3020399 || (seconds == 3020399 && n % 1_000_000_000 == 0),
            BAD,
        )?;
        return Ok(format!(
            "{}{:02}:{:02}:{:02}{}",
            if t.starts_with('-') && (seconds != 0 || n != 0) {
                "-"
            } else {
                ""
            },
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60,
            suffix(n % 1000000000)
        ));
    }
    let timestamp = matches!(kind, DataType::Timestamp(..));
    let (local, displacement) = parse_datetime(t)?;
    let mut d = match (timestamp, displacement) {
        (true, Some(delta)) => local - delta,
        (true, None) => ZONE.get().utc(local, true)?,
        (false, Some(delta)) => ZONE.get().local(local - delta),
        (false, None) => local,
    };
    d += TimeDelta::nanoseconds(rounding as i64);
    require((1000..=9999).contains(&d.year()), BAD)?;
    if timestamp {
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
        "TO_DAYS" | "TO_SECONDS" | "FROM_DAYS" | "WEEK" | "YEARWEEK" | "WEEKOFYEAR" | "YEAR"
        | "MONTH" | "DAY" | "DAYOFMONTH" | "DAYOFYEAR" | "DAYOFWEEK" | "WEEKDAY" | "QUARTER"
        | "DATE" | "HOUR" | "MINUTE" | "SECOND" | "MICROSECOND" | "LAST_DAY" => Some(1),
        "FROM_UNIXTIME" | "UNIX_TIMESTAMP" | "TIME_TO_SEC" | "SEC_TO_TIME" | "DAYNAME"
        | "MONTHNAME" => Some(1),
        "MAKETIME" | "TIMESTAMPDIFF" | "TIMESTAMPADD" | "CONVERT_TZ" => Some(3),
        "PERIOD_ADD" | "PERIOD_DIFF" | "MAKEDATE" | "DATEDIFF" | "ADDDATE" | "SUBDATE"
        | "DATE_FORMAT" | "TIME_FORMAT" => Some(2),
        _ => None,
    }
}
pub(super) fn eval(name: &str, a: &[Cell]) -> Result<Cell> {
    if matches!(name, "WEEK" | "YEARWEEK" | "WEEKOFYEAR") {
        let Some(dt) = days::read(&a[0], false) else {
            return Ok(Null);
        };
        let (default_mode, version) = CALENDAR.get();
        let legacy = matches!(version, Version::V84);
        let mode = match a.get(1) {
            None if name == "WEEKOFYEAR" => 3,
            None if name == "WEEK" => i64::from(default_mode),
            Some(Null) if !legacy => return Ok(Num(0)),
            None | Some(Null) => 0,
            Some(v) => days::integer(v),
        };
        // On newer servers a negative signed mode uses the calendar
        // year and a zero-based Sunday week even for YEARWEEK.
        if !legacy && (mode as i32) < 0 {
            let year = if name == "YEARWEEK" {
                i64::from(dt.year()) * 100
            } else {
                0
            };
            return Ok(Num(year + week::number(dt.date(), 0, false)));
        }
        return Ok(Num(week::number(dt.date(), mode, name == "YEARWEEK")));
    }
    if a.contains(&Null) {
        return Ok(Null);
    }
    if matches!(name, "PERIOD_ADD" | "PERIOD_DIFF" | "MAKEDATE") {
        return period::eval(name, a);
    }
    if matches!(name, "TIME_FORMAT" | "DATE_FORMAT") {
        return Ok(format::eval(&a[0], &a[1], name == "TIME_FORMAT").map_or(Null, Text));
    }
    if name == "FROM_DAYS" {
        return Ok(days::from_number(&a[0]));
    }
    if matches!(name, "TO_DAYS" | "TO_SECONDS") {
        return Ok(days::to_number(&a[0], name == "TO_SECONDS"));
    }
    if name == "FROM_UNIXTIME" {
        return epoch::from_unix(a);
    }
    match name {
        "MAKETIME" => return Ok(duration::make(a)),
        "SEC_TO_TIME" => return Ok(duration::from_seconds(&a[0])),
        "TIME_TO_SEC" => return Ok(duration::to_seconds(&a[0])),
        _ => {}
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
    if matches!(name, "CONVERT_TZ" | "UNIX_TIMESTAMP") {
        return epoch::convert(name, t, a);
    }
    let Ok(dt) = datetime(t) else { return Ok(Null) };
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

pub(super) fn valid_event_time(local: NaiveDateTime) -> bool {
    matches!(ZONE.get().utc(local, false).and_then(|utc| epoch::unix(utc, 0)), Ok(Num(n)) if n > 0)
}

pub(super) fn shift_datetime(
    dt: NaiveDateTime,
    n: i64,
    unit: &str,
) -> Result<Option<NaiveDateTime>> {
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
    let (Text(t), Num(mut n)) = (value.raw(), amount) else {
        return Err(BAD.into());
    };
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
pub(crate) fn truncate_fraction(mode: Option<&str>) -> bool {
    mode.is_some_and(|s| s.contains("TIME_TRUNCATE_FRACTIONAL"))
}

// Functions and triggers inherit the current clock and zone, but run
// conversions under their creation-time fractional seconds mode.
pub(crate) fn with_truncation<T>(truncate: bool, run: impl FnOnce() -> T) -> T {
    let previous = TRUNCATE.replace(truncate);
    let value = run();
    TRUNCATE.set(previous);
    value
}
thread_local! {
    static CALENDAR: std::cell::Cell<(u8, Version)> = const { std::cell::Cell::new((0, Version::V84)) };
}
pub(crate) fn begin_statement(
    zone: Option<&str>,
    mode: Option<&str>,
    week_format: u8,
    version: Version,
) {
    CALENDAR.set((week_format, version));
    TRUNCATE.set(truncate_fraction(mode));
    ZONE.set(zone.and_then(Zone::find).unwrap_or(Zone::UTC));
    START.with(|t| t.set(None))
}
pub(crate) fn wall_millis() -> i64 {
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
    ms
}
pub(crate) fn clock() -> NaiveDateTime {
    START.with(|t| {
        if let Some(d) = t.get() {
            return d;
        }
        let ms = wall_millis();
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
    if name == "UNIX_TIMESTAMP"
        && matches!(args, Some(FunctionArguments::List(l)) if l.args.is_empty())
    {
        return Some(Ok(Term::Clock(name, 0)));
    }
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
    if name == "UNIX_TIMESTAMP" {
        return Num(clock().and_utc().timestamp());
    }
    let d = if name.starts_with("UTC_") {
        clock()
    } else {
        ZONE.get().local(clock())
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

thread_local! {static ZONE:std::cell::Cell<Zone>=const{std::cell::Cell::new(Zone::UTC)};}
pub(crate) fn offset(label: &str) -> Option<i64> {
    if label.trim_end_matches(' ').eq_ignore_ascii_case("SYSTEM") {
        return Some(0);
    }
    if !matches!(label.as_bytes().first(), Some(b'+' | b'-')) {
        return None;
    }
    let (h, m) = label[1..].split_once(':')?;
    if m.is_empty() || !h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h = if h.is_empty() {
        0
    } else {
        h.parse::<u8>().ok()? as i64
    };
    let m = m.parse::<u8>().ok()? as i64;
    let minutes = (60 * h + m) * if label.starts_with('-') { -1 } else { 1 };
    (m < 60 && (-839..=840).contains(&minutes)).then_some(minutes)
}
pub(super) fn session_zone(value: &str) -> Result<String> {
    if let Some(Zone::Named(name, _)) = Zone::find(value) {
        return Ok(name.into());
    }
    let n = offset(value)
        .ok_or_else(|| format!("1298 HY000 Unknown or incorrect time zone: '{value}'"))?;
    if value.trim_end_matches(' ').eq_ignore_ascii_case("SYSTEM") {
        return Ok("SYSTEM".into());
    }
    Ok(format!(
        "{}{:02}:{:02}",
        if n < 0 { '-' } else { '+' },
        n.abs() / 60,
        n.abs() % 60
    ))
}
pub(crate) fn timestamp_epoch(utc: &str) -> Result<Cell> {
    epoch::unix(datetime(utc)?, fraction_width(utc))
}
pub(crate) fn display_timestamp(utc: &str) -> String {
    if let Ok(dt) = datetime(utc) {
        format!(
            "{}{}",
            ZONE.get().local(dt).format("%Y-%m-%d %H:%M:%S"),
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
