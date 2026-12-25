// SQL seeding changes the executed set without generating any row events.
// Only transactions written to a file belong in its successor's Previous_gtids.
use super::*;

const INVALID: &str = "1231 42000 Invalid value for variable 'gtid_purged'";

fn assignment(tokens: &[Token]) -> Result<Option<String>> {
    let Some((set, rest)) = tokens.split_first() else {
        return Ok(None);
    };
    if !set.to_string().eq_ignore_ascii_case("SET") {
        return Ok(None);
    }
    let Some(eq) = rest.iter().position(|v| *v == Token::Eq) else {
        return Ok(None);
    };
    let lhs = rest[..eq]
        .iter()
        .map(|v| v.to_string().to_ascii_uppercase())
        .collect::<Vec<_>>()
        .join(" ");
    match lhs.as_str() {
        "GLOBAL GTID_PURGED" | "@@GLOBAL . GTID_PURGED" => (),
        "GTID_PURGED" | "@@GTID_PURGED" | "SESSION GTID_PURGED" | "@@SESSION . GTID_PURGED" | "LOCAL GTID_PURGED" | "@@LOCAL . GTID_PURGED" => return Err("1229 HY000 Variable 'gtid_purged' is a GLOBAL variable and should be set with SET GLOBAL".into()),
        _=>return Ok(None),
    }
    let rhs = &rest[eq + 1..];
    if matches!(rhs,[v] if v.to_string().eq_ignore_ascii_case("DEFAULT")) {
        return Err("1230 42000 Variable 'gtid_purged' doesn't have a default value".into());
    }
    if rhs.is_empty() {
        return Err(INVALID.into());
    }
    let mut value = String::new();
    for token in rhs {
        value.push_str(binlog::literal(Some(token)).map_err(|_| INVALID)?);
    }
    Ok(Some(value))
}

impl Node {
    pub(super) fn set_purged(&mut self, session: &mut Database, tokens: &[Token]) -> Result<bool> {
        let Some(value) = assignment(tokens)? else {
            return Ok(false);
        };
        self.seed_history(session, &value)?;
        Ok(true)
    }

    pub fn seed_history(&mut self, session: &mut Database, value: &str) -> Result<()> {
        if !session.has_global_privilege("SYSTEM_VARIABLES_ADMIN") {
            return Err("1227 42000 Access denied; SYSTEM_VARIABLES_ADMIN required".into());
        }
        if session.in_transaction() {
            return Err("1766 HY000 The system variable gtid_purged cannot be set when there is an ongoing transaction.".into());
        }
        session.check_gtid_assignment(true)?;
        let value = value.trim();
        let input =
            History::parse(value.strip_prefix('+').unwrap_or(value)).map_err(|_| INVALID)?;
        if input.tagged() && !session.has_global_privilege("TRANSACTION_GTID_TAG") {
            return Err("1227 42000 Access denied; TRANSACTION_GTID_TAG and SYSTEM_VARIABLES_ADMIN required".into());
        }
        let old = History::parse(self.binlog.borrow().purged())?;
        let added = if value.starts_with('+') {
            input
        } else {
            if !old.subset(&input) {
                return Err("3546 HY000 @@GLOBAL.GTID_PURGED cannot be changed: the new value must be a superset of the old value".into());
            }
            input.minus(&old)?
        };
        if added.overlaps(&self.ids) {
            return Err("3546 HY000 @@GLOBAL.GTID_PURGED cannot be changed: the added gtid set must not overlap with @@GLOBAL.GTID_EXECUTED".into());
        }
        if session
            .claimed_gtids()
            .iter()
            .any(|(sid, n)| added.covers(sid, *n, *n))
        {
            return Err("3546 HY000 @@GLOBAL.GTID_PURGED cannot be changed: the added gtid set must not overlap with @@GLOBAL.GTID_OWNED".into());
        }
        let executed = self.ids.union(&added)?;
        let seeded = History::parse(&self.binlog.borrow().seeded)?.union(&added)?;
        self.binlog
            .borrow_mut()
            .change(&self.db, &executed, |log| {
                log.set_seeded(seeded.text(), old.union(&added)?.text());
                Ok(())
            })?;
        self.ids = executed;
        Ok(())
    }
}

impl Cluster {
    pub fn execute_purge(
        &mut self,
        node: usize,
        db: &mut Database,
        id: u32,
        args: &[Value],
    ) -> Result<Value> {
        // After a successful execution MySQL implicitly commits before
        // reusing this handle, even if the new GTID set overlaps.
        if db.purge_applied(id) && db.in_transaction() {
            let prior = self.0[node].before_unlogged(db);
            let before = db.committed_revision();
            db.execute("COMMIT", &[])?;
            let origin = db.take_explicit_commit();
            if origin.is_some() || db.committed_revision() != before {
                self.finish_write(node, db, prior, origin)?;
            }
        }
        let value = db.prepared_gtid_purge(id, args)?;
        self.0[node].seed_history(db, &value)?;
        db.mark_purge_applied(id);
        self.drain();
        Ok(json!({"affectedRows":0}))
    }
}
