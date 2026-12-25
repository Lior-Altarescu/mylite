// Normalized, inclusive transaction intervals keyed by source UUID.
use super::*;
use std::collections::BTreeMap;
type Set = BTreeMap<String, Vec<(u64, u64)>>;
const BAD: &str = "1772 HY000 Malformed GTID set";
#[cfg(not(target_arch = "wasm32"))]
pub fn subtract_gtid_sets(a: String, b: String) -> Result<String> {
    match calculate("GTID_SUBTRACT", &[Cell::Text(a), Cell::Text(b)])? {
        Cell::Text(v) => Ok(v),
        _ => Err(BAD.into()),
    }
}
pub fn parse(s: &str) -> Result<Set> {
    let mut out = Set::new();
    if s.trim().is_empty() {
        return Ok(out);
    }
    for group in s.split(',') {
        let (id, ranges) = group.trim().split_once(':').ok_or(BAD)?;
        require(
            id.len() == 36
                && id.bytes().enumerate().all(|(i, b)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        b == b'-'
                    } else {
                        b.is_ascii_hexdigit()
                    }
                }),
            BAD,
        )?;
        let mut key = id.to_ascii_lowercase();
        for range in ranges.split(':') {
            let range = range.trim();
            if range.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
                require(
                    range.len() <= 32
                        && range
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                    BAD,
                )?;
                key = format!("{id}:{range}").to_ascii_lowercase();
                continue;
            }
            let (a, b) = range.split_once('-').unwrap_or((range, range));
            let num = |v: &str| v.trim().parse::<u64>().map_err(|_| BAD);
            let (a, b) = (num(a)?, num(b)?);
            require(a > 0 && a < i64::MAX as u64 && b < i64::MAX as u64, BAD)?;
            if b >= a {
                out.entry(key.clone()).or_default().push((a, b))
            }
        }
    }
    for v in out.values_mut() {
        v.sort_unstable();
        let mut merged = Vec::<(u64, u64)>::new();
        for (lo, hi) in v.drain(..) {
            if let Some(last) = merged.last_mut().filter(|last| last.1 + 1 >= lo) {
                last.1 = last.1.max(hi)
            } else {
                merged.push((lo, hi))
            }
        }
        *v = merged;
    }
    Ok(out)
}
pub(super) fn calculate(name: &str, values: &[Cell]) -> Result<Cell> {
    let [left, right] = values else {
        return Err("1582 42000 Expected two GTID sets".into());
    };
    if matches!(left, Cell::Null) || matches!(right, Cell::Null) {
        return Ok(Cell::Null);
    }
    let (Cell::Text(a), Cell::Text(b)) = (left, right) else {
        return Err(BAD.into());
    };
    let right = parse(b)?;
    let mut result = String::new();
    let mut last = String::new();
    for (id, ranges) in parse(a)? {
        let mut other = right.get(&id).into_iter().flatten().peekable();
        let mut parts = vec![];
        let mut push = |lo, hi| {
            parts.push(if lo == hi {
                format!("{lo}")
            } else {
                format!("{lo}-{hi}")
            })
        };
        for (mut lo, hi) in ranges {
            while let Some(&&(a, b)) = other.peek() {
                if a > hi {
                    break;
                }
                if a > lo {
                    push(lo, a - 1)
                }
                lo = lo.max(b + 1);
                if b >= hi {
                    break;
                }
                other.next();
            }
            if lo <= hi {
                push(lo, hi)
            }
        }
        if !parts.is_empty() {
            let uuid = &id[..36];
            if uuid != last {
                if !result.is_empty() {
                    result.push_str(",\n")
                }
                result.push_str(uuid);
                last = uuid.to_owned();
            }
            result.push_str(&id[36..]);
            result.push(':');
            result.push_str(&parts.join(":"));
        }
    }
    Ok(if name == "GTID_SUBSET" {
        Cell::Num(result.is_empty().into())
    } else {
        Cell::Text(result)
    })
}

