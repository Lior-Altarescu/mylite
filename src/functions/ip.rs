use super::*;
use std::net::{Ipv4Addr, Ipv6Addr};

// INET_ATON accepts short forms and places the final octet at the
// least-significant end. IS_IPV4 and INET6_ATON require four octets.
fn ipv4(text: &str, short: bool) -> Option<Ipv4Addr> {
    if text.is_empty() || text.ends_with('.') {
        return None;
    }
    let mut octets = [0; 4];
    let mut parts = text.split('.').peekable();
    let mut i = 0;
    while let Some(part) = parts.next() {
        if i >= 4
            || !part.bytes().all(|b| b.is_ascii_digit())
            || (!short && (part.is_empty() || part.len() > 3))
        {
            return None;
        }
        let slot = if parts.peek().is_none() { 3 } else { i };
        octets[slot] = if part.is_empty() {
            0
        } else {
            part.parse().ok()?
        };
        i += 1;
    }
    (short || i == 4).then(|| Ipv4Addr::from(octets))
}

fn ipv6(text: &str) -> Option<Ipv6Addr> {
    if text.contains('.') {
        let (prefix, tail) = text.rsplit_once(':')?;
        return format!("{prefix}:{}", ipv4(tail, false)?).parse().ok();
    }
    text.parse().ok()
}

fn render(addr: Ipv6Addr) -> String {
    let parts = addr.segments();
    if parts[..6] == [0; 6] && parts[6] != 0 {
        return format!("::{}", Ipv4Addr::from(u128::from(addr) as u32));
    }
    let text = addr.to_string();
    // MySQL also compresses isolated zero groups.
    if !text.contains("::") {
        if let Some(i) = parts.iter().position(|&n| n == 0) {
            let join = |slice: &[u16]| {
                slice
                    .iter()
                    .map(|n| format!("{n:x}"))
                    .collect::<Vec<_>>()
                    .join(":")
            };
            return format!("{}::{}", join(&parts[..i]), join(&parts[i + 1..]));
        }
    }
    text
}

pub(super) fn eval(name: &str, a: &[Cell]) -> Result<Cell> {
    if a[0] == Null {
        return Ok(Null);
    }
    let bytes = source_bytes(&a[0]);
    let text = std::str::from_utf8(&bytes).unwrap_or("");
    let v6 = || {
        <[u8; 16]>::try_from(bytes.as_slice())
            .ok()
            .map(Ipv6Addr::from)
    };
    let output = match name {
        "INET_ATON" => ipv4(text, true).map_or(Null, |ip| Num(u32::from(ip) as i64)),
        "INET_NTOA" => u32::try_from(if matches!(a[0], Text(_) | Collated(_) | Bytes(_)) {
            binary::integer_bytes(&bytes)
        } else {
            mask(&a[0])?
        })
        .map_or(Null, |n| Text(Ipv4Addr::from(n).to_string())),
        "INET6_ATON" => {
            if let Some(ip) = ipv4(text, false) {
                Bytes(ip.octets().to_vec())
            } else {
                ipv6(text).map_or(Null, |ip| Bytes(ip.octets().to_vec()))
            }
        }
        "INET6_NTOA" if !matches!(a[0], Bytes(_)) => Null,
        "INET6_NTOA" => match <[u8; 4]>::try_from(bytes.as_slice()) {
            Ok(ip) => Text(Ipv4Addr::from(ip).to_string()),
            Err(_) => v6().map_or(Null, |ip| Text(render(ip))),
        },
        "IS_IPV4" => Num(ipv4(text, false).is_some() as i64),
        "IS_IPV6" => Num(ipv6(text).is_some() as i64),
        "IS_IPV4_MAPPED" => Num(v6().is_some_and(|ip| ip.to_ipv4_mapped().is_some()) as i64),
        "IS_IPV4_COMPAT" => {
            Num(v6().is_some_and(|ip| (2..=u32::MAX as u128).contains(&u128::from(ip))) as i64)
        }
        _ => unreachable!(),
    };
    if output == Null {
        let kind = if name == "INET_NTOA" {
            "integer"
        } else {
            "string"
        };
        let value = match &a[0] {
            Bytes(_) => format!("0x{}", binary::hex(&bytes)),
            Text(_) | Collated(_) => format!("'{text}'"),
            Num(n) if *n < 0 => format!("-({})", n.unsigned_abs()),
            _ => text.to_owned(),
        };
        diagnostics::expression_warning(
            1411,
            format!(
                "Incorrect {kind} value: '{value}' for function {}",
                name.to_ascii_lowercase()
            ),
        );
    }
    Ok(output)
}
