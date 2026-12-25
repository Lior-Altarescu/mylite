// Packed binary-log values use different layouts from prepared statement rows.
use super::*;
use chrono::{Datelike, Timelike};

pub(super) fn decimal(out: &mut Vec<u8>, value: &str, precision: u8, scale: u8) -> Option<()> {
    // Each complete group of nine decimal digits takes four big-endian
    // bytes. Partial groups sit at the outside edges of the number.
    fn group(out: &mut Vec<u8>, digits: &str) -> Option<()> {
        let width = [0, 1, 1, 2, 2, 3, 3, 4, 4, 4][digits.len()];
        if width > 0 {
            let n = digits.parse::<u32>().ok()?;
            out.extend(&n.to_be_bytes()[4 - width..]);
        }
        Some(())
    }
    let negative = value.starts_with('-');
    let value = value.trim_start_matches('-');
    let (integer, fraction) = value.split_once('.').unwrap_or((value, ""));
    let integer = integer.trim_start_matches('0');
    let whole = (precision - scale) as usize;
    let scale = scale as usize;
    if integer.len() > whole || fraction.len() > scale {
        return None;
    }
    let digits = format!("{integer:0>whole$}{fraction:0<scale$}");
    let start = out.len();
    let lead = whole % 9;
    group(out, &digits[..lead])?;
    for i in (lead..digits.len()).step_by(9) {
        group(out, &digits[i..digits.len().min(i + 9)])?;
    }
    if negative && out[start..].iter().any(|&b| b != 0) {
        for b in &mut out[start..] {
            *b = !*b;
        }
    }
    out[start] ^= 0x80;
    Some(())
}

pub(super) fn temporal(out: &mut Vec<u8>, ty: u8, p: u8, text: &str) -> Option<()> {
    let width = p.div_ceil(2) as usize;
    let fraction = |nanos: u32| (nanos / 10u32.pow(9 - 2 * width as u32)) as i64;
    let ymd = |d: chrono::NaiveDate, months: i64| {
        ((d.year() as i64 * months + d.month() as i64) << 5) | d.day() as i64
    };
    match ty {
        10 => {
            let d = temporal::date(text).ok()?;
            out.extend(&ymd(d, 16).to_le_bytes()[..3]);
        }
        17 | 18 => {
            let d = temporal::datetime(text).ok()?;
            if ty == 17 {
                // Timestamp storage is UTC, independent of the exporting session.
                out.extend(u32::try_from(d.and_utc().timestamp()).ok()?.to_be_bytes());
            } else {
                let hms = (d.hour() << 12) | (d.minute() << 6) | d.second();
                let packed = (1 << 39) + (ymd(d.date(), 13) << 17) + hms as i64;
                out.extend(&packed.to_be_bytes()[3..]);
            }
            out.extend(&fraction(d.nanosecond()).to_be_bytes()[8 - width..]);
        }
        19 => {
            let (h, m, s, nanos) = temporal::parts(text.trim_start_matches('-')).ok()?;
            let hms = (h << 12) | (m << 6) | s;
            // Negative TIME2 borrows from the integer part when there is a fraction.
            let magnitude = (hms << (8 * width)) + fraction(nanos);
            let bias = 1i64 << (23 + 8 * width);
            let packed = if text.starts_with('-') {
                bias - magnitude
            } else {
                bias + magnitude
            };
            out.extend(&packed.to_be_bytes()[5 - width..]);
        }
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_groups_and_sign() {
        for (value, p, s, expected) in [
            ("0.00", 5, 2, vec![0x80, 0, 0]),
            ("-0.01", 5, 2, vec![0x7f, 0xff, 0xfe]),
            ("0.12345", 5, 5, vec![0x80, 0x30, 0x39]),
            (
                "1234567890.12",
                12,
                2,
                vec![0x81, 0x0d, 0xfb, 0x38, 0xd2, 12],
            ),
        ] {
            let mut out = vec![];
            decimal(&mut out, value, p, s).unwrap();
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn signed_time_fraction_and_utc_epoch() {
        for (ty, p, value, expected) in [
            (19, 1, "-00:00:00.1", vec![0x7f, 0xff, 0xff, 246]),
            (19, 3, "00:00:00.001", vec![0x80, 0, 0, 0, 10]),
            (
                19,
                6,
                "-00:00:00.000001",
                vec![0x7f, 0xff, 0xff, 0xff, 0xff, 0xff],
            ),
            (17, 0, "1970-01-01 00:00:01", vec![0, 0, 0, 1]),
        ] {
            let mut out = vec![];
            temporal(&mut out, ty, p, value).unwrap();
            assert_eq!(out, expected);
        }
    }
}
