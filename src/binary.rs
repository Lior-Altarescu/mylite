use super::*;

// The native driver and engine exchange serde_json values. Encode a byte as
// the same Unicode scalar so arbitrary payloads survive this internal boundary
// without creating a JSON number for every byte.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn pack(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn unpack_bytes(encoded: &str) -> Result<Vec<u8>> {
    encoded
        .chars()
        .map(|ch| u8::try_from(ch as u32).map_err(|_| "invalid binary data".into()))
        .collect()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn wire_string(bytes: &[u8]) -> Value {
    match std::str::from_utf8(bytes) {
        Ok(text) => Value::String(text.to_owned()),
        Err(_) => json!({"$wire_bytes":pack(bytes)}),
    }
}

pub(crate) fn unhex(text: &str) -> Option<Vec<u8>> {
    fn digit(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'A'..=b'F' => Some(b - b'A' + 10),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        }
    }
    let mut bytes = Vec::with_capacity(text.len().div_ceil(2));
    let mut input = text.as_bytes();
    if input.len() % 2 == 1 {
        bytes.push(digit(input[0])?);
        input = &input[1..];
    }
    for pair in input.chunks_exact(2) {
        bytes.push((digit(pair[0])? << 4) | digit(pair[1])?);
    }
    Some(bytes)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"0123456789ABCDEF";
    let mut result = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        result.push(DIGITS[(byte >> 4) as usize] as char);
        result.push(DIGITS[(byte & 15) as usize] as char);
    }
    result
}

pub(crate) fn width(kind: &DataType) -> Option<u64> {
    use DataType::*;
    Some(match kind {
        Binary(n) => n.unwrap_or(1),
        Varbinary(Some(n)) => *n,
        TinyBlob => 255,
        Blob(_) => 65535,
        MediumBlob => 16777215,
        LongBlob => 4294967295,
        _ => return None,
    })
}

// Shift a big-endian bit string without narrowing it to a machine integer.
// Each source byte contributes to at most two destination bytes.
pub(super) fn shift(input: &[u8], count: u64, left: bool) -> Vec<u8> {
    let mut output = vec![0; input.len()];
    if count / 8 >= input.len() as u64 {
        return output;
    }
    let whole = (count / 8) as usize;
    let bits = count % 8;
    if left {
        for (i, &byte) in input[whole..].iter().enumerate() {
            output[i] |= byte << bits;
            if bits != 0 && i > 0 {
                output[i - 1] |= byte >> (8 - bits);
            }
        }
    } else {
        for (i, byte) in output[whole..].iter_mut().enumerate() {
            *byte = input[i] >> bits;
            if bits != 0 && i > 0 {
                *byte |= input[i - 1] << (8 - bits);
            }
        }
    }
    output
}

// Hex literals are integers in numeric bit operations. Computed binary
// strings in numeric context instead use their decimal character content.
pub(super) fn operand(term: &Term, value: &Cell) -> Result<u64> {
    let Cell::Bytes(bytes) = value else {
        return functions::mask(value);
    };
    if matches!(term, Term::Const(Cell::Bytes(_))) {
        return Ok(bytes.iter().fold(0u64, |n, &b| (n << 8) | u64::from(b)));
    }
    Ok(integer_bytes(bytes))
}

pub(super) fn integer_bytes(bytes: &[u8]) -> u64 {
    let raw = String::from_utf8_lossy(bytes);
    let s = raw.trim();
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    let end = digits.bytes().take_while(u8::is_ascii_digit).count();
    if end == 0 || end < digits.len() {
        let escaped: String = bytes
            .iter()
            .map(|b| {
                if b.is_ascii_graphic() || *b == b' ' {
                    char::from(*b).to_string()
                } else {
                    format!("\\x{b:02X}")
                }
            })
            .collect();
        diagnostics::expression_warning(
            1292,
            format!("Truncated incorrect INTEGER value: '{escaped}'"),
        );
    }
    let n = digits[..end]
        .parse::<u64>()
        .unwrap_or(if end == 0 { 0 } else { u64::MAX });
    if s.starts_with('-') {
        n.wrapping_neg()
    } else {
        n
    }
}

// Pack bit literals most-significant byte first. Preserve leading zero
// groups, including a partial first group, and allow the empty literal.
pub(super) fn bits(input: &str) -> Result<Vec<u8>> {
    let mut bytes = vec![0; input.len().div_ceil(8)];
    for (i, digit) in input.bytes().rev().enumerate() {
        match digit {
            b'0' => (),
            b'1' => bytes[(input.len().div_ceil(8) - 1) - i / 8] |= 1 << (i % 8),
            _ => return Err("1064 42000 Invalid bit literal".into()),
        }
    }
    Ok(bytes)
}

pub(super) fn introduced(value: &Literal) -> Result<Vec<u8>> {
    match value {
        Literal::SingleQuotedString(s) | Literal::DoubleQuotedString(s) => {
            Ok(s.as_bytes().to_vec())
        }
        Literal::HexStringLiteral(s) if s.len() % 2 == 0 => {
            unhex(s).ok_or("invalid hexadecimal literal".into())
        }
        Literal::SingleQuotedByteStringLiteral(s) => bits(s),
        _ => Err("1064 42000 Invalid binary literal".into()),
    }
}
