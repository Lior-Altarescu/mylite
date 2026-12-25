use super::*;

// Year zero contributes 365 days in MySQL, even though chrono treats
// it as a leap year in the proleptic Gregorian calendar.
fn day_number(date: NaiveDate) -> i64 {
    i64::from(date.num_days_from_ce()) + 365 + i64::from(date.year() == 0 && date.month() < 3)
}

pub(super) fn integer(value: &Cell) -> i64 {
    match value {
        Num(n) => *n,
        Unsigned(n) => *n as i64,
        Fixed(n) | Real(n) => i64::try_from(
            n.round_dp_with_strategy(0, rust_decimal::RoundingStrategy::MidpointAwayFromZero),
        )
        .unwrap_or(0),
        _ => {
            let raw = functions::string(value);
            let s = raw.trim();
            let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
            let suffix = digits.trim_start_matches(|c: char| c.is_ascii_digit());
            let n = s[..s.len() - suffix.len()].parse::<i64>();
            if !suffix.is_empty() || n.is_err() {
                diagnostics::expression_warning(
                    1292,
                    format!("Truncated incorrect INTEGER value: '{raw}'"),
                );
            }
            n.unwrap_or(0)
        }
    }
}

fn parse(text: &str, numeric: bool) -> Option<NaiveDateTime> {
    let s = text.trim();
    let digits = s.bytes().all(|c| c.is_ascii_digit());
    let compact;
    let s = if numeric && digits && (3..6).contains(&s.len()) {
        compact = format!("{s:0>6}");
        &compact
    } else {
        s
    };
    let expanded;
    let s = if (digits && matches!(s.len(), 6 | 12)) || s.as_bytes().get(2) == Some(&b'-') {
        let year = s.get(..2)?.parse::<u8>().ok()?;
        expanded = format!("{}{s}", if year < 70 { 20 } else { 19 });
        &expanded
    } else {
        s
    };
    if s.starts_with('0') && s.len() >= 8 {
        // Validate early years using an equivalent calendar cycle. Do
        // not relax date storage validation for unrelated column types.
        let year = s.get(..4)?.parse::<i32>().ok()?;
        let dt = datetime(&format!("{}{}", year + 2000, &s[4..])).ok()?;
        if year == 0 && dt.month() == 2 && dt.day() == 29 {
            return None;
        }
        return dt.with_year(year);
    }
    datetime(s).ok()
}

pub(super) fn read(value: &Cell, seconds: bool) -> Option<NaiveDateTime> {
    if value == &Null {
        return None;
    }
    let text = functions::string(value);
    let string = matches!(value, Text(_));
    let date = parse(&text, !string);
    if date.is_none() {
        let message = if !seconds && string && !matches!(CALENDAR.get().1, Version::V84) {
            "Truncated incorrect date value"
        } else {
            "Incorrect datetime value"
        };
        diagnostics::expression_warning(1292, format!("{message}: '{text}'"));
    }
    date
}

pub(super) fn to_number(value: &Cell, seconds: bool) -> Cell {
    let Some(dt) = read(value, seconds) else {
        return Null;
    };
    let n = day_number(dt.date());
    Num(if seconds {
        n * 86400 + i64::from(dt.num_seconds_from_midnight())
    } else {
        n
    })
}

pub(super) fn from_number(value: &Cell) -> Cell {
    let n = integer(value);
    let legacy = matches!(CALENDAR.get().1, Version::V84);
    if legacy && !(366..3652500).contains(&n) {
        return Text("0000-00-00".into());
    }
    if !(1..=3652424).contains(&n) {
        if legacy {
            diagnostics::expression_warning(
                1441,
                "Datetime function: from_days field overflow".into(),
            );
        } else {
            let arg = match value {
                Text(s) => format!("'{}'", s.replace('\'', "''")),
                Num(i) if *i < 0 => format!("-({})", i.unsigned_abs()),
                _ => functions::string(value),
            };
            diagnostics::expression_warning(
                6527,
                format!("DATE value is out of range in 'from_days({arg})'"),
            );
        }
        return Null;
    }
    let ordinal = (n - 365 - i64::from(n < 60)) as i32;
    NaiveDate::from_num_days_from_ce_opt(ordinal).map_or(Null, |d| Text(d.to_string()))
}
