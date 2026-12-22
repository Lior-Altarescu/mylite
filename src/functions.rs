use super::*;
use rust_decimal::{
    prelude::{FromPrimitive, ToPrimitive},
    Decimal,
};
use Cell::*;
pub(super) fn accepts(name: &str, n: usize) -> bool {
    match name {
        "PI" => n == 0,
        "IF" | "REPLACE" | "LPAD" | "RPAD" => n == 3,
        "TRUNCATE" | "ATAN2" | "FORMAT" => n == 2,
        "LOG" | "ATAN" => matches!(n, 1 | 2),
        "SUBSTRING_INDEX" => n == 3,
        "BIN" | "OCT" | "BIT_COUNT" | "COT" | "EXP" | "ASIN" | "ACOS" => n == 1,
        "CONCAT" => n >= 1,
        "CONCAT_WS" | "GREATEST" | "LEAST" | "FIELD" => n >= 2,
        "SUBSTR" | "SUBSTRING" | "MID" | "LOCATE" => matches!(n, 2 | 3),
        "LEFT" | "RIGHT" | "INSTR" | "REPEAT" | "MOD" | "IFNULL" | "POW" | "POWER" | "NULLIF"
        | "FIND_IN_SET" | "STRCMP" => n == 2,
        "UPPER" | "UCASE" | "LOWER" | "LCASE" | "TRIM" | "LTRIM" | "RTRIM" | "LENGTH"
        | "OCTET_LENGTH" | "BIT_LENGTH" | "CHAR_LENGTH" | "CHARACTER_LENGTH" | "REVERSE"
        | "ASCII" | "HEX" | "SPACE" | "SIGN" | "CEIL" | "CEILING" | "FLOOR" | "SQRT" | "SIN"
        | "COS" | "TAN" | "LN" | "LOG10" | "LOG2" | "RADIANS" | "DEGREES" | "ISNULL" => n == 1,
        _ => false,
    }
}
pub(super) fn string(c: &Cell) -> String {
    match c {
        Text(t) => t.clone(),
        Collated(v) => v.raw.clone(),
        Document(s) => s.clone(),
        _ => match c.json() {
            Value::String(s) => s,
            v => v.to_string(),
        },
    }
}
fn int(c: &Cell) -> Result<i64> {
    c.big()?.to_i64().ok_or("integer required".into())
}
pub(super) fn eval(name: &str, a: &[Cell]) -> Result<Cell> {
    if name == "PI" {
        return Ok(Real(Decimal::from_f64(std::f64::consts::PI).unwrap()));
    }
    if name == "ISNULL" {
        return Ok(Num((a[0] == Null) as i64));
    }
    if name == "FIELD" {
        if a[0] == Null {
            return Ok(Num(0));
        }
        let mut values = a.to_vec();
        // FIELD uses numeric comparison when numeric and string arguments mix.
        if values.iter().any(|v| !matches!(v, Text(_) | Collated(_) | Null)) {
            for v in &mut values {
                if matches!(v, Text(_) | Collated(_)) {
                    *v = numbers::numeric_prefix(v)?;
                }
            }
        }
        let kind = coercion::Common::infer(values.iter());
        for v in &mut values {
            kind.convert(v)?;
        }
        let index = values[1..].iter().position(|v| *v == values[0]);
        return Ok(Num(index.map_or(0, |i| i + 1) as i64));
    }
    if name == "CONCAT_WS" && a[0] != Null {
        return Ok(Text(
            a[1..]
                .iter()
                .filter(|c| **c != Null)
                .map(string)
                .collect::<Vec<_>>()
                .join(&string(&a[0])),
        ));
    }
    if a.contains(&Null) {
        return Ok(Null);
    }
    let s = string(&a[0]);
    let n = || int(&a[1]);
    let size = |k: i64| -> Result<usize> {
        require(k <= 16_777_216, "result too large")?;
        Ok(k.max(0) as usize)
    };
    Ok(match name {
        "FORMAT" => {
            let scale = n()?.clamp(0, 30);
            let value = a[0]
                .big()?
                .with_scale_round(scale, bigdecimal::RoundingMode::HalfUp)
                .to_plain_string();
            let (whole, frac) = value.split_once('.').unwrap_or((&value, ""));
            let digits = whole.trim_start_matches('-');
            let mut out = String::new();
            if whole.starts_with('-') {
                out.push('-');
            }
            for (i, c) in digits.char_indices() {
                if i > 0 && (digits.len() - i) % 3 == 0 {
                    out.push(',');
                }
                out.push(c);
            }
            if scale > 0 {
                out.push('.');
                out.push_str(frac);
            }
            Text(out)
        }
        "BIN" => Text(format!("{:b}", int(&a[0])?)),
        "OCT" => Text(format!("{:o}", int(&a[0])?)),
        "BIT_COUNT" => Num(int(&a[0])?.count_ones() as i64),
        "SUBSTRING_INDEX" => {
            let delim = string(&a[1]);
            let count = int(&a[2])?;
            if delim.is_empty() || count == 0 {
                return Ok(Text(String::new()));
            }
            let items = s.split(&delim).collect::<Vec<_>>();
            let n = count.unsigned_abs().min(items.len() as u64) as usize;
            Text(if count > 0 {
                items[..n].join(&delim)
            } else {
                items[items.len() - n..].join(&delim)
            })
        }
        "TRUNCATE" => {
            let d = a[0].big()?;
            let scale = n()?.clamp(-65, 30).min(d.fractional_digit_count());
            let result = d.with_scale(scale);
            if matches!(a[0], Num(_)) {
                Num(result.to_i64().ok_or("integer overflow")?)
            } else {
                Wide(result)
            }
        }
        "CONCAT" => Text(a.iter().map(string).collect()),
        "UPPER" | "UCASE" => Text(s.to_uppercase()),
        "LOWER" | "LCASE" => Text(s.to_lowercase()),
        "TRIM" => Text(s.trim_matches(' ').into()),
        "LTRIM" => Text(s.trim_start_matches(' ').into()),
        "RTRIM" => Text(s.trim_end_matches(' ').into()),
        "LENGTH" | "OCTET_LENGTH" => Num(s.len() as i64),
        "BIT_LENGTH" => Num(8 * s.len() as i64),
        "CHAR_LENGTH" | "CHARACTER_LENGTH" => Num(s.chars().count() as i64),
        "ASCII" => Num(s.bytes().next().unwrap_or(0) as i64),
        "HEX" => Text(if let Num(i) = a[0] {
            format!("{i:X}")
        } else {
            s.bytes().map(|b| format!("{b:02X}")).collect()
        }),
        "REVERSE" => Text(s.chars().rev().collect()),
        "REPLACE" => {
            let from = string(&a[1]);
            Text(if from.is_empty() {
                s
            } else {
                s.replace(&from, &string(&a[2]))
            })
        }
        "LEFT" => Text(s.chars().take(n()?.max(0) as usize).collect()),
        "RIGHT" => Text(
            s.chars()
                .skip(s.chars().count().saturating_sub(n()?.max(0) as usize))
                .collect(),
        ),
        "SUBSTR" | "SUBSTRING" | "MID" => {
            let pos = n()?;
            let start = if pos < 0 {
                s.chars().count() as i64 + pos
            } else {
                pos - 1
            };
            let len = if a.len() == 3 {
                int(&a[2])?.max(0) as usize
            } else {
                usize::MAX
            };
            Text(if start < 0 {
                String::new()
            } else {
                s.chars().skip(start as usize).take(len).collect()
            })
        }
        "LOCATE" | "INSTR" => {
            let (hay, needle) = if name == "INSTR" {
                (s, string(&a[1]))
            } else {
                (string(&a[1]), s)
            };
            let start = if a.len() == 3 { int(&a[2])? } else { 1 };
            if start < 1 || start > hay.chars().count() as i64 + 1 {
                return Ok(Num(0));
            }
            let sub = hay
                .chars()
                .skip(start as usize - 1)
                .collect::<String>()
                .to_lowercase();
            Num(sub
                .find(&needle.to_lowercase())
                .map_or(0, |i| start + sub[..i].chars().count() as i64))
        }
        "SPACE" => Text(" ".repeat(size(int(&a[0])?)?)),
        "REPEAT" => {
            let count = size(n()?)?;
            require(
                s.len().saturating_mul(count) <= 16_777_216,
                "result too large",
            )?;
            Text(s.repeat(count))
        }
        "LPAD" | "RPAD" => {
            if n()? < 0 {
                return Ok(Null);
            }
            let len = size(n()?)?;
            let missing = len.saturating_sub(s.chars().count());
            if missing == 0 {
                return Ok(Text(s.chars().take(len).collect()));
            }
            let fill = string(&a[2]);
            if fill.is_empty() {
                return Ok(Null);
            }
            let pad: String = fill.chars().cycle().take(missing).collect();
            Text(if name == "LPAD" { pad + &s } else { s + &pad })
        }
        "FIND_IN_SET" => Num(string(&a[1])
            .split(',')
            .position(|x| x == s)
            .map_or(0, |i| i + 1) as i64),
        "STRCMP" => {
            let text = |v: &Cell| match v {
                Collated(_) => v.clone(),
                _ => Text(string(v)),
            };
            let (left, right) = collation::pair(text(&a[0]), text(&a[1]));
            Num(left.cmp(&right) as i64)
        }
        "GREATEST" | "LEAST" => {
            let kind = coercion::Common::infer(a.iter());
            let mut best = a[0].clone();
            kind.convert(&mut best)?;
            for mut v in a[1..].iter().cloned() {
                kind.convert(&mut v)?;
                if (name == "GREATEST" && v > best) || (name == "LEAST" && v < best) {
                    best = v;
                }
            }
            best
        }
        "MOD" => {
            let y = n()?;
            if y == 0 {
                Null
            } else {
                Num(int(&a[0])?.checked_rem(y).unwrap_or(0))
            }
        }
        "SIGN" => Num(a[0].big()?.cmp(&bigdecimal::BigDecimal::from(0)) as i64),
        "FLOOR" | "CEIL" | "CEILING" => {
            let mode = if name == "FLOOR" {
                bigdecimal::RoundingMode::Floor
            } else {
                bigdecimal::RoundingMode::Ceiling
            };
            Num(a[0]
                .big()?
                .with_scale_round(0, mode)
                .to_i64()
                .ok_or("overflow")?)
        }
        _ => {
            let x = a[0].big()?.to_f64().ok_or("expected number")?;
            let v = match name {
                "LOG" if a.len() == 1 => x.ln(),
                "ATAN" | "ATAN2" if a.len() == 2 => {
                    x.atan2(a[1].big()?.to_f64().ok_or("expected number")?)
                }
                "LOG" => a[1].big()?.to_f64().ok_or("expected number")?.log(x),
                "COT" => 1.0 / x.tan(),
                "EXP" => x.exp(),
                "ASIN" => x.asin(),
                "ACOS" => x.acos(),
                "ATAN" => x.atan(),
                "SQRT" => x.sqrt(),
                "POWER" | "POW" => x.powf(a[1].big()?.to_f64().ok_or("expected number")?),
                "SIN" => x.sin(),
                "COS" => x.cos(),
                "TAN" => x.tan(),
                "LN" => x.ln(),
                "LOG10" => x.log10(),
                "LOG2" => x.log2(),
                "RADIANS" => x.to_radians(),
                "DEGREES" => x.to_degrees(),
                _ => return Err("unsupported function".into()),
            };
            Decimal::from_f64(v).map_or(Null, Real)
        }
    })
}
