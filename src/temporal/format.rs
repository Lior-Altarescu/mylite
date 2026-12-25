use super::*;
use duration::{LIMIT, SECOND};
use std::fmt::Write;

// MySQL reports a maximum length based on the format string, independent
// of the current row. The connection character set supplies the byte width.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn width(pattern: &str) -> u32 {
    let mut chars = pattern.chars();
    let mut width = 0u32;
    while let Some(c) = chars.next() {
        let size = if c != '%' {
            1
        } else {
            match chars.next() {
                Some('M' | 'W') => 64,
                Some('a' | 'b') => 32,
                Some('r') => 11,
                Some('T') => 8,
                Some('H' | 'k') => 7,
                Some('f') => 6,
                Some('Y' | 'X' | 'x' | 'D') => 4,
                Some('j') => 3,
                Some(
                    'c' | 'd' | 'e' | 'h' | 'I' | 'i' | 'l' | 'm' | 'p' | 'S' | 's' | 'U' | 'u'
                    | 'V' | 'v' | 'y',
                ) => 2,
                _ => 1,
            }
        };
        width = width.saturating_add(size);
    }
    width
}

struct Calendar {
    year: i32,
    month: u32,
    day: u32,
    date: NaiveDate,
}

fn read_date(input: &Cell) -> Option<(Calendar, i128)> {
    // MySQL allows incomplete dates for numeric formatting. Keep the
    // original month/day and derive weekday names from the shifted date.
    if let Text(s) = input {
        if s.len() == 10 && (s.ends_with("-00") || s.get(4..8) == Some("-00-")) {
            if let (Some(y), Some(m), Some(d)) = (s.get(..4), s.get(5..7), s.get(8..)) {
                if s.as_bytes()[4] == b'-'
                    && s.as_bytes()[7] == b'-'
                    && [y, m, d]
                        .iter()
                        .all(|part| part.bytes().all(|b| b.is_ascii_digit()))
                {
                    let (year, month, day) = (
                        y.parse().ok()?,
                        m.parse::<u32>().ok()?,
                        d.parse::<u32>().ok()?,
                    );
                    if (year, month, day) != (0, 0, 0) && month <= 12 && day <= 31 {
                        let start = NaiveDate::from_ymd_opt(year, month.max(1), 1)?;
                        let offset = i64::from(day) - 1 - if month == 0 { 31 } else { 0 };
                        return Some((
                            Calendar {
                                year,
                                month,
                                day,
                                date: start + TimeDelta::days(offset),
                            },
                            0,
                        ));
                    }
                }
            }
        }
    }
    let mut dt = days::read(input, true)?;
    if !TRUNCATE.get() && dt.nanosecond() % 1000 >= 500 {
        dt = dt.checked_add_signed(TimeDelta::microseconds(1))?;
    }
    Some((
        Calendar {
            year: dt.year(),
            month: dt.month(),
            day: dt.day(),
            date: dt.date(),
        },
        i128::from(dt.num_seconds_from_midnight()) * SECOND + i128::from(dt.nanosecond() / 1000),
    ))
}

