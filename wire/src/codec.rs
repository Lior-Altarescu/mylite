use super::*;
pub const CLIENT_MULTI_RESULTS: u32 = 1 << 17;
pub const CLIENT_PS_MULTI_RESULTS: u32 = 1 << 18;
const FRAME_MAX: usize = 0xff_ffff;
pub const MESSAGE_MAX: usize = 64 * 1024 * 1024;

// Return the last physical sequence number. The reply starts one after it.
pub fn read_packet(reader: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut payload = Vec::new();
    let mut next = None;
    loop {
        let mut header = [0; 4];
        reader.read_exact(&mut header)?;
        let seq = header[3];
        if next.is_some_and(|expected| seq != expected) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "packet sequence mismatch",
            ));
        }
        let size = u32::from_le_bytes([header[0], header[1], header[2], 0]) as usize;
        let start = payload.len();
        if size > MESSAGE_MAX - start {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "packet exceeds max_allowed_packet",
            ));
        }
        payload.resize(start + size, 0);
        reader.read_exact(&mut payload[start..])?;
        if size < FRAME_MAX {
            return Ok((seq, payload));
        }
        next = Some(seq.wrapping_add(1));
    }
}

pub fn write_packet(w: &mut impl Write, mut seq: u8, mut payload: &[u8]) -> io::Result<u8> {
    // Exact multiples end with an empty frame, including the empty message.
    loop {
        let size = payload.len().min(FRAME_MAX);
        let mut header = (size as u32).to_le_bytes();
        header[3] = seq;
        w.write_all(&header)?;
        w.write_all(&payload[..size])?;
        if size < FRAME_MAX {
            return Ok(seq);
        }
        payload = &payload[size..];
        seq = seq.wrapping_add(1);
    }
}
pub const CLIENT_CAN_HANDLE_EXPIRED_PASSWORDS: u32 = 1 << 22;
pub const CLIENT_DEPRECATE_EOF: u32 = 1 << 24;
pub fn greeting(version: &str, id: u32, salt: &[u8], tls: bool) -> Vec<u8> {
    // Protocol 4.1, UTF-8, one database, secure connection, plugin auth.
    let caps = (u32::from(tls) << 11)
        | attributes::CLIENT_CONNECT_ATTRS
        | load::CLIENT_LOCAL_FILES
        | CLIENT_CAN_HANDLE_EXPIRED_PASSWORDS
        | CLIENT_DEPRECATE_EOF
        | CLIENT_QUERY_ATTRIBUTES
        | u32::from(compression::CLIENT_COMPRESS)
        | 1u32
        | 2
        | 4
        | 8
        | 512
        | 8192
        | 32768
        | 65536
        | CLIENT_MULTI_RESULTS
        | CLIENT_PS_MULTI_RESULTS
        | 524288;
    let mut p = vec![10];
    p.extend(version.as_bytes());
    p.push(0);
    p.extend(id.to_le_bytes());
    p.extend(&salt[..8]);
    p.push(0);
    p.extend((caps as u16).to_le_bytes());
    p.extend([45, 2, 0]);
    p.extend(((caps >> 16) as u16).to_le_bytes());
    p.push(21);
    p.extend([0; 10]);
    p.extend(&salt[8..]);
    p.extend(b"\0caching_sha2_password\0");
    p
}
pub struct Reader<'a>(pub &'a [u8]);
impl<'a> Reader<'a> {
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (v, tail) = self.0.split_at_checked(n).ok_or("malformed packet")?;
        self.0 = tail;
        Ok(v)
    }
    pub fn number(&mut self, n: usize) -> Result<u64> {
        let mut buf = [0; 8];
        buf[..n].copy_from_slice(self.take(n)?);
        Ok(u64::from_le_bytes(buf))
    }
    pub fn text(&self) -> Result<&'a str> {
        std::str::from_utf8(self.0).map_err(|_| "expected UTF-8".into())
    }
    pub fn string0(&mut self) -> Result<&'a str> {
        let n = self
            .0
            .iter()
            .position(|b| *b == 0)
            .ok_or("missing string terminator")?;
        Reader(&self.take(n + 1)?[..n]).text()
    }
    pub fn param(&mut self, ty: u16) -> Result<Value> {
        let kind = ty & 255;
        Ok(match kind {
            1 | 2 | 3 | 8 | 9 | 13 => {
                let width = match kind {
                    1 => 1,
                    2 | 13 => 2,
                    8 => 8,
                    _ => 4,
                };
                let x = self.number(width)?;
                if ty & 0x8000 != 0 {
                    json!(x)
                } else {
                    let shift = 64 - width * 8;
                    json!(((x << shift) as i64) >> shift)
                }
            }
            4 => json!(f32::from_bits(self.number(4)? as u32)),
            5 => {
                let n = f64::from_bits(self.number(8)?);
                if n.fract() == 0.0 && n.abs() < 9007199254740992.0 {
                    json!(n as i64)
                } else {
                    json!(n)
                }
            }
            6 => Value::Null,
            11 => {
                let len = self.number(1)?;
                if len == 0 {
                    return Ok(json!("00:00:00"));
                }
                if !matches!(len, 8 | 12) {
                    return Err("invalid TIME packet length".into());
                }
                let negative = self.number(1)?;
                let days = self.number(4)?;
                let hour = self.number(1)?;
                let minute = self.number(1)?;
                let second = self.number(1)?;
                let micros = if len == 12 { self.number(4)? } else { 0 };
                let hours = days * 24 + hour;
                if negative > 1
                    || hour > 23
                    || hours > 838
                    || minute > 59
                    || second > 59
                    || micros > 999999
                {
                    return Err("1292 22007 Incorrect time value".into());
                }
                let sign = if negative == 1 && hours + minute + second + micros != 0 {
                    "-"
                } else {
                    ""
                };
                let mut value = format!("{sign}{hours:02}:{minute:02}:{second:02}");
                if len == 12 {
                    value.push_str(&format!(".{micros:06}"))
                }
                json!(value)
            }
            10 | 12 | 7 => {
                let len = self.number(1)? as usize;
                let mut d = Reader(self.take(len)?);
                let mut s = format!(
                    "{:04}-{:02}-{:02}",
                    d.number(2)?,
                    d.number(1)?,
                    d.number(1)?
                );
                if len >= 7 {
                    s += &format!(
                        " {:02}:{:02}:{:02}",
                        d.number(1)?,
                        d.number(1)?,
                        d.number(1)?
                    );
                }
                if len == 11 {
                    s += &format!(".{:06}", d.number(4)?);
                }
                json!(s)
            }
            0 | 15 | 245 | 246 | 249..=254 => {
                let len = match self.number(1)? {
                    252 => self.number(2)?,
                    253 => self.number(3)?,
                    254 => self.number(8)?,
                    n => n,
                };
                mylite::wire_string(self.take(len as usize)?)
            }
            _ => return Err("unsupported binary parameter type".into()),
        })
    }
}
pub(super) fn len(p: &mut Vec<u8>, n: u64) {
    match n {
        0..=250 => p.push(n as u8),
        251..=65535 => {
            p.push(252);
            p.extend((n as u16).to_le_bytes())
        }
        65536..=0xff_ffff => {
            p.push(253);
            p.extend_from_slice(&n.to_le_bytes()[..3]);
        }
        _ => {
            p.push(254);
            p.extend(n.to_le_bytes())
        }
    }
}
fn text(p: &mut Vec<u8>, s: &str) {
    len(p, s.len() as u64);
    p.extend(s.as_bytes());
}
pub fn ok(affected: u64, id: u64, status: u16) -> Vec<u8> {
    let mut p = vec![0];
    len(&mut p, affected);
    len(&mut p, id);
    p.extend(status.to_le_bytes());
    p.extend([0; 2]);
    p
}
pub fn eof(status: u16) -> Vec<u8> {
    let mut p = vec![254, 0, 0];
    p.extend(status.to_le_bytes());
    p
}
// With CLIENT_DEPRECATE_EOF an OK with header 0xfe ends the result.
// Unlike the five-byte EOF it carries two length-coded zeros before status.
pub fn terminator(status: u16, warnings: u16, deprecate_eof: bool) -> Vec<u8> {
    let mut p = eof(status);
    if deprecate_eof {
        p.extend(warnings.to_le_bytes());
    } else {
        p[1..3].copy_from_slice(&warnings.to_le_bytes());
    }
    p
}
pub fn error(s: &str) -> Vec<u8> {
    let mut fields = s.splitn(3, ' ');
    let code = fields.next().and_then(|n| n.parse::<u16>().ok());
    let state = fields.next().unwrap_or("");
    let (n, state, msg) = if let Some(n) = code.filter(|_| state.len() == 5) {
        (n, state, fields.next().unwrap_or(s))
    } else {
        (1064, "42000", s)
    };
    let mut p = vec![255];
    p.extend(n.to_le_bytes());
    p.push(b'#');
    p.extend(state.as_bytes());
    p.extend(msg.as_bytes());
    p
}
pub fn column(name: &str, ty: u8) -> Vec<u8> {
    field_packet(name, ty, false, &Value::Null)
}
pub fn field_packet(name: &str, ty: u8, bytes: bool, f: &Value) -> Vec<u8> {
    let mut p = vec![];
    let label = |key: &str| f[key].as_str().unwrap_or("");
    for s in [
        "def",
        label("db"),
        label("table"),
        label("orgTable"),
        name,
        label("orgName"),
    ] {
        text(&mut p, s)
    }
    p.push(12);
    let cs = f["charset"]
        .as_u64()
        .unwrap_or(if ty == 253 && !bytes { 45 } else { 63 });
    p.extend((cs as u16).to_le_bytes());
    p.extend((f["length"].as_u64().unwrap_or(65535) as u32).to_le_bytes());
    p.push(ty);
    p.extend((f["flags"].as_u64().unwrap_or(if bytes { 128 } else { 0 }) as u16).to_le_bytes());
    p.extend([f["decimals"].as_u64().unwrap_or(0) as u8, 0, 0]);
    p
}
pub fn encode(
    v: Value,
    binary: bool,
    status: u16,
    warnings: u16,
    deprecate_eof: bool,
) -> Result<Packets> {
    let Some(rows) = v["rows"].as_array() else {
        let mut packet = ok(
            v["affectedRows"].as_u64().unwrap_or(0),
            v["insertId"].as_u64().unwrap_or(0),
            status,
        );
        let end = packet.len();
        packet[end - 2..].copy_from_slice(&warnings.to_le_bytes());
        return Ok(vec![packet]);
    };
    let names: Vec<&str> = if let Some(cols) = v["columns"].as_array() {
        cols.iter().filter_map(Value::as_str).collect()
    } else {
        rows.first()
            .and_then(Value::as_object)
            .map(|o| o.keys().map(String::as_str).collect())
            .unwrap_or_default()
    };
    if names.is_empty() {
        return Ok(vec![ok(0, 0, status)]);
    }
    let mut h = vec![];
    len(&mut h, names.len() as u64);
    let mut packets = vec![h];
    let mut types = vec![];
    for (i, name) in names.iter().enumerate() {
        let mut ty = 6;
        for r in rows {
            let val = if r.is_array() { &r[i] } else { &r[*name] };
            if val.is_null() {
                continue;
            }
            let t = if val.is_i64() {
                8
            } else if val.is_number() {
                5
            } else if val.is_array() || val.is_object() {
                245
            } else {
                253
            };
            ty = if ty == 6 || ty == t { t } else { 253 };
        }
        if ty == 6 {
            ty = 253
        }
        if let Some(code @ (7 | 10 | 12)) = v["column_types"][i].as_u64() {
            ty = code as u8;
        }
        let f = &v["fields"][i];
        if let Some(code) = f["type"].as_u64() {
            ty = code as u8
        }
        types.push(ty);
        let bytes = f["bytes"] == true
            || v["binary_fields"]
                .as_array()
                .is_some_and(|fields| fields.iter().any(|f| f.as_str() == Some(*name)));
        packets.push(field_packet(name, ty, bytes, f));
    }
    // MySQL marks only the metadata EOF of the binary OUT parameter row.
    let metadata_status = if v["out_parameters"] == true {
        status | 0x1000 | 8
    } else {
        status
    };
    if !deprecate_eof {
        packets.push(eof(metadata_status));
    }
    let mut byte_cells = v["byte_cells"].as_array().into_iter().flatten().peekable();
    for (row_index, r) in rows.iter().enumerate() {
        let mut p = if binary {
            vec![0; 1 + (names.len() + 2).div_ceil(8)]
        } else {
            vec![]
        };
        for (i, name) in names.iter().enumerate() {
            let val = if r.is_array() { &r[i] } else { &r[*name] };
            if val.is_null() {
                if binary {
                    p[1 + (i + 2) / 8] |= 1 << ((i + 2) % 8)
                } else {
                    p.push(251)
                }
            } else if byte_cells
                .peek()
                .is_some_and(|cell| cell[0] == row_index && cell[1] == i)
            {
                byte_cells.next();
                let bytes = mylite::unpack_bytes(val.as_str().ok_or("invalid byte string")?)?;
                len(&mut p, bytes.len() as u64);
                p.extend_from_slice(&bytes);
            } else if types[i] == 16 {
                let bits = v["fields"][i]["length"]
                    .as_u64()
                    .ok_or("missing bit width")?;
                let width = bits.div_ceil(8) as usize;
                let n = val
                    .as_u64()
                    .or_else(|| val.as_str()?.parse().ok())
                    .ok_or("invalid BIT")?;
                p.push(width as u8);
                p.extend_from_slice(&n.to_be_bytes()[8 - width..]);
            } else if types[i] == 254 && v["fields"][i]["charset"] == 63 {
                let width = v["fields"][i]["length"]
                    .as_u64()
                    .ok_or("missing binary width")?;
                let bytes = val.as_str().ok_or("invalid BINARY")?.as_bytes();
                let pad = (width as usize)
                    .checked_sub(bytes.len())
                    .ok_or("invalid binary width")?;
                len(&mut p, width);
                p.extend_from_slice(bytes);
                p.resize(p.len() + pad, 0);
            } else if binary && types[i] == 11 {
                binary_time(&mut p, val.as_str().ok_or("invalid TIME")?)?;
            } else if binary && matches!(types[i], 7 | 10 | 12) {
                binary_date(&mut p, val.as_str().ok_or("invalid date")?)?;
            } else if binary && matches!(types[i], 1 | 2 | 3 | 8 | 9 | 13) {
                let n = val
                    .as_i64()
                    .map(|n| n as u64)
                    .or_else(|| val.as_u64())
                    .or_else(|| {
                        let s = val.as_str()?;
                        s.parse::<u64>()
                            .ok()
                            .or_else(|| s.parse::<i64>().ok().map(|n| n as u64))
                    })
                    .ok_or("invalid integer")?;
                let size = match types[i] {
                    1 => 1,
                    2 | 13 => 2,
                    8 => 8,
                    _ => 4,
                };
                p.extend_from_slice(&n.to_le_bytes()[..size]);
            } else if binary && types[i] == 4 {
                p.extend((val.as_f64().ok_or("invalid float")? as f32).to_le_bytes());
            } else if binary && types[i] == 5 {
                p.extend(val.as_f64().ok_or("invalid double")?.to_le_bytes())
            } else if let Some(s) = val.as_str() {
                text(&mut p, s)
            } else {
                text(&mut p, &val.to_string())
            }
        }
        packets.push(p);
    }
    packets.push(terminator(
        if deprecate_eof {
            metadata_status
        } else {
            status
        },
        warnings,
        deprecate_eof,
    ));
    Ok(packets)
}

