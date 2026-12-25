use super::*;

// Short forms use the least significant fields, e.g. '2:30' DAY_SECOND
// means two minutes and thirty seconds.
pub(super) fn interval(text: &str, unit: &str) -> Result<(i64, String)> {
    let scales: &[i64] = match unit {
        "YEAR_MONTH" => &[12, 1],
        "DAY_SECOND" => &[86400, 3600, 60, 1],
        "DAY_MINUTE" => &[86400, 3600, 60],
        "DAY_HOUR" => &[86400, 3600],
        "HOUR_SECOND" => &[3600, 60, 1],
        "HOUR_MINUTE" => &[3600, 60],
        "MINUTE_SECOND" => &[60, 1],
        _ => return Err(BAD.into()),
    };
    let invalid = || format!("1525 HY000 Incorrect INTERVAL value: '{text}'");
    let text = text.trim();
    let negative = text.starts_with('-');
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    let mut total = 0i64;
    let mut weights = scales.iter().rev();
    for part in unsigned
        .rsplit(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
    {
        let n = part.parse::<i64>().map_err(|_| invalid())?;
        let factor = *weights.next().ok_or_else(invalid)?;
        total = total
            .checked_add(n.checked_mul(factor).ok_or_else(invalid)?)
            .ok_or_else(invalid)?;
    }
    let normalized = if unit == "YEAR_MONTH" {
        "MONTH"
    } else {
        "SECOND"
    };
    Ok((if negative { -total } else { total }, normalized.into()))
}

// EVERY stores the count in the smallest field of the compound unit.
// Date arithmetic and clock ticks use seconds for non-calendar intervals.
pub(super) fn scale(unit: &str) -> i64 {
    match unit {
        "DAY_HOUR" => 3600,
        "DAY_MINUTE" | "HOUR_MINUTE" => 60,
        _ => 1,
    }
}

pub(super) fn display(n: u32, unit: &str) -> String {
    let n = i64::from(n) * scale(unit);
    let (days, hours, minutes, seconds) = (n / 86400, n / 3600 % 24, n / 60 % 60, n % 60);
    match unit {
        "YEAR_MONTH" => format!("'{}-{}'", n / 12, n % 12),
        "DAY_SECOND" => format!("'{days} {hours}:{minutes}:{seconds}'"),
        "DAY_MINUTE" => format!("'{days} {hours}:{minutes}'"),
        "DAY_HOUR" => format!("'{days} {hours}'"),
        "HOUR_SECOND" => format!("'{}:{minutes}:{seconds}'", n / 3600),
        "HOUR_MINUTE" => format!("'{}:{minutes}'", n / 3600),
        "MINUTE_SECOND" => format!("'{}:{seconds}'", n / 60),
        _ => n.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compound_offsets_are_right_aligned() {
        for (s, unit, n) in [
            ("1 02:03:04", "DAY_SECOND", 93784),
            ("1 02:03", "DAY_MINUTE", 93780),
            ("1 02", "DAY_HOUR", 93600),
            ("-2:03", "HOUR_MINUTE", -7380),
            ("7", "MINUTE_SECOND", 7),
            ("2:30", "DAY_SECOND", 150),
        ] {
            assert_eq!(interval(s, unit).unwrap(), (n, "SECOND".into()));
        }
        assert_eq!(interval("1-2", "YEAR_MONTH").unwrap(), (14, "MONTH".into()));
        assert!(interval("9223372036854775807:1", "HOUR_SECOND").is_err());
        assert!(interval("1:2:3", "MINUTE_SECOND").is_err());
    }
}
