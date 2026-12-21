use super::*;
pub fn write_packet(w: &mut impl Write, seq: u8, p: &[u8]) -> io::Result<()> {
    if p.len() >= 0xffffff {
        return Err(io::Error::other("packet too large"));
    }
    let mut h = (p.len() as u32).to_le_bytes();
    h[3] = seq;
    w.write_all(&h)?;
    w.write_all(p)
}
pub fn greeting(version: &str, id: u32, salt: &[u8]) -> Vec<u8> {
    // Protocol 4.1, UTF-8, one database, secure connection, plugin auth.
    let caps = 1u32 | 2 | 4 | 8 | 512 | 8192 | 32768 | 524288;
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
                json!(Reader(self.take(len as usize)?).text()?)
            }
            _ => return Err("unsupported binary parameter type".into()),
        })
    }
}
fn len(p: &mut Vec<u8>, n: u64) {
    match n {
        0..=250 => p.push(n as u8),
        251..=65535 => {
            p.push(252);
            p.extend((n as u16).to_le_bytes())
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
    column_flags(name, ty, false)
}
fn column_flags(name: &str, ty: u8, bytes: bool) -> Vec<u8> {
    let mut p = vec![];
    for s in ["def", "", "", "", name, ""] {
        text(&mut p, s)
    }
    p.push(12);
    p.extend([if ty == 253 && !bytes { 45 } else { 63 }, 0]);
    p.extend(65535u32.to_le_bytes());
    p.extend([ty, if bytes { 128 } else { 0 }, 0, 0, 0, 0]);
    p
}
pub fn encode(v: Value, binary: bool, status: u16, warnings: u16) -> Result<Packets> {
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
        types.push(ty);
        let bytes = v["binary_fields"]
            .as_array()
            .is_some_and(|fields| fields.iter().any(|f| f.as_str() == Some(*name)));
        packets.push(column_flags(name, ty, bytes));
    }
    packets.push(eof(status));
    for r in rows {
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
            } else if binary && matches!(types[i], 7 | 10 | 12) {
                binary_date(&mut p, val.as_str().ok_or("invalid date")?)?;
            } else if binary && types[i] == 8 {
                p.extend(val.as_i64().ok_or("invalid integer")?.to_le_bytes())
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
    packets.push(eof(status));
    Ok(packets)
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
    out.push(if !fraction.is_empty() {
        11
    } else if fields.len() == 2 {
        4
    } else {
        7
    });
    out.extend(year.to_le_bytes());
    out.extend(fields);
    if !fraction.is_empty() {
        let micros: u32 = format!("{fraction:0<6}")
            .parse()
            .map_err(|_| "invalid microseconds")?;
        out.extend(micros.to_le_bytes());
    }
    Ok(())
}