// MySQL TIME stores the sign separately, with whole days before the clock.
fn binary_time(out: &mut Vec<u8>, value: &str) -> Result<()> {
    let unsigned = value.strip_prefix('-').unwrap_or(value);
    let (clock, frac) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let mut fields = clock.split(':');
    let mut next = || {
        fields
            .next()
            .ok_or("missing time component")?
            .parse::<u32>()
            .map_err(|_| "invalid time component")
    };
    let (h, m, s) = (next()?, next()?, next()?);
    if fields.next().is_some()
        || h > 838
        || m > 59
        || s > 59
        || frac.len() > 6
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("invalid TIME".into());
    }
    let micros = format!("{frac:0<6}")
        .parse::<u32>()
        .map_err(|_| "invalid microseconds")?;
    if h + m + s + micros == 0 {
        out.push(0);
        return Ok(());
    }
    out.push(if micros == 0 { 8 } else { 12 });
    out.push(u8::from(value.starts_with('-')));
    out.extend((h / 24).to_le_bytes());
    out.extend([(h % 24) as u8, m as u8, s as u8]);
    if micros != 0 {
        out.extend(micros.to_le_bytes())
    }
    Ok(())
}

fn binary_date(out: &mut Vec<u8>, value: &str) -> Result<()> {
    let (main, fraction) = value.split_once('.').unwrap_or((value, ""));
    let mut parts = main.split(['-', ':', ' ']);
    let year: u16 = parts
        .next()
        .ok_or("missing year")?
        .parse()
        .map_err(|_| "invalid year")?;
    let fields = parts
        .map(|s| s.parse::<u8>().map_err(|_| "invalid date".to_owned()))
        .collect::<Result<Vec<_>>>()?;
    if !matches!(fields.len(), 2 | 5) || fraction.len() > 6 {
        return Err("invalid date".into());
    }
    let micros: u32 = format!("{fraction:0<6}")
        .parse()
        .map_err(|_| "invalid microseconds")?;
    // Binary temporal lengths depend on the value, even when a column
    // declares fractional precision. Midnight has just the date component.
    let length = if micros != 0 {
        11
    } else if fields[2..].iter().any(|n| *n != 0) {
        7
    } else if year != 0 || fields[..2] != [0, 0] {
        4
    } else {
        0
    };
    out.push(length);
    if length != 0 {
        out.extend(year.to_le_bytes());
        out.extend_from_slice(&fields[..2]);
    }
    if length >= 7 {
        out.extend_from_slice(&fields[2..]);
    }
    if length == 11 {
        out.extend(micros.to_le_bytes());
    }
    Ok(())
}

