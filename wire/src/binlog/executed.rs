// COM_BINLOG_DUMP_GTID carries half-open intervals grouped by source UUID.
// Keep them compressed even for very large sequence numbers.
use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Executed(BTreeMap<Vec<u8>, Vec<(u64, u64)>>);

impl Executed {
    pub fn decode(mut input: Reader<'_>) -> Result<Self> {
        let invalid = "1835 HY000 Invalid GTID set";
        let mut result = Self::default();
        let header = input.number(8)?;
        // MySQL 8.4 uses format 1 for the entire set if any TSID has a tag.
        // The first and last bytes then identify the format.
        let (count, tagged) = match header >> 56 {
            0 => (header, false),
            1 if header & 255 == 1 => ((header >> 8) & 0xffff_ffff_ffff, true),
            _ => return Err(invalid.into()),
        };
        for _ in 0..count {
            let mut sid = input.take(16)?.to_vec();
            let tag = if tagged {
                // The packed length of a tag (at most 32 bytes) fits in one byte.
                let len = input.number(1)?;
                if len & 1 != 0 || len > 64 {
                    return Err(invalid.into());
                }
                input.take((len >> 1) as usize)?
            } else {
                &[]
            };
            if !tag.iter().enumerate().all(|(i, b)| {
                b.is_ascii_alphabetic() || *b == b'_' || (i > 0 && b.is_ascii_digit())
            }) {
                return Err(invalid.into());
            }
            sid.extend(tag.to_ascii_lowercase());
            let n = input.number(8)?;
            if n == 0 || n > (input.0.len() / 16) as u64 || result.0.contains_key(&sid) {
                return Err(invalid.into());
            }
            let mut ranges = Vec::new();
            for _ in 0..n {
                let start = input.number(8)?;
                let end = input.number(8)?;
                if start == 0 || start >= end || end > i64::MAX as u64 {
                    return Err(invalid.into());
                }
                if let Some((_, last)) = ranges.last_mut() {
                    if start < *last {
                        return Err(invalid.into());
                    }
                    if start == *last {
                        *last = end;
                        continue;
                    }
                }
                ranges.push((start, end));
            }
            result.0.insert(sid, ranges);
        }
        if !input.0.is_empty() {
            return Err(invalid.into());
        }
        Ok(result)
    }

    fn ranges(&self, sid: &[u8]) -> &[(u64, u64)] {
        self.0.get(sid).map(Vec::as_slice).unwrap_or_default()
    }

    pub fn covers(&self, previous: &str) -> bool {
        super::previous_groups(previous).into_iter().all(|g| {
            let mut key = stream::uuid(g.sid);
            key.extend(g.tag.as_bytes());
            let known = self.ranges(&key);
            g.intervals.into_iter().all(|(a, b)| {
                let i = known.partition_point(|&(_, end)| end <= a);
                known
                    .get(i)
                    .is_some_and(|&(start, end)| start <= a && end >= b)
            })
        })
    }

    pub fn ahead(&self, sid: &str, last: u64) -> bool {
        self.ranges(&stream::uuid(sid))
            .last()
            .is_some_and(|(_, end)| end - 1 > last)
    }

    pub fn contains(&self, sid: &[u8], seq: u64) -> bool {
        let ranges = self.ranges(sid);
        let i = ranges.partition_point(|&(_, end)| end <= seq);
        ranges.get(i).is_some_and(|&(start, _)| start <= seq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_set_keeps_tagged_sequences_separate() {
        let sid = [7; 16];
        let mut data = vec![1, 2, 0, 0, 0, 0, 0, 1];
        for (tag, start, end) in [("", 1_u64, 4_u64), ("my_tag", 4, 9)] {
            data.extend(sid);
            data.push((tag.len() * 2) as u8);
            data.extend(tag.as_bytes());
            data.extend(1_u64.to_le_bytes());
            data.extend(start.to_le_bytes());
            data.extend(end.to_le_bytes());
        }
        let executed = Executed::decode(Reader(&data)).unwrap();
        assert!(executed.contains(&sid, 3));
        assert!(!executed.contains(&sid, 4));
        let mut tagged = sid.to_vec();
        tagged.extend(b"my_tag");
        assert!(executed.contains(&tagged, 4));
        assert!(!executed.contains(&tagged, 3));
        for i in 0..data.len() {
            assert!(Executed::decode(Reader(&data[..i])).is_err());
        }
        data[24] = 65;
        assert!(Executed::decode(Reader(&data)).is_err());
    }

    #[test]
    fn previous_sets_cover_each_tag_and_interval_independently() {
        let sid = "11111111-2222-3333-4444-555555555555";
        let text = format!("{sid}:3-4:a:1:3-5:b:1-2");
        let data = previous_data(&text);
        let executed = Executed::decode(Reader(&data)).unwrap();
        assert!(executed.covers(&text));
        assert!(executed.covers(&format!("{sid}:a:3:b:1")));
        for missing in ["1", "a:2", "b:3", "c:1"] {
            assert!(!executed.covers(&format!("{sid}:{missing}")));
        }
    }

    #[test]
    fn large_intervals_are_never_expanded() {
        let mut data = 1_u64.to_le_bytes().to_vec();
        data.extend([0; 16]);
        for n in [2_u64, 1, 3, 3, i64::MAX as u64] {
            data.extend(n.to_le_bytes());
        }
        let set = Executed::decode(Reader(&data)).unwrap();
        assert_eq!(set.ranges(&[0; 16]), &[(1, i64::MAX as u64)]);
        assert!(set.contains(&[0; 16], i64::MAX as u64 - 1));
        assert!(!set.contains(&[1; 16], 1));
    }
}