// The wire owner retries both waits independently of innodb_lock_wait_timeout.
// Interrupting SET GTID_NEXT returns a different error from a scalar wait.
pub const CLAIM_PENDING: &str = "Internal GTID assignment pending";
pub const PENDING: &str = "Internal GTID wait pending";
impl Database {
    pub fn set_wait_elapsed(&mut self, elapsed: Option<std::time::Duration>) {
        self.wait_elapsed = elapsed;
    }
    pub(super) fn wait_gtid(&self, args: &[Cell]) -> Result<Cell> {
        require(
            matches!(args.len(), 1 | 2),
            "1582 42000 Expected GTID set and optional timeout",
        )?;
        if args.contains(&Cell::Null) {
            return Ok(Cell::Null);
        }
        let timeout = match args.get(1) {
            None => 0.,
            Some(Cell::Text(v)) => v.parse().map_err(|_| "1210 HY000 Incorrect timeout")?,
            Some(v) => v
                .json()
                .as_f64()
                .or_else(|| v.json().as_str()?.parse().ok())
                .ok_or("1210 HY000 Incorrect timeout")?,
        };
        require(
            timeout >= 0. && timeout.is_finite(),
            "1210 HY000 Incorrect timeout",
        )?;
        let executed = self
            .variable("@@global.gtid_executed")
            .ok_or("3062 HY000 GTID mode is off")?;
        if calculate("GTID_SUBSET", &[args[0].clone(), executed])? == Cell::Num(1) {
            return Ok(Cell::Num(0));
        }
        if timeout > 0. && self.wait_elapsed.unwrap_or_default().as_secs_f64() >= timeout {
            return Ok(Cell::Num(1));
        }
        Err(PENDING.into())
    }
}

// The lease is held by the session, never by a committed table snapshot.
// Disconnection and COM_RESET_CONNECTION release it without an explicit SQL rollback.
#[derive(Clone)]
pub(super) enum Assignment {
    Owned(std::rc::Rc<u32>),
    Duplicate,
    Spent,
    Committed,
}
#[derive(Clone)]
pub(super) struct Explicit {
    pub sid: String,
    pub sequence: u64,
    pub state: Assignment,
}
impl Explicit {
    pub fn consumed_error(&self) -> String {
        format!("1837 HY000 When @@SESSION.GTID_NEXT is set to a GTID, you must explicitly set it to a different value after a COMMIT or ROLLBACK. Current @@SESSION.GTID_NEXT is '{}'.",self.text())
    }
    pub fn text(&self) -> String {
        format!("{}:{}", self.sid, self.sequence)
    }
}
pub(super) fn single(value: &str) -> Result<(String, u64)> {
    let invalid = || format!("1774 HY000 Malformed GTID specification '{value}'.");
    let parts: Vec<_> = value.trim().split(':').map(str::trim).collect();
    let valid = match parts.as_slice() {
        [_, _] => true,
        [_, tag, _] => tag.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_'),
        _ => false,
    };
    if !valid || !parts.last().unwrap().bytes().all(|c| c.is_ascii_digit()) {
        return Err(invalid());
    }
    let mut set = parse(&parts.join(":")).map_err(|_| invalid())?;
    let (sid, ranges) = set.pop_first().ok_or_else(invalid)?;
    Ok((sid, ranges[0].0))
}
impl Database {
    pub fn take_explicit_commit(&mut self) -> Option<(String, u64)> {
        let id = self.explicit.as_mut()?;
        if !matches!(id.state, Assignment::Committed) {
            return None;
        }
        id.state = Assignment::Spent;
        Some((id.sid.clone(), id.sequence))
    }
    pub(super) fn check_sql_prepare_state(&self) -> Result<()> {
        if let Some(id) = self
            .explicit
            .as_ref()
            .filter(|id| matches!(id.state, Assignment::Spent | Assignment::Committed))
        {
            return Err(id.consumed_error());
        }
        Ok(())
    }

    pub fn check_gtid_assignment(&mut self, purged: bool) -> Result<()> {
        if let Some(id) = self
            .explicit
            .as_mut()
            .filter(|id| matches!(id.state, Assignment::Owned(_)))
        {
            id.state = Assignment::Spent;
            if purged {
                return Err(format!("3138 HY000 Variable gtid_purged cannot be changed by a client that owns a GTID. The client owns {}. Ownership is released on COMMIT or ROLLBACK.",id.text()));
            }
            return Err(format!("1790 HY000 @@SESSION.GTID_NEXT cannot be changed by a client that owns a GTID. The client owns {}. Ownership is released on COMMIT or ROLLBACK.",id.text()));
        }
        Ok(())
    }
    pub(super) fn assign_explicit(&mut self, sid: String, sequence: u64) -> Result<()> {
        let mut id = Explicit {
            sid,
            sequence,
            state: Assignment::Duplicate,
        };
        if !self.already_executed(&id)? {
            id.state = Assignment::Owned(self.claim_gtid(id.text())?);
        }
        self.explicit = Some(id);
        self.gtid_tag = None;
        Ok(())
    }
    pub(super) fn already_executed(&self, id: &Explicit) -> Result<bool> {
        let executed = self
            .variable("@@global.gtid_executed")
            .ok_or("3062 HY000 GTID mode is off")?;
        Ok(calculate("GTID_SUBSET", &[Cell::Text(id.text()), executed])? == Cell::Num(1))
    }
}
