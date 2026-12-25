use super::*;

// MySQL accepts 32 hex digits, the canonical dashed form, or that dashed
// form in braces. The syntax check does not constrain version or variant.
fn parse(mut s: &[u8]) -> Option<Vec<u8>> {
    if s.len() == 38 && s[0] == b'{' && s[37] == b'}' {
        s = &s[1..37];
    }
    if !matches!(s.len(), 32 | 36) {
        return None;
    }
    let mut hex = String::with_capacity(32);
    for (i, &b) in s.iter().enumerate() {
        if s.len() == 36 && matches!(i, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return None;
            }
        } else if b.is_ascii_hexdigit() {
            hex.push(char::from(b));
        } else {
            return None;
        }
    }
    binary::unhex(&hex)
}

pub(super) fn eval(name: &str, args: &[Cell]) -> Result<Cell> {
    if name == "UUID" {
        return generate();
    }
    if name == "UUID_SHORT" {
        return Ok(Unsigned(short()));
    }
    if args[0] == Null {
        return Ok(Null);
    }
    let input = source_bytes(&args[0]);
    let invalid = || {
        let mut preview = String::new();
        for &b in input.iter().take(64) {
            if b.is_ascii_graphic() || b == b' ' {
                preview.push(b as char);
            } else {
                preview.push_str(&format!("\\x{b:02X}"));
            }
        }
        format!(
            "1411 HY000 Incorrect string value: '{preview}' for function {}",
            name.to_ascii_lowercase()
        )
    };
    let swap = match args.get(1) {
        None | Some(Null) => false,
        Some(v) => mask(v)? != 0,
    };
    match name {
        "IS_UUID" => Ok(Num(i64::from(parse(&input).is_some()))),
        "UUID_TO_BIN" => {
            let mut bytes = parse(&input).ok_or_else(invalid)?;
            if swap {
                // time-low, mid, high -> high, mid, low
                bytes[..8].rotate_left(4);
                bytes[..4].rotate_left(2);
            }
            Ok(Bytes(bytes))
        }
        "BIN_TO_UUID" => {
            if input.len() != 16 {
                return Err(invalid());
            }
            let mut bytes = input;
            if swap {
                bytes[..4].rotate_left(2);
                bytes[..8].rotate_left(4);
            }
            let hex = binary::hex(&bytes).to_ascii_lowercase();
            Ok(Text(format!(
                "{}-{}-{}-{}-{}",
                &hex[..8],
                &hex[8..12],
                &hex[12..16],
                &hex[16..20],
                &hex[20..]
            )))
        }
        _ => unreachable!(),
    }
}

thread_local! {
    static SERVER_ID: std::cell::Cell<u8> = const { std::cell::Cell::new(1) };
}

pub(crate) fn set_server(id: Option<Cell>) {
    SERVER_ID.set(match id {
        Some(Num(n)) => n as u8,
        _ => 1,
    });
}

use std::sync::{
    atomic::{AtomicU64, Ordering},
    OnceLock,
};

// Share the low bits across sessions and forks in this runtime.
fn short() -> u64 {
    static NEXT: OnceLock<AtomicU64> = OnceLock::new();
    let counter =
        NEXT.get_or_init(|| AtomicU64::new((temporal::wall_millis() as u64 / 1000) << 24));
    (u64::from(SERVER_ID.get()) << 56)
        | (counter.fetch_add(1, Ordering::Relaxed) & 0x00ff_ffff_ffff_ffff)
}

fn identity() -> Result<u64> {
    static ID: OnceLock<u64> = OnceLock::new();
    if let Some(id) = ID.get() {
        return Ok(*id);
    }
    let mut bytes = [0; 8];
    #[cfg(not(target_arch = "wasm32"))]
    getrandom::fill(&mut bytes).map_err(|_| "UUID entropy unavailable".to_string())?;
    #[cfg(target_arch = "wasm32")]
    {
        #[wasm_bindgen]
        extern "C" {
            #[wasm_bindgen(js_namespace=Math,js_name=random)]
            fn random_byte_source() -> f64;
        }
        for b in &mut bytes {
            *b = (random_byte_source() * 256.0) as u8;
        }
    }
    // RFC variant and multicast bit for a randomly assigned node.
    bytes[0] = (bytes[0] & 0x3f) | 0x80;
    bytes[2] |= 1;
    Ok(*ID.get_or_init(|| u64::from_be_bytes(bytes)))
}

fn generate() -> Result<Cell> {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let id = identity()?;
    // 100 ns intervals since 1582-10-15. Advance through repeated clock
    // readings and backwards jumps without reusing a timestamp.
    let now = temporal::wall_millis() as u64 * 10_000 + 0x01b2_1dd2_1381_4000;
    let mut prev = LAST.load(Ordering::Relaxed);
    let ticks = loop {
        let next = now.max(prev + 1);
        match LAST.compare_exchange_weak(prev, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break next,
            Err(current) => prev = current,
        }
    };
    Ok(Text(format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        ticks as u32,
        (ticks >> 32) as u16,
        ((ticks >> 48) as u16 & 0xfff) | 0x1000,
        id >> 48,
        id & 0xffff_ffff_ffff
    )))
}