fn read_clock(input: &Cell) -> Option<i128> {
    let raw = functions::string(input);
    let value = duration::parse_clock(&raw);
    // Newer servers retry an out-of-range string as a datetime. A
    // colon-separated year, month and day then represent midnight.
    if matches!(input, Text(_)) && !matches!(CALENDAR.get().1, Version::V84) {
        if value.is_none() {
            diagnostics::expression_warning(1292, format!("Incorrect datetime value: '{raw}'"));
            return None;
        }
        if value.is_some_and(|us| us > LIMIT) {
            let mut parts = raw.split(':');
            if let (Some(y), Some(m), Some(d), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            {
                if let (Ok(year), Ok(month), Ok(day)) =
                    (y.parse::<i32>(), m.parse::<u32>(), d.parse::<u32>())
                {
                    if (3..=4).contains(&y.len())
                        && year > 0
                        && month <= 12
                        && day <= 31
                        && (month == 0
                            || day == 0
                            || NaiveDate::from_ymd_opt(year, month, day).is_some())
                    {
                        diagnostics::expression_warning(4095, format!("Delimiter ':' in position {} in datetime value '{raw}' at row 1 is deprecated. Prefer the standard '-'.", y.len()));
                        return Some(0);
                    }
                }
            }
        }
    }
    if value.is_none_or(|us| us.abs() > LIMIT) {
        duration::warn(&raw)
    }
    value.map(|us| us.clamp(-LIMIT, LIMIT))
}

pub(super) fn eval(input: &Cell, pattern: &Cell, time_only: bool) -> Option<String> {
    let (calendar, us) = if time_only {
        (None, read_clock(input)?)
    } else {
        let (d, t) = read_date(input)?;
        (Some(d), t)
    };
    let fmt = functions::string(pattern);
    if fmt.is_empty() {
        return None;
    }
    let mut out = String::new();
    if us < 0 {
        out.push('-')
    }
    let secs = us.abs() / SECOND;
    let (hour, minute, second) = (secs / 3600, secs / 60 % 60, secs % 60);
    let h12 = hour % 12;
    let h12 = if h12 == 0 { 12 } else { h12 };
    let am = if hour % 24 < 12 { "AM" } else { "PM" };
    let (year, month, day) = calendar
        .as_ref()
        .map_or((0, 0, 0), |c| (c.year, c.month, c.day));
    let mut chars = fmt.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let code = chars.next().unwrap_or('%');
        match code {
            'H' => write!(out, "{hour:02}"),
            'k' => write!(out, "{hour}"),
            'h' | 'I' => write!(out, "{h12:02}"),
            'l' => write!(out, "{h12}"),
            'p' => write!(out, "{am}"),
            'r' => write!(out, "{h12:02}:{minute:02}:{second:02} {am}"),
            'T' => write!(out, "{hour:02}:{minute:02}:{second:02}"),
            'i' => write!(out, "{minute:02}"),
            's' | 'S' => write!(out, "{second:02}"),
            'f' => write!(out, "{:06}", us.abs() % SECOND),
            'Y' => write!(out, "{year:04}"),
            'y' => write!(out, "{:02}", year % 100),
            'm' => write!(out, "{month:02}"),
            'c' => write!(out, "{month}"),
            'd' => write!(out, "{day:02}"),
            'e' => write!(out, "{day}"),
            'D' => {
                calendar.as_ref()?;
                let suffix = match day {
                    1 | 21 | 31 => "st",
                    2 | 22 => "nd",
                    3 | 23 => "rd",
                    _ => "th",
                };
                write!(out, "{day}{suffix}")
            }
            'j' => {
                let d = calendar.as_ref()?.date;
                let start = NaiveDate::from_ymd_opt(year, 1, 1)?;
                write!(out, "{:03}", (d - start).num_days() + 1)
            }
            'a' | 'b' | 'M' | 'W' | 'w' => {
                let d = calendar.as_ref()?.date;
                let spec = match code {
                    'a' => "%a",
                    'W' => "%A",
                    'w' => "%w",
                    _ if month == 0 => return None,
                    'b' => "%b",
                    _ => "%B",
                };
                let first = if day == 0 && matches!(code, 'b' | 'M') {
                    d.succ_opt()?
                } else {
                    d
                };
                write!(out, "{}", first.format(spec))
            }
            'U' | 'u' | 'V' | 'v' | 'X' | 'x' => {
                let mode = match code {
                    'U' => 0,
                    'u' => 1,
                    'V' | 'X' => 2,
                    _ => 3,
                };
                let year_only = matches!(code, 'X' | 'x');
                let n = week::number(calendar.as_ref()?.date, mode, year_only);
                if year_only {
                    write!(out, "{:04}", n / 100)
                } else {
                    write!(out, "{n:02}")
                }
            }
            _ => {
                out.push(code);
                continue;
            }
        }
        .ok()?;
    }
    Some(out)
}
