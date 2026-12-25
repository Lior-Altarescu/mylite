// MySQL 8.4 versioned serialization for GTID_TAGGED_LOG_EVENT.
// The low run of one bits counts the additional little-endian bytes.
fn uint(out: &mut Vec<u8>, n: u64) {
    let width = (64 - n.leading_zeros() as usize).div_ceil(7).clamp(1, 9);
    if width == 9 {
        out.push(0xff);
        out.extend(n.to_le_bytes());
    } else {
        let encoded = (n << width) | ((1 << (width - 1)) - 1);
        out.extend(&encoded.to_le_bytes()[..width]);
    }
}

pub(super) fn encode(
    sid: &[u8],
    tag: &str,
    seq: u64,
    statement: bool,
    xid: u64,
    now: u64,
    version: u32,
    other_bytes: usize,
) -> Vec<u8> {
    // Size and transaction length include their own variable-width encodings.
    // Start at the minimum size and grow until both fields are stable.
    let mut size = 0;
    loop {
        let mut out = Vec::with_capacity(128);
        uint(&mut out, 1);
        uint(&mut out, size);
        uint(&mut out, 0); // no unknown mandatory fields
        uint(&mut out, 0);
        uint(&mut out, u64::from(statement));
        uint(&mut out, 1);
        for &b in sid {
            uint(&mut out, b.into());
        }
        uint(&mut out, 2);
        uint(&mut out, seq * 2); // positive signed values use zigzag encoding
        uint(&mut out, 3);
        uint(&mut out, tag.len() as u64);
        out.extend(tag.as_bytes());
        for (field, value) in [
            (4, (xid - 1) * 2),
            (5, xid * 2),
            (6, now),
            (8, other_bytes as u64 + size),
            (9, version as u64),
        ] {
            uint(&mut out, field);
            uint(&mut out, value);
        }
        if out.len() as u64 == size {
            return out;
        }
        size = out.len() as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_mysql_8_4_10_row_group_header() {
        let sid = 0xf9a091e0ffe511f19ad06a7b40ce86a4u128.to_be_bytes();
        let header = encode(&sid, "fixture", 1, false, 1, 0x06636864a95f47, 80410, 216);
        let fixture = [
            0x2, 0x82, 0x0, 0x0, 0x0, 0x2, 0xe5, 0x3, 0x81, 0x2, 0x45, 0x2, 0x81, 0x3, 0xfd, 0x3,
            0x95, 0x3, 0x22, 0xc5, 0x3, 0x69, 0x2, 0x41, 0x3, 0xd4, 0xf6, 0x80, 0x39, 0x3, 0x19,
            0x2, 0x91, 0x2, 0x4, 0x4, 0x6, 0xe, 0x66, 0x69, 0x78, 0x74, 0x75, 0x72, 0x65, 0x8, 0x0,
            0xa, 0x4, 0xc, 0x7f, 0x47, 0x5f, 0xa9, 0x64, 0x68, 0x63, 0x6, 0x10, 0x65, 0x4, 0x12,
            0xd3, 0xd0, 0x9,
        ];
        assert_eq!(header, fixture);
    }
}
