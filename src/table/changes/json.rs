// MySQL binary JSON. Use the large container layout for uniform 32-bit offsets.
// Offsets are relative to the count field, excluding the type byte.
use serde_json::Value;

pub(super) fn write(out: &mut Vec<u8>, text: &str) -> Option<()> {
    let value: Value = serde_json::from_str(text).ok()?;
    let start = out.len();
    out.extend([0; 5]);
    out[start + 4] = payload(out, &value)?;
    let len = u32::try_from(out.len() - start - 4).ok()?;
    out[start..start + 4].copy_from_slice(&len.to_le_bytes());
    Some(())
}

fn payload(out: &mut Vec<u8>, value: &Value) -> Option<u8> {
    match value {
        Value::Null | Value::Bool(_) => {
            out.push(match value.as_bool() {
                None => 0,
                Some(true) => 1,
                Some(false) => 2,
            });
            Some(4)
        }
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if let Ok(short) = i32::try_from(i) {
                    out.extend(short.to_le_bytes());
                    return Some(7);
                }
                out.extend(i.to_le_bytes());
                Some(9)
            } else if let Some(i) = n.as_u64() {
                out.extend(i.to_le_bytes());
                Some(10)
            } else {
                out.extend(n.as_f64()?.to_le_bytes());
                Some(11)
            }
        }
        Value::String(s) => {
            let mut len = u32::try_from(s.len()).ok()?;
            while len >= 128 {
                out.push((len as u8) | 128);
                len >>= 7;
            }
            out.push(len as u8);
            out.extend(s.as_bytes());
            Some(12)
        }
        Value::Array(items) => {
            container(out, items.len(), &[], items.iter())?;
            Some(3)
        }
        Value::Object(map) => {
            // MySQL looks up keys by length and then by byte order.
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_unstable_by_key(|(k, _)| (k.len(), k.as_bytes()));
            container(
                out,
                entries.len(),
                &entries,
                entries.iter().map(|(_, v)| *v),
            )?;
            Some(1)
        }
    }
}

fn container<'a>(
    out: &mut Vec<u8>,
    count: usize,
    keys: &[(&String, &Value)],
    values: impl Iterator<Item = &'a Value>,
) -> Option<()> {
    let start = out.len();
    out.extend(u32::try_from(count).ok()?.to_le_bytes());
    out.extend([0; 4]);
    let mut offset = 8 + keys.len() * 6 + count * 5;
    for (key, _) in keys {
        out.extend(u32::try_from(offset).ok()?.to_le_bytes());
        out.extend(u16::try_from(key.len()).ok()?.to_le_bytes());
        offset += key.len();
    }
    let mut slot = out.len();
    out.resize(slot + count * 5, 0);
    for (key, _) in keys {
        out.extend(key.as_bytes());
    }
    for value in values {
        let pos = out.len();
        let ty = payload(out, value)?;
        out[slot] = ty;
        if matches!(ty, 4 | 7) {
            out.copy_within(pos.., slot + 1);
            out.truncate(pos);
        } else {
            let offset = u32::try_from(pos - start).ok()?;
            out[slot + 1..slot + 5].copy_from_slice(&offset.to_le_bytes());
        }
        slot += 5;
    }
    let size = u32::try_from(out.len() - start).ok()?;
    out[start + 4..start + 8].copy_from_slice(&size.to_le_bytes());
    Some(())
}