#[cfg(test)]
mod framing_tests {
    use super::*;

    #[test]
    fn login_challenges_round_trip_through_ascii_clients() {
        for _ in 0..32 {
            let challenge = crate::new_salt().unwrap();
            assert!(challenge
                .iter()
                .all(|b| b.is_ascii() && *b != 0 && *b != b'$'));
        }
    }

    #[test]
    fn result_terminators_follow_negotiated_capabilities() {
        for binary in [true, false] {
            let data = serde_json::json!({"columns":["v"],"rows":[[1]]});
            let legacy = encode(data.clone(), binary, 10, 3, false).unwrap();
            let modern = encode(data, binary, 10, 3, true).unwrap();
            assert_eq!(legacy.len(), 5);
            assert_eq!(modern.len(), 4);
            assert_eq!(legacy[2], [254, 0, 0, 10, 0]);
            assert_eq!(modern[2], legacy[3]);
            assert_eq!(legacy[4], [254, 3, 0, 10, 0]);
            assert_eq!(modern[3], [254, 0, 0, 10, 0, 3, 0]);
        }
    }

    #[test]
    fn exact_multiple_terminates_and_wraps_sequence() {
        let payload = vec![0x42; FRAME_MAX];
        let mut wire = Vec::new();
        assert_eq!(write_packet(&mut wire, 255, &payload).unwrap(), 0);
        assert_eq!(&wire[..4], &[255, 255, 255, 255]);
        assert_eq!(&wire[4 + FRAME_MAX..], &[0; 4]);
        let (seq, result) = read_packet(&mut &wire[..]).unwrap();
        assert_eq!(seq, 0);
        assert!(result == payload);
        *wire.last_mut().unwrap() = 1;
        assert_eq!(
            read_packet(&mut &wire[..]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn time_round_trip() {
        for value in [
            "00:00:00",
            "-25:02:03.123456",
            "838:59:59",
            "-00:00:00.000001",
        ] {
            let mut bytes = vec![];
            binary_time(&mut bytes, value).unwrap();
            let mut input = Reader(&bytes);
            assert_eq!(input.param(11).unwrap(), json!(value));
            assert!(input.0.is_empty());
        }
        for packet in [
            &[3, 1, 2, 3][..],
            &[8, 0, 0, 0, 0, 0, 24, 0, 0],
            &[12, 0, 0, 0, 0, 0, 0, 0, 0],
        ] {
            assert!(Reader(packet).param(11).is_err());
        }
    }
    #[test]
    fn truncated_packet_is_an_error() {
        assert_eq!(
            read_packet(&mut &[2, 0, 0, 0, 1][..]).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
