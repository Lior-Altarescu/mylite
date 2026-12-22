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
    let caps = 1u32 | 2 | 4 | 8 | 512 | 8192 | 32768 | 524288 | 65536 | 131072;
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
// COM_STMT_SEND_LONG_DATA has no response. Report invalid parameter numbers
// and oversized buffers on execute, and retain bytes across lock wait retries.
#[derive(Default)]
pub struct LongData {
    values: HashMap<u32, HashMap<usize, Vec<u8>>>,
    errors: HashMap<u32, &'static str>,
    size: usize,
}
impl LongData {
    pub fn append(&mut self, id: u32, count: usize, index: usize, bytes: &[u8]) {
        if self.errors.contains_key(&id) {
            return;
        }
        if index >= count {
            self.errors.insert(id, "1210 HY000 Incorrect arguments to COM_STMT_SEND_LONG_DATA");
        } else if bytes.len() > 8 * 1024 * 1024 - self.size {
            self.errors.insert(id, "1153 08S01 Long data exceeds session buffer limit");
        } else {
            self.values.entry(id).or_default().entry(index).or_default().extend_from_slice(bytes);
            self.size += bytes.len();
        }
    }
    pub fn clear(&mut self, id: u32) {
        self.errors.remove(&id);
        if let Some(params) = self.values.remove(&id) {
            self.size -= params.values().map(Vec::len).sum::<usize>();
        }
    }
    pub fn bind(&self, id: u32, input: &mut Reader, count: usize, types: &mut Vec<u16>) -> Result<Vec<Value>> {
        if let Some(e) = self.errors.get(&id) {
            return Err((*e).into());
        }
        input.bind_chunks(count, types, self.values.get(&id))
            .map_err(|_| "1210 HY000 Incorrect arguments to COM_STMT_EXECUTE".into())
    }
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
    // Keep the previous type vector until the entire execute packet is valid.
    #[cfg(test)]
    fn bind(&mut self, n: usize, cached: &mut Vec<u16>) -> Result<Vec<Value>> {
        self.bind_chunks(n, cached, None)
    }
    fn bind_chunks(&mut self, n: usize, cached: &mut Vec<u16>, chunks: Option<&HashMap<usize, Vec<u8>>>) -> Result<Vec<Value>> {
        let nulls = self.take(n.div_ceil(8))?;
        let fresh = if n == 0 {
            None
        } else {
            match self.number(1)? {
                0 => None,
                1 => Some(
                    (0..n)
                        .map(|_| self.number(2).map(|x| x as u16))
                        .collect::<Result<Vec<_>>>()?,
                ),
                _ => return Err("invalid parameter flag".into()),
            }
        };
        let types = fresh.as_ref().unwrap_or(cached);
        if types.len() != n {
            return Err("missing parameter types".into());
        }
        let mut args = Vec::with_capacity(n);
        for (i, &ty) in types.iter().enumerate() {
            args.push(if let Some(data) = chunks.and_then(|params| params.get(&i)) {
                if !matches!(ty & 255, 15 | 245 | 249..=254) {
                    return Err("expected string type for long data".into());
                }
                json!(Reader(data).text()?)
            } else if nulls[i / 8] & (1 << (i % 8)) != 0 {
                Value::Null
            } else {
                self.param(ty)?
            });
        }
        if !self.0.is_empty() {
            return Err("trailing parameter bytes".into());
        }
        if let Some(types) = fresh {
            *cached = types;
        }
        Ok(args)
    }
    fn fraction(&mut self) -> Result<String> {
        let micros = self.number(4)?;
        if micros > 999_999 {
            return Err("invalid microseconds".into());
        }
        Ok(format!(".{micros:06}"))
    }
    fn param(&mut self, ty: u16) -> Result<Value> {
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
            4 | 5 => {
                let n = if kind == 4 {
                    f32::from_bits(self.number(4)? as u32) as f64
                } else {
                    f64::from_bits(self.number(8)?)
                };
                if !n.is_finite() {
                    return Err("non-finite parameter".into());
                }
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
                    return Err("invalid TIME length".into());
                }
                let sign = match self.number(1)? {
                    0 => "",
                    1 => "-",
                    _ => return Err("invalid TIME sign".into()),
                };
                let days = self.number(4)?;
                let hour = self.number(1)?;
                let minute = self.number(1)?;
                let second = self.number(1)?;
                let hours = days * 24 + hour;
                if hour > 23 || hours > 838 || minute > 59 || second > 59 {
                    return Err("invalid TIME component".into());
                }
                let mut value = format!("{sign}{hours:02}:{minute:02}:{second:02}");
                if len == 12 {
                    value += &self.fraction()?;
                }
                json!(value)
            }
            10 | 12 | 7 => {
                let len = self.number(1)? as usize;
                if len == 0 {
                    return Ok(json!(if kind == 10 {
                        "0000-00-00"
                    } else {
                        "0000-00-00 00:00:00"
                    }));
                }
                if !matches!(len, 4 | 7 | 11) {
                    return Err("invalid temporal length".into());
                }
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
                    s += &d.fraction()?;
                }
                json!(s)
            }
            0 | 15 | 245 | 246 | 249..=254 => {
                let len = match self.number(1)? {
                    251 | 255 => return Err("invalid parameter length".into()),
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
    column_flags(name, ty, false, &Value::Null)
}
pub fn column_flags(name: &str, ty: u8, bytes: bool, meta: &Value) -> Vec<u8> {
    let mut p = vec![];
    for s in ["def", "", "", "", name, ""] {
        text(&mut p, s)
    }
    p.push(12);
    p.extend([if ty == 253 && !bytes { 45 } else { 63 }, 0]);
    let length = meta["length"].as_u64().unwrap_or(65535) as u32;
    let decimals = meta["decimals"].as_u64().unwrap_or(0) as u8;
    let mut flags = if bytes { 128 } else { 0 };
    if meta["unsigned"] == true { flags |= 32; }
    p.extend(length.to_le_bytes());
    p.extend([ty, flags, 0, decimals, 0, 0]);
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
        if let Some(code @ (1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 12 | 246)) = v["column_types"][i].as_u64() {
            ty = code as u8;
        }
        types.push(ty);
        let bytes = v["binary_fields"]
            .as_array()
            .is_some_and(|fields| fields.iter().any(|f| f.as_str() == Some(*name)));
        packets.push(column_flags(name, ty, bytes, &v["column_metadata"][i]));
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
            } else if binary && matches!(types[i], 1 | 2 | 3 | 8 | 9) {
                binary_integer(&mut p, val, types[i], v["column_metadata"][i]["unsigned"] == true)?;
            } else if binary && types[i] == 4 {
                let n = val.as_f64().ok_or("invalid float")? as f32;
                if !n.is_finite() { return Err("1264 22003 float overflow".into()); }
                p.extend(n.to_le_bytes())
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
    let mut end = eof(status);
    end[1..3].copy_from_slice(&warnings.to_le_bytes());
    packets.push(end);
    Ok(packets)
}

// Values beyond the exact JavaScript integer range arrive as decimal strings.
// Parse directly to an integer and check the declared range before narrowing.
fn binary_integer(out: &mut Vec<u8>, value: &Value, ty: u8, unsigned: bool) -> Result<()> {
    let n = value.as_i64().map(i128::from)
        .or_else(|| value.as_u64().map(i128::from))
        .or_else(|| value.as_str()?.parse::<i128>().ok())
        .ok_or("invalid integer")?;
    let (bits, width) = match ty {
        1 => (8, 1), 2 => (16, 2), 9 => (24, 4), 3 => (32, 4), 8 => (64, 8),
        _ => return Err("invalid integer type".into()),
    };
    let end = 1i128 << (bits - i32::from(!unsigned));
    let start = if unsigned { 0 } else { -end };
    if !(start..end).contains(&n) {
        return Err("1264 22003 Integer out of range".into());
    }
    out.extend_from_slice(&n.to_le_bytes()[..width]);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_result_terminator_reports_query_warnings() {
        for binary in [false, true] {
            let result = json!({"columns":["s"],"rows":[["x"]]});
            let packets = encode(result, binary, 2, 1).unwrap();
            assert_eq!(packets[2], eof(2));
            assert_eq!(packets.last().unwrap(), &[254, 1, 0, 2, 0]);
        }
    }

    #[test]
    fn long_parameters_are_independent_and_consumed_only_after_execution() {
        let mut data = LongData::default();
        let mut types = vec![];
        let tea = "茶".as_bytes();
        data.append(1, 3, 1, &tea[..1]);
        data.append(2, 1, 0, b"other");
        data.append(1, 3, 1, &tea[1..]);
        data.append(1, 3, 2, b"");
        for _ in 0..2 {
            let mut packet = Reader(&[0, 1, 1, 0, 253, 0, 252, 0, 42]);
            assert_eq!(data.bind(1, &mut packet, 3, &mut types).unwrap(), [json!(42), json!("茶"), json!("")]);
        }
        data.clear(1);
        assert_eq!(data.size, 5);
        assert_eq!(data.bind(2, &mut Reader(&[0, 1, 253, 0]), 1, &mut types).unwrap(), [json!("other")]);
        data.append(2, 1, 1, b"invalid");
        assert!(data.bind(2, &mut Reader(&[0, 0]), 1, &mut types).unwrap_err().starts_with("1210"));
        data.clear(2);
        assert_eq!(data.size, 0);
        assert_eq!(data.bind(2, &mut Reader(&[0, 0, 1, 97]), 1, &mut types).unwrap(), [json!("a")]);
    }

    #[test]
    fn bind_reuses_types_only_after_success() {
        let mut types = vec![];
        assert!(Reader(&[0, 0]).bind(1, &mut types).is_err());
        let args = Reader(&[0, 1, 1, 0, 255]).bind(1, &mut types).unwrap();
        assert_eq!(args, [json!(-1)]);
        for packet in [&[0, 1, 253, 0, 3, 65][..], &[0, 1, 1, 128, 1, 2], &[0, 2]] {
            assert!(Reader(packet).bind(1, &mut types).is_err());
            assert_eq!(types, [1]);
        }
        assert_eq!(Reader(&[0, 0, 254]).bind(1, &mut types).unwrap(), [json!(-2)]);
        assert_eq!(Reader(&[1, 0]).bind(1, &mut types).unwrap(), [Value::Null]);
    }

    #[test]
    fn bind_temporal_lengths_and_null_bitmap() {
        let mut types = vec![10, 12, 1, 1, 1, 1, 1, 1, 1];
        let args = Reader(&[252, 1, 0, 0, 0]).bind(9, &mut types).unwrap();
        assert_eq!(args[0], "0000-00-00");
        assert_eq!(args[1], "0000-00-00 00:00:00");
        assert!(args[2..].iter().all(Value::is_null));
        assert!(Reader(&[0, 0, 5, 0, 0, 0, 0, 0]).bind(1, &mut vec![12]).is_err());
    }

    #[test]
    fn binary_time_preserves_days_sign_and_fraction() {
        let mut types = vec![11];
        let packet = [0, 0, 12, 1, 2, 0, 0, 0, 3, 4, 5, 42, 0, 0, 0];
        assert_eq!(Reader(&packet).bind(1, &mut types).unwrap(), [json!("-51:04:05.000042")]);
        let mut bad = packet;
        bad[9] = 60;
        assert!(Reader(&bad).bind(1, &mut types).is_err());
        assert_eq!(Reader(&[0, 0, 0]).bind(1, &mut types).unwrap(), [json!("00:00:00")]);
    }

    #[test]
    fn binary_integer_endpoints_and_rejected_values() {
        for (ty,bits,width) in [(1,8,1),(2,16,2),(9,24,4),(3,32,4),(8,64,8)] {
            for unsigned in [false,true] {
                let end = 1i128 << (bits - i32::from(!unsigned));
                let min = if unsigned { 0 } else { -end };
                for n in [min,min+1,0,end-2,end-1] {
                    let mut out = vec![];
                    binary_integer(&mut out,&json!(n.to_string()),ty,unsigned).unwrap();
                    assert_eq!(out.len(),width);
                    let mut restored = [if n < 0 { 255 } else { 0 };16];
                    restored[..width].copy_from_slice(&out);
                    assert_eq!(i128::from_le_bytes(restored),n);
                }
                for val in [json!((min-1).to_string()),json!(end.to_string()),json!("1.25"),json!(1.5)] {
                    let mut out = vec![17];
                    assert!(binary_integer(&mut out,&val,ty,unsigned).is_err());
                    assert_eq!(out,[17]);
                }
            }
        }
    }

    #[test]
    fn non_finite_parameters_do_not_turn_into_null() {
        for n in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(Reader(&n.to_le_bytes()).param(5).is_err());
        }
        assert!(Reader(&f32::NAN.to_le_bytes()).param(4).is_err());
    }
}
