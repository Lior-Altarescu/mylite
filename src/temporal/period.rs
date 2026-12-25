use super::*;

fn full_year(year: u64) -> u64 {
    match year {
        0..=69 => 2000 + year,
        70..=99 => 1900 + year,
        _ => year,
    }
}

fn month_index(period: i64, name: &str) -> Result<u64> {
    let month = period % 100;
    if !(1..=12).contains(&month) {
        return Err(format!(
            "1210 HY000 Incorrect arguments to {}",
            name.to_ascii_lowercase()
        ));
    }
    Ok(full_year(period as u64 / 100) * 12 + month as u64 - 1)
}

fn from_index(index: u64) -> i64 {
    if index == 0 {
        return 0;
    }
    // MySQL converts the month index using unsigned 64-bit arithmetic,
    // even when the signed offset carries the result below year zero.
    full_year(index / 12)
        .wrapping_mul(100)
        .wrapping_add(index % 12 + 1) as i64
}

pub(super) fn eval(name: &str, args: &[Cell]) -> Result<Cell> {
    let first = days::integer(&args[0]);
    let second = days::integer(&args[1]);
    if name == "MAKEDATE" {
        if !(0..=9999).contains(&first) || !(1..=3652424).contains(&second) {
            return Ok(Null);
        }
        let year = full_year(first as u64) as i32;
        let date = NaiveDate::from_ymd_opt(year, 1, 1)
            .and_then(|d| d.checked_add_signed(TimeDelta::days(second - 1)))
            .filter(|d| d.year() <= 9999);
        return Ok(date.map_or(Null, |d| Text(d.to_string())));
    }
    let index = month_index(first, name)?;
    Ok(Num(if name == "PERIOD_ADD" {
        from_index(index.wrapping_add_signed(second))
    } else {
        index as i64 - month_index(second, name)? as i64
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shifts_across_year_zero_match_unsigned_month_conversion() {
        for (offset, expected) in [(-1199, 200002), (-1200, 0), (-1201, 6148914691236517176)] {
            assert_eq!(
                eval("PERIOD_ADD", &[Num(10001), Num(offset)]).unwrap(),
                Num(expected)
            );
        }
    }
    #[test]
    fn periods_are_not_limited_to_date_range() {
        assert_eq!(
            eval("PERIOD_ADD", &[Num(999912), Num(1)]).unwrap(),
            Num(1000001)
        );
        assert_eq!(
            eval("PERIOD_DIFF", &[Num(6901), Num(7001)]).unwrap(),
            Num(1188)
        );
    }
}
