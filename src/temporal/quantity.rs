use super::*;

// Compound units list consecutive fields from the largest down. Missing
// leading fields are zero, so '2:03' DAY_SECOND means two minutes, three
// seconds. The last microsecond field is a decimal fraction of a second.
fn factors(unit: &str) -> Option<&'static [i64]> {
    const DAY: i64 = 86_400_000_000;
    const HOUR: i64 = 3_600_000_000;
    const MINUTE: i64 = 60_000_000;
    const SECOND: i64 = 1_000_000;
    Some(match unit {
        "YEAR_MONTH" => &[12,1],
        "DAY_HOUR" => &[24,1],
        "DAY_MINUTE" => &[1440,60,1],
        "DAY_SECOND" => &[86400,3600,60,1],
        "DAY_MICROSECOND" => &[DAY,HOUR,MINUTE,SECOND,1],
        "HOUR_MINUTE" => &[60,1],
        "HOUR_SECOND" => &[3600,60,1],
        "HOUR_MICROSECOND" => &[HOUR,MINUTE,SECOND,1],
        "MINUTE_SECOND" => &[60,1],
        "MINUTE_MICROSECOND" => &[MINUTE,SECOND,1],
        "SECOND_MICROSECOND" => &[SECOND,1],
        _ => return None,
    })
}

pub(crate) fn compound(unit: &str) -> bool {
    factors(unit).is_some()
}

pub(crate) fn quantity<'a>(input: &str, unit: &'a str) -> Result<(i64, &'a str)> {
    let input = input.trim();
    require(!input.is_empty() && input.len() <= 128, BAD)?;
    let negative = input.starts_with('-');
    let body = input.strip_prefix(['-','+']).unwrap_or(input).trim();
    let unit = if unit == "SECOND" && body.contains('.') { "SECOND_MICROSECOND" } else { unit };
    let Some(factors) = factors(unit) else {
        require(matches!(unit, "YEAR" | "QUARTER" | "MONTH" | "WEEK" | "DAY"
            | "HOUR" | "MINUTE" | "SECOND" | "MICROSECOND"), "unsupported interval")?;
        let value = input.parse::<i64>().map_err(|_| BAD)?;
        return Ok((value,unit));
    };
    let (_,smallest) = unit.split_once('_').ok_or(BAD)?;
    let parts: Vec<_> = body.split(['-',':',' ','.']).collect();
    require(parts.len() <= factors.len(), BAD)?;
    let mut total = 0i64;
    for (index,part) in parts.iter().rev().enumerate() {
        require(!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()), BAD)?;
        let value = if index == 0 && smallest == "MICROSECOND" {
            require(part.len()<=6, BAD)?;
            part.parse::<i64>().map_err(|_| BAD)? * 10i64.pow(6-part.len() as u32)
        } else {
            part.parse::<i64>().map_err(|_| BAD)?
        };
        let factor = factors[factors.len()-index-1];
        total = total.checked_add(value.checked_mul(factor).ok_or(BAD)?).ok_or(BAD)?;
    }
    Ok((if negative { -total } else { total },smallest))
}
