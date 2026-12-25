mod ip;
pub(super) mod uuid;

use super::*;
use rust_decimal::{
    prelude::{FromPrimitive, ToPrimitive},
    Decimal,
};
use Cell::*;
pub(super) fn address_arity(name: &str) -> Option<std::ops::RangeInclusive<usize>> {
    match name {
        "UUID" | "UUID_SHORT" => Some(0..=0),
        "UUID_TO_BIN" | "BIN_TO_UUID" => Some(1..=2),
        "IS_UUID" | "INET_ATON" | "INET_NTOA" | "INET6_ATON" | "INET6_NTOA" | "IS_IPV4"
        | "IS_IPV6" | "IS_IPV4_COMPAT" | "IS_IPV4_MAPPED" => Some(1..=1),
        _ => None,
    }
}

fn source_bytes(value: &Cell) -> Vec<u8> {
    match value {
        Bytes(bytes) => bytes.clone(),
        Collated(label) if label.encoded.is_some() => label.encoded.as_ref().unwrap().to_vec(),
        _ => string(value).into_bytes(),
    }
}

pub(super) fn accepts(name: &str, n: usize) -> bool {
    match name {
        "PI" => n == 0,
        _ if address_arity(name).is_some_and(|range| range.contains(&n)) => true,
        "IF" | "REPLACE" | "LPAD" | "RPAD" => n == 3,
        "TRUNCATE" | "ATAN2" | "FORMAT" => n == 2,
        "LOG" | "ATAN" => matches!(n, 1 | 2),
        "SUBSTRING_INDEX" => n == 3,
        "BIN" | "OCT" | "BIT_COUNT" | "COT" | "EXP" | "ASIN" | "ACOS" => n == 1,
        "CONCAT" => n >= 1,
        "EXPORT_SET" => (3..=5).contains(&n),
        "ELT" | "MAKE_SET" | "CONCAT_WS" | "GREATEST" | "LEAST" | "FIELD" => n >= 2,
        "SUBSTR" | "SUBSTRING" | "MID" | "LOCATE" => matches!(n, 2 | 3),
        "LEFT" | "RIGHT" | "INSTR" | "REPEAT" | "MOD" | "IFNULL" | "POW" | "POWER" | "NULLIF"
        | "FIND_IN_SET" | "STRCMP" => n == 2,
        "UPPER" | "UCASE" | "LOWER" | "LCASE" | "TRIM" | "LTRIM" | "RTRIM" | "LENGTH"
        | "OCTET_LENGTH" | "BIT_LENGTH" | "CHAR_LENGTH" | "CHARACTER_LENGTH" | "REVERSE"
        | "ASCII" | "HEX" | "UNHEX" | "SPACE" | "SIGN" | "CEIL" | "CEILING" | "FLOOR" | "SQRT"
        | "SIN" | "COS" | "TAN" | "LN" | "LOG10" | "LOG2" | "RADIANS" | "DEGREES" | "ISNULL" => {
            n == 1
        }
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
// Literal counts and text columns use the signed integer prefix. A bound
// numeric string is converted to a number before the function sees it.
pub(super) fn text_count(raw: &str) -> i64 {
    let text = raw.trim_ascii();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let n = digits.bytes().take_while(u8::is_ascii_digit).count();
    let prefix = &text[..text.len() - digits.len() + n];
    let parsed = prefix.parse::<i64>();
    if parsed.is_err() || n != digits.len() {
        diagnostics::expression_warning(1292, format!("Truncated incorrect INTEGER value: '{raw}'"));
    }
    parsed.unwrap_or_else(|_| if n == 0 { 0 } else if text.starts_with('-') { i64::MIN } else { i64::MAX })
}

pub(super) fn count_parameter(raw: String) -> Cell {
    let text = raw.trim_ascii();
    if text.contains(['e', 'E']) {
        if let Ok(n) = Decimal::from_scientific(text) {
            return Real(n);
        }
    } else if !text.contains('_') {
        if let Ok(n) = text.parse::<Decimal>() {
            return Fixed(n);
        }
    }
    Text(raw)
}

// A string function's count is rounded for numeric arguments. Text uses
// integer conversion, so a fractional suffix is discarded.
pub(super) fn string_count(value: &Cell) -> Result<i64> {
    use bigdecimal::RoundingMode;
    let rounding = match value {
        Num(n) => return Ok(*n),
        Real(_) => RoundingMode::HalfEven,
        Text(text) => return Ok(text_count(text)),
        Collated(label) => return Ok(text_count(&label.raw)),
        Bytes(bytes) => return Ok(binary::integer_bytes(bytes) as i64),
        _ => RoundingMode::HalfUp,
    };
    value.big()?.with_scale_round(0, rounding).to_i64().ok_or("integer required".into())
}

// Interpret the signed input as a 64-bit mask without losing the high
// bit of an unsigned literal. Decimal arguments round before selection.
pub(super) fn mask(value: &Cell) -> Result<u64> {
    let n = value
        .big()?
        .with_scale_round(0, bigdecimal::RoundingMode::HalfUp);
    n.to_u64()
        .or_else(|| n.to_i64().map(|i| i as u64))
        .ok_or("integer required".into())
}

pub(crate) const MAX_ALLOWED_PACKET: usize = 64 * 1024 * 1024;

fn oversized(name: &str) -> Cell {
    diagnostics::expression_warning(1301, format!(
        "Result of {}() was larger than max_allowed_packet ({MAX_ALLOWED_PACKET}) - truncated",
        name.to_ascii_lowercase()
    ));
    Null
}

fn concat(name: &str, args: &[Cell]) -> Cell {
    use std::borrow::Cow;
    let binary = args.iter().any(|v| matches!(v, Bytes(_)));
    fn part(v: &Cell, binary: bool) -> Cow<'_, [u8]> {
        match v {
            Bytes(bytes) => Cow::Borrowed(bytes.as_slice()),
            Text(text) => Cow::Borrowed(text.as_bytes()),
            _ if binary => Cow::Owned(source_bytes(v)),
            _ => Cow::Owned(string(v).into_bytes()),
        }
    }
    let (sep, values) = if name == "CONCAT_WS" {
        if args[0] == Null { return Null; }
        (part(&args[0], binary), &args[1..])
    } else {
        if args.contains(&Null) { return Null; }
        (Cow::Borrowed(&[][..]), args)
    };
    // Count separators between non-NULL values, including empty strings.
    let mut parts = Vec::new();
    let mut size = 0usize;
    for value in values.iter().filter(|v| **v != Null) {
        let bytes = part(value, binary);
        if !parts.is_empty() {
            size = size.saturating_add(sep.len());
        }
        size = size.saturating_add(bytes.len());
        if size > MAX_ALLOWED_PACKET { return oversized(name); }
        parts.push(bytes);
    }
    let mut out = Vec::with_capacity(size);
    for (i, bytes) in parts.iter().enumerate() {
        if i > 0 { out.extend_from_slice(&sep); }
        out.extend_from_slice(bytes);
    }
    if binary {
        Bytes(out)
    } else {
        Text(String::from_utf8(out).expect("text operands are UTF-8"))
    }
}

fn export_set(args: &[Cell]) -> Result<Cell> {
    let bits = mask(&args[0])?;
    let count = args.get(4).map(mask).transpose()?.unwrap_or(64).min(64);
    let sep = args.get(3).map(string).unwrap_or_else(|| ",".into());
    let on = string(&args[1]);
    let off = string(&args[2]);
    let mut result = String::new();
    for i in 0..count {
        let value = if bits & (1u64 << i) != 0 { &on } else { &off };
        let delimiter = if i == 0 { "" } else { &sep };
        require(
            result.len() + delimiter.len() + value.len() <= 16_777_216,
            "result too large",
        )?;
        result.push_str(delimiter);
        result.push_str(value);
    }
    Ok(Text(result))
}

pub(super) fn eval(name: &str, a: &[Cell]) -> Result<Cell> {
    if address_arity(name).is_some() {
        return if matches!(name, "UUID" | "UUID_SHORT" | "IS_UUID" | "UUID_TO_BIN" | "BIN_TO_UUID") {
            uuid::eval(name, a)
        } else {
            ip::eval(name, a)
        };
    }
    if name == "PI" {
        return Ok(Real(Decimal::from_f64(std::f64::consts::PI).unwrap()));
    }
    if name == "ISNULL" {
        return Ok(Num((a[0] == Null) as i64));
    }
    if name == "FIELD" {
        return Ok(Num(if a[0] == Null {
            0
        } else {
            a[1..].iter().position(|v| *v == a[0]).map_or(0, |i| i + 1) as i64
        }));
    }
    if matches!(name, "CONCAT" | "CONCAT_WS") {
        return Ok(concat(name, a));
    }
    if a.contains(&Null) {
        return Ok(Null);
    }
    if matches!(name, "REPEAT" | "SPACE") {
        let count = string_count(a.last().unwrap())?.max(0) as u64;
        if name == "SPACE" {
            if count > MAX_ALLOWED_PACKET as u64 { return Ok(oversized(name)); }
            return Ok(Text(" ".repeat(count as usize)));
        }
        if let Bytes(bytes) = &a[0] {
            if bytes.is_empty() { return Ok(Bytes(Vec::new())); }
            if count > (MAX_ALLOWED_PACKET / bytes.len()) as u64 { return Ok(oversized(name)); }
            return Ok(Bytes(bytes.repeat(count as usize)));
        }
        let text = string(&a[0]);
        if text.is_empty() { return Ok(Text(text)); }
        if count > (MAX_ALLOWED_PACKET / text.len()) as u64 { return Ok(oversized(name)); }
        return Ok(Text(text.repeat(count as usize)));
    }
    if name == "EXPORT_SET" {
        return export_set(a);
    }
    if let Collated(label) = &a[0] {
        if let Some(bytes) = &label.encoded {
            match name {
                "HEX" => return Ok(Text(binary::hex(bytes))),
                "LENGTH" | "OCTET_LENGTH" => return Ok(Num(bytes.len() as i64)),
                "BIT_LENGTH" => return Ok(Num(8 * bytes.len() as i64)),
                "ASCII" => return Ok(Num(bytes.first().copied().unwrap_or(0) as i64)),
                _ => {}
            }
        }
    }
    if let Bytes(bytes) = &a[0] {
        match name {
            "HEX" => return Ok(Text(binary::hex(bytes))),
            "BIT_COUNT" => return Ok(Num(bytes.iter().map(|b| i64::from(b.count_ones())).sum())),
            "LENGTH" | "OCTET_LENGTH" | "CHAR_LENGTH" | "CHARACTER_LENGTH" => {
                return Ok(Num(bytes.len() as i64))
            }
            "BIT_LENGTH" => return Ok(Num(8 * bytes.len() as i64)),
            "ASCII" => return Ok(Num(bytes.first().copied().unwrap_or(0) as i64)),
            "REVERSE" => return Ok(Bytes(bytes.iter().copied().rev().collect())),
            _ => {}
        }
    }
    let s = string(&a[0]);
    let n = || int(&a[1]);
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
        "BIT_COUNT" => Num(mask(&a[0])?.count_ones() as i64),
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
        "UPPER" | "UCASE" => Text(s.to_uppercase()),
        "LOWER" | "LCASE" => Text(s.to_lowercase()),
        "TRIM" => Text(s.trim_matches(' ').into()),
        "LTRIM" => Text(s.trim_start_matches(' ').into()),
        "RTRIM" => Text(s.trim_end_matches(' ').into()),
        "LENGTH" | "OCTET_LENGTH" => Num(s.len() as i64),
        "BIT_LENGTH" => Num(8 * s.len() as i64),
        "CHAR_LENGTH" | "CHARACTER_LENGTH" => Num(s.chars().count() as i64),
        "ASCII" => Num(s.bytes().next().unwrap_or(0) as i64),
        "UNHEX" => binary::unhex(&s).map_or(Null, Bytes),
        "HEX" if matches!(a[0], Unsigned(_)) => Text(format!("{:X}", mask(&a[0])?)),
        "HEX" => Text(if let Num(i) = a[0] {
            format!("{i:X}")
        } else {
            binary::hex(s.as_bytes())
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
        "LPAD" | "RPAD" => {
            let len = string_count(&a[1])?;
            if len < 0 { return Ok(Null); }
            if let Bytes(source) = &a[0] {
                if len > MAX_ALLOWED_PACKET as i64 { return Ok(oversized(name)); }
                let len = len as usize;
                let fill = source_bytes(&a[2]);
                let keep = source.len().min(len);
                let missing = len - keep;
                if missing > 0 && fill.is_empty() { return Ok(Null); }
                let mut out = Vec::with_capacity(len);
                if name == "LPAD" {
                    out.extend(fill.iter().cycle().take(missing));
                    out.extend_from_slice(&source[..keep]);
                } else {
                    out.extend_from_slice(&source[..keep]);
                    out.extend(fill.iter().cycle().take(missing));
                }
                return Ok(Bytes(out));
            }
            // MySQL checks the maximum byte width of the result character set.
            if len > (MAX_ALLOWED_PACKET / 4) as i64 { return Ok(oversized(name)); }
            let len = len as usize;
            let missing = len.saturating_sub(s.chars().count());
            if missing == 0 {
                return Ok(Text(s.chars().take(len).collect()));
            }
            let fill = match &a[2] {
                Bytes(bytes) => std::str::from_utf8(bytes)
                    .map_err(|_| "3854 HY000 Cannot convert string from binary to utf8mb4".to_owned())?
                    .to_owned(),
                other => string(other),
            };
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
        "STRCMP" => Num(s.to_lowercase().cmp(&string(&a[1]).to_lowercase()) as i64),
        "GREATEST" => a.iter().max().unwrap().clone(),
        "LEAST" => a.iter().min().unwrap().clone(),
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
