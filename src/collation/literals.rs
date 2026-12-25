use super::*;

pub(crate) fn introduced_text(expr: &Expr, warn: bool) -> Result<Cell> {
    let (name, bytes, pad) = match expr {
        Expr::IntroducedString { introducer, value } => (
            introducer.trim_start_matches('_').to_ascii_lowercase(),
            binary::introduced(value)?,
            matches!(
                value,
                Literal::HexStringLiteral(_) | Literal::SingleQuotedByteStringLiteral(_)
            ),
        ),
        Expr::Value(Literal::NationalStringLiteral(text)) => {
            ("national".into(), text.as_bytes().to_vec(), false)
        }
        _ => return Err("expected introduced string".into()),
    };
    if warn {
        warn_charset(&name);
    }
    let cs = match name.as_str() {
        "utf8" | "national" => "utf8mb3",
        other => other,
    };
    decode(cs, bytes, pad, warn)
}

fn warn_charset(name: &str) {
    match name {
            "utf8" => diagnostics::expression_warning(3719, "'utf8' is currently an alias for the character set UTF8MB3, but will be an alias for UTF8MB4 in a future release. Please consider using UTF8MB4 in order to be unambiguous.".into()),
            "national" => diagnostics::expression_warning(3720, "NATIONAL/NCHAR/NVARCHAR implies the character set UTF8MB3, which will be replaced by UTF8MB4 in a future release. Please consider using CHAR(x) CHARACTER SET UTF8MB4 in order to be unambiguous.".into()),
            "utf8mb3" | "ucs2" => diagnostics::expression_warning(1287,format!("'{name}' is deprecated and will be removed in a future release. Please use utf8mb4 instead")),
            _ => ()
        }
}

fn decode(cs: &str, mut bytes: Vec<u8>, pad: bool, warn: bool) -> Result<Cell> {
    let unit = match cs {
        "utf32" => 4,
        "ucs2" | "utf16" | "utf16le" => 2,
        _ => 1,
    };
    if pad && bytes.len() % unit != 0 {
        let missing = unit - bytes.len() % unit;
        bytes.splice(..0, std::iter::repeat_n(0, missing));
    }
    let invalid = |at: usize| {
        let preview = binary::hex(&bytes[at..bytes.len().min(at + 3)]);
        format!("Invalid {cs} character string: '{preview}'")
    };
    let error = |at| format!("1300 HY000 {}", invalid(at));
    if bytes.len() % unit != 0 {
        return Err(error(bytes.len() / unit * unit));
    }
    let (text, mode) = match cs {
        "utf8mb4" | "utf8mb3" => {
            let s = std::str::from_utf8(&bytes).map_err(|e| error(e.valid_up_to()))?;
            if cs == "utf8mb3" {
                if let Some((i, _)) = s.char_indices().find(|(_, c)| c.len_utf8() > 3) {
                    return Err(error(i));
                }
            }
            (
                s.to_owned(),
                if cs == "utf8mb4" {
                    DEFAULT
                } else {
                    "utf8mb3_general_ci"
                },
            )
        }
        name if single_byte(name) => {
            let set = single_byte::charset(name).unwrap();
            if warn && name == "ascii" {
                if let Some(at) = bytes.iter().position(|b| !b.is_ascii()) {
                    diagnostics::expression_warning(1300, invalid(at));
                }
            }
            (
                bytes.iter().map(|&b| set.decode[b as usize]).collect(),
                set.mode,
            )
        }
        "utf16" | "utf16le" | "ucs2" => {
            let mode = match cs {
                "utf16le" => "utf16le_general_ci",
                "ucs2" => "ucs2_general_ci",
                _ => "utf16_general_ci",
            };
            let units = bytes.chunks_exact(2).map(|p| {
                if cs == "utf16le" {
                    u16::from_le_bytes([p[0], p[1]])
                } else {
                    u16::from_be_bytes([p[0], p[1]])
                }
            });
            let mut s = String::new();
            for result in char::decode_utf16(units) {
                let c = result.map_err(|_| error(s.encode_utf16().count() * 2))?;
                if cs == "ucs2" && c.len_utf16() > 1 {
                    return Err(error(s.encode_utf16().count() * 2));
                }
                s.push(c);
            }
            (s, mode)
        }
        "utf32" => {
            let mut s = String::new();
            for (i, b) in bytes.chunks_exact(4).enumerate() {
                s.push(
                    char::from_u32(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
                        .ok_or_else(|| error(i * 4))?,
                );
            }
            (s, "utf32_general_ci")
        }
        _ => {
            return Err(format!(
                "1064 42000 Unsupported character set introducer _{cs}"
            ))
        }
    };
    let mut cell = Label::make(text, mode);
    if let Collated(label) = &mut cell {
        if label.raw.as_bytes() != bytes {
            label.encoded = Some(bytes.into());
            label.refresh_key();
        }
    }
    Ok(cell)
}

pub(crate) fn conversion_mode(name: &str, warn: bool) -> Result<&'static str> {
    let lower = name.to_ascii_lowercase();
    if warn {
        warn_charset(&lower);
    }
    match lower.as_str() {
        "utf8mb4" => Ok(DEFAULT),
        "utf8" | "utf8mb3" => Ok("utf8mb3_general_ci"),
        name if single_byte(name) => Ok(single_byte::charset(name).unwrap().mode),
        "ucs2" => Ok("ucs2_general_ci"),
        "utf16" => Ok("utf16_general_ci"),
        "utf16le" => Ok("utf16le_general_ci"),
        "utf32" => Ok("utf32_general_ci"),
        "binary" => Ok("binary"),
        _ => Err(format!("1115 42000 Unknown character set: '{name}'")),
    }
}

fn encode(text: &str, cs: &str) -> Vec<u8> {
    match cs {
        name if single_byte(name) => single_byte::charset(name).unwrap().encode(text),
        "utf8mb3" | "ucs2" => {
            let bmp: String = text
                .chars()
                .map(|c| if c.len_utf16() == 1 { c } else { '?' })
                .collect();
            if cs == "ucs2" {
                bmp.encode_utf16().flat_map(u16::to_be_bytes).collect()
            } else {
                bmp.into_bytes()
            }
        }
        "utf16" => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        "utf16le" => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        "utf32" => text
            .chars()
            .flat_map(|c| (c as u32).to_be_bytes())
            .collect(),
        _ => text.as_bytes().to_vec(),
    }
}

pub(crate) fn convert(value: Cell, mode: &str) -> Result<Cell> {
    if value == Null {
        return Ok(Null);
    }
    let cs = mode.split('_').next().unwrap();
    // A binary source supplies bytes in the target encoding. A text source
    // supplies Unicode characters which must first be encoded in that charset.
    let bytes = match value {
        Bytes(bytes) => bytes,
        Collated(label) if cs == "binary" => match label.encoded {
            Some(bytes) => bytes.to_vec(),
            None => label.raw.into_bytes(),
        },
        other => encode(&functions::string(&other), cs),
    };
    if cs == "binary" {
        return Ok(Bytes(bytes));
    }
    match decode(cs, bytes, true, true) {
        Err(e) if e.starts_with("1300 HY000 ") => {
            diagnostics::expression_warning(1300, e["1300 HY000 ".len()..].to_owned());
            Ok(Null)
        }
        result => result,
    }
}
