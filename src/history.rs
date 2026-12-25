use std::collections::BTreeMap;

// Inclusive intervals. A relay may start mid-file or fill an earlier gap.
#[derive(Default, Clone, PartialEq, Eq)]
pub struct History(BTreeMap<String, Vec<(u64, u64)>>);

impl History {
    pub fn parse(text: &str) -> Result<Self, String> {
        crate::parse_gtid_set(text).map(Self)
    }
    pub fn tagged(&self) -> bool {
        self.0.keys().any(|sid| sid.contains(':'))
    }
    pub fn minus(&self, other: &Self) -> Result<Self, String> {
        Self::parse(&crate::subtract_gtid_sets(self.text(), other.text())?)
    }
    pub fn union(&self, other: &Self) -> Result<Self, String> {
        if self.0.is_empty() {
            return Ok(other.clone());
        }
        if other.0.is_empty() {
            return Ok(self.clone());
        }
        Self::parse(&format!("{},{}", self.text(), other.text()))
    }
    pub fn overlaps(&self, other: &Self) -> bool {
        self.0.iter().any(|(sid, ranges)| {
            other.0.get(sid).is_some_and(|known| {
                ranges.iter().any(|&(lo, hi)| {
                    let i = known.partition_point(|&(_, end)| end < lo);
                    known.get(i).is_some_and(|&(start, _)| start <= hi)
                })
            })
        })
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    // Explicit assignment can leave gaps. Jump over executed intervals and
    // skip live claims without consuming a number reserved by another session.
    pub fn next_free(&self, sid: &str, claimed: impl Fn(u64) -> bool) -> u64 {
        self.next_free_from(sid, 1, claimed)
    }

    pub fn next_free_from(
        &self,
        sid: &str,
        mut candidate: u64,
        claimed: impl Fn(u64) -> bool,
    ) -> u64 {
        for &(start, end) in self.0.get(sid).into_iter().flatten() {
            if candidate > end {
                continue;
            }
            while candidate < start {
                if !claimed(candidate) {
                    return candidate;
                }
                candidate += 1;
            }
            candidate = end + 1;
        }
        while claimed(candidate) {
            candidate += 1
        }
        candidate
    }

    /// First executed sequence at or above the requested position.
    pub fn next_executed(&self, sid: &str, from: u64) -> Option<u64> {
        let ranges = self.0.get(sid)?;
        let i = ranges.partition_point(|&(_, end)| end < from);
        ranges.get(i).map(|&(start, _)| start.max(from))
    }

    pub fn last(&self, sid: &str) -> u64 {
        self.0
            .get(sid)
            .and_then(|ranges| ranges.last())
            .map_or(0, |r| r.1)
    }

    pub fn covers(&self, sid: &str, start: u64, end: u64) -> bool {
        let Some(ranges) = self.0.get(sid) else {
            return false;
        };
        let i = ranges.partition_point(|&(_, b)| b < start);
        ranges.get(i).is_some_and(|&(a, b)| a <= start && b >= end)
    }

    pub fn subset(&self, other: &Self) -> bool {
        self.0
            .iter()
            .all(|(sid, ranges)| ranges.iter().all(|&(a, b)| other.covers(sid, a, b)))
    }

    pub fn insert(&mut self, sid: String, seq: u64) {
        let ranges = self.0.entry(sid).or_default();
        let i = ranges.partition_point(|&(_, b)| b + 1 < seq);
        if i == ranges.len() || ranges[i].0 > seq + 1 {
            ranges.insert(i, (seq, seq));
            return;
        }
        ranges[i].0 = ranges[i].0.min(seq);
        ranges[i].1 = ranges[i].1.max(seq);
        if i + 1 < ranges.len() && ranges[i].1 + 1 == ranges[i + 1].0 {
            ranges[i].1 = ranges.remove(i + 1).1;
        }
    }

    pub fn text(&self) -> String {
        use std::fmt::Write;
        let mut text = String::new();
        let mut previous = "";
        for (key, ranges) in &self.0 {
            let (sid, tag) = key.split_once(':').unwrap_or((key, ""));
            if previous != sid {
                if !text.is_empty() {
                    text.push(',');
                }
                text.push_str(sid);
                previous = sid;
            }
            if !tag.is_empty() {
                text.push(':');
                text.push_str(tag);
            }
            for (a, b) in ranges {
                write!(text, ":{a}").unwrap();
                if a != b {
                    write!(text, "-{b}").unwrap();
                }
            }
        }
        text
    }
}

// Only the writable member allocates. Move its reservation table with
// the primary role so a returning writer can finish its previous block.
#[derive(Default, Clone)]
pub struct GroupBlocks {
    remaining: BTreeMap<String, (u64, u64)>,
    assigned: u64,
}

impl GroupBlocks {
    pub fn allocate(
        &mut self,
        ids: &History,
        sid: &str,
        writer: &str,
        size: u64,
        claimed: impl Fn(u64) -> bool,
    ) -> u64 {
        if size == 1 {
            return ids.next_free(sid, claimed);
        }
        // MySQL periodically reclaims unused intervals, even across switches.
        if self.assigned == size {
            self.remaining.clear();
            self.assigned = 0;
        }
        self.assigned += 1;
        if let Some((next, end)) = self.remaining.get_mut(writer) {
            let seq = ids.next_free_from(sid, *next, &claimed);
            if seq <= *end {
                *next = seq + 1;
                return seq;
            }
        }
        let mut start = ids.next_free(sid, &claimed);
        while let Some(&(_, end)) = self
            .remaining
            .values()
            .find(|&&(lo, hi)| lo <= start && start <= hi)
        {
            start = ids.next_free_from(sid, end + 1, &claimed);
            if start >= i64::MAX as u64 {
                // Reservations alone can cover the rest of the GTID space.
                // Reclaim unused numbers before considering it exhausted.
                self.remaining.clear();
                start = ids.next_free(sid, &claimed);
                break;
            }
        }
        // A reclaimed gap may be shorter than the configured block.
        let mut end = start.saturating_add(size - 1).min(i64::MAX as u64 - 1);
        if let Some(used) = ids.next_executed(sid, start) {
            end = end.min(used - 1);
        }
        for &(lo, hi) in self.remaining.values() {
            if lo > start && lo <= hi {
                end = end.min(lo - 1);
            }
        }
        self.remaining.insert(writer.to_owned(), (start + 1, end));
        start
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_assignment_skips_claims_and_sparse_ranges() {
        let mut a = History::default();
        a.0.insert(
            "a".into(),
            vec![(1, 1_000_000_000), (1_000_000_002, 1_000_000_005)],
        );
        assert_eq!(a.next_free("a", |_| false), 1_000_000_001);
        assert_eq!(a.next_free("a", |n| n == 1_000_000_001), 1_000_000_006);
        assert_eq!(
            a.next_free_from("a", 1_000_000_004, |_| false),
            1_000_000_006
        );
        assert_eq!(
            a.next_free_from("a", 1_001_000_001, |_| false),
            1_001_000_001
        );
        assert_eq!(a.next_free("a:tag", |n| n < 3), 3);
    }

    #[test]
    fn sparse_relay_history() {
        let mut a = History::default();
        for seq in [5, 3, 6, 1, 5] {
            a.insert("sid".into(), seq);
        }
        assert_eq!(a.text(), "sid:1:3:5-6");
        let mut b = a.clone();
        for seq in [4, 2] {
            b.insert("sid".into(), seq);
        }
        assert_eq!(b.text(), "sid:1-6");
        assert!(a.subset(&b));
        assert!(!b.subset(&a));
    }
}
