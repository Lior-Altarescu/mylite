// Synchronous single-primary groups inside one standalone wire process.
// Keep these links independent of asynchronous replication channels.
use super::*;

const CONFIG: &str = "3092 HY000 Server is not configured for Group Replication";
const DENIED: &str = "1227 42000 Access denied";

pub(super) const RECOVERY_LIMIT: usize = 256;
const REJOIN_INTERVAL: Duration = Duration::from_secs(300);

#[derive(Clone, Copy)]
pub(super) struct Rejoin {
    due: Instant,
    remaining: u32,
}

use mylite::GroupBlocks as Blocks;

impl Cluster {
    fn group_ids(&self, primary: usize) -> Vec<usize> {
        std::iter::once(primary)
            .chain(
                self.0
                    .iter()
                    .enumerate()
                    .filter_map(|(i, n)| (n.group_primary == Some(primary)).then_some(i)),
            )
            .collect()
    }

    fn install_view(&mut self, ids: &[usize]) {
        let members: Vec<_> = ids
            .iter()
            .map(|&i| self.0[i].db.group_member(&self.0[i].uuid, self.0[i].port))
            .collect();
        let view = ids
            .iter()
            .map(|&i| self.0[i].db.group_view_number())
            .max()
            .unwrap_or(0)
            + 1;
        for &i in ids {
            self.0[i].db.replace_group_blocks(Blocks::default());
            self.0[i].group_resume = None;
            self.0[i].group_retry = None;
            self.0[i].group_primary = (i != ids[0]).then_some(ids[0]);
            self.0[i].db.group_view(&members, view);
        }
    }

    pub(super) fn leave_group(&mut self, i: usize, graceful: bool) {
        let primary = self.0[i].group_primary.unwrap_or(i);
        let mut ids = self.group_ids(primary);
        let previous = ids.len();
        ids.retain(|&j| j != i);
        self.0[i].group_primary = None;
        let partitioned = self.0[i].isolated && previous > 1;
        if partitioned {
            self.0[i].db.group_lost_quorum();
        } else {
            self.0[i].db.group_view(&[], 1);
        }

        // A graceful departure changes the voting set. An unexpected loss
        // requires a majority of the previous view before installing a new one.
        let quorum = graceful || ids.len() > previous / 2;
        let synchronized = ids.iter().all(|&j| {
            let n = &self.0[j];
            n.online
                && !n.isolated
                && n.db.group_online()
                && n.ids.subset(&self.0[primary].ids)
                && self.0[primary].ids.subset(&n.ids)
        });
        if !quorum || !synchronized {
            self.0[primary].db.replace_group_blocks(Blocks::default());
            for j in ids {
                self.0[j].group_primary = None;
                self.0[j].db.group_lost_quorum();
            }
            return;
        }
        if i == primary {
            // Members have the same release. Prefer the highest weight, then
            // the lexicographically smallest server UUID.
            ids.sort_by_key(|&j| {
                let node = &self.0[j];
                (std::cmp::Reverse(node.db.group_weight()), node.uuid.clone())
            });
        }
        // Keep a bounded replay cursor for a later START or restart.
        // Recovery still checks authentication and the retained history.
        self.0[i].group_resume = ids.first().copied();
        // A departure keeps existing reservations. A member joining
        // through recovery starts a new allocation cycle instead.
        if ids.is_empty() {
            self.0[i].db.replace_group_blocks(Blocks::default());
        } else {
            self.transfer_primary(primary, &ids);
        }
    }

    fn transfer_primary(&mut self, previous: usize, members: &[usize]) {
        let blocks = self.0[previous].db.replace_group_blocks(Blocks::default());
        // Only transfer recovery cursors within this synchronized group.
        // Donor selection still checks seeds, privileges and credentials at START.
        if previous != members[0] {
            for node in &mut self.0 {
                if node.group_resume == Some(previous) {
                    node.group_resume = Some(members[0]);
                }
            }
        }
        self.install_view(members);
        self.0[members[0]].db.replace_group_blocks(blocks);
    }

    pub(super) fn heal_group(&mut self, i: usize) {
        let node = &self.0[i];
        if !node.online || node.removed {
            return;
        }
        let Some(view) = node.db.interrupted_group() else {
            return;
        };
        // Neither side of a two-member split can install a new view. Restore
        // the old one only if both still recognize each other and agree on data.
        if view.len() == 2 && node.db.group_waits_for_majority() {
            let peer = self.0.iter().enumerate().find(|(j, n)| {
                *j != i
                    && view.contains(&n.uuid)
                    && n.online
                    && !n.isolated
                    && !n.removed
                    && n.db.group_waits_for_majority()
                    && n.db.interrupted_group().as_ref() == Some(&view)
                    && n.ids == node.ids
                    && n.position() == node.position()
            });
            if let Some((j, _)) = peer {
                let ids = if view[0] == node.uuid { [i, j] } else { [j, i] };
                self.install_view(&ids);
            }
            return;
        }
        // Expelled members must authenticate again. A failed attempt leaves
        // the member fenced and preserves its cursor for an explicit START.
        if node.group_resume.is_none() {
            return;
        }
        self.attempt_rejoin(i, node.db.group_rejoin_attempts(), Instant::now());
    }

    fn attempt_rejoin(&mut self, i: usize, attempts: u32, now: Instant) {
        self.0[i].group_retry = None;
        if attempts > 0 && self.recover_group(i, true).is_ok() {
            return;
        }
        self.0[i].db.group_recovery_failed();
        if attempts > 1 {
            self.0[i].group_retry = Some(Rejoin {
                due: now + REJOIN_INTERVAL,
                remaining: attempts - 1,
            });
        }
    }

    pub(super) fn retry_groups(&mut self, now: Instant) {
        for i in 0..self.0.len() {
            let node = &self.0[i];
            let Some(retry) = node.group_retry else {
                continue;
            };
            // STOP GROUP_REPLICATION clears the interrupted state. Invalidate
            // outstanding work even if cancellation precedes the deadline.
            if !node.online || node.group_resume.is_none() || node.db.group_rejoin_attempts() == 0 {
                self.0[i].group_retry = None;
            } else if now >= retry.due {
                self.attempt_rejoin(i, retry.remaining, now);
            }
        }
    }

    pub(crate) fn start_group_on_boot(&mut self, i: usize) {
        let n = &self.0[i];
        if n.standalone
            && n.online
            && !n.isolated
            && n.source.is_none()
            && n.db.prepare_group_boot()
        {
            // Configuration or donor failures leave the server offline in the
            // group, available for inspection and explicit SQL recovery.
            let _ = self.recover_group(i, false);
        }
    }

    pub(super) fn join_group(&mut self, i: usize, session: &Database) -> Result<Value> {
        if !session.has_global_privilege("GROUP_REPLICATION_ADMIN") {
            return Err(DENIED.into());
        }
        self.recover_group(i, false)
    }

    fn recover_group(&mut self, i: usize, resume_only: bool) -> Result<Value> {
        let n = &self.0[i];
        if !n.standalone || n.source.is_some() || n.isolated {
            return Err(CONFIG.into());
        }
        let mut donors = self.0.iter().enumerate().filter(|(j, p)| {
            *j != i
                && p.standalone
                && p.online
                && !p.isolated
                && p.group_primary.is_none()
                && p.source.is_none()
                && n.db.can_join_group(&p.db)
                // A seed discovers the group. Multiple reachable seeds in
                // one group must resolve to the same authenticated primary.
                && self.group_ids(*j).into_iter().any(|k| {
                    let seed = &self.0[k];
                    seed.online && !seed.isolated && seed.db.group_online()
                        && n.db.group_seed(&seed.db)
                })
        });
        let (primary, donor) = donors.next().ok_or(CONFIG)?;
        if donors.next().is_some() {
            return Err(CONFIG.into());
        }
        let mut members = self.group_ids(primary);
        if n.group_resume == Some(primary) {
            let pos = n.position();
            let missing = donor.position().checked_sub(pos).ok_or(CONFIG)?;
            if missing > RECOVERY_LIMIT {
                return Err(CONFIG.into());
            }
            // Prefer the primary. After log purge, a synchronized secondary
            // may still have the entire suffix and its own recovery grant.
            let donor = members
                .iter()
                .map(|&j| &self.0[j])
                .find(|p| {
                    p.online
                        && !p.isolated
                        && p.position() == donor.position()
                        && p.ids == donor.ids
                        && pos >= p.base
                        && !p.binlog.borrow().missing_history(pos)
                        && n.db.can_join_group(&p.db)
                })
                .ok_or(CONFIG)?;
            // A cursor alone does not establish ancestry. Verify the complete
            // suffix before applying any image, including after a donor change.
            let mut expected = n.ids.clone();
            let pending: Vec<_> = donor.log.iter().skip(pos - donor.base).cloned().collect();
            for entry in &pending {
                if entry.image.is_err() || expected.covers(&entry.origin, entry.seq, entry.seq) {
                    return Err(CONFIG.into());
                }
                expected.insert(entry.origin.clone(), entry.seq);
            }
            if expected != donor.ids {
                return Err(CONFIG.into());
            }
            let n = &mut self.0[i];
            for entry in pending {
                n.apply_event(entry)?;
            }
            members.push(i);
            self.install_view(&members);
            self.drain();
            return Ok(json!({"affectedRows":0}));
        }
        if resume_only || !n.executed().is_empty() || !n.db.group_empty_target() {
            return Err(CONFIG.into());
        }
        let published = donor.published()?;
        // The recovery account and other unlogged setup belong to the joiner.
        let physical = published.fork();
        physical.replicate_accounts(&n.db);
        let ids = donor.ids.clone();
        let position = donor.position();
        let n = &mut self.0[i];
        // Publish the new binary log only after its archive, the donor
        // image and executed GTIDs have reached the same snapshot.
        let mut log = n.binlog.borrow().clone();
        log.reset(&physical, 1, ids.text(), position);
        let archive = n.db.has_table_store().then(|| log.archive(&ids)).flatten();
        n.db.apply_seed(&physical, &ids, archive)?;
        *n.binlog.borrow_mut() = log;
        n.projection = Some(Box::new(Projection {
            physical,
            published: Ok(published),
        }));
        n.checkpoints.clear();
        n.ids = ids;
        n.base = position;
        n.log.clear();
        members.push(i);
        self.install_view(&members);
        self.drain();
        Ok(json!({"affectedRows":0}))
    }

    pub(super) fn group_switch(
        &mut self,
        i: usize,
        session: &Database,
        uuid: &str,
        alias: &str,
    ) -> Result<Value> {
        if !session.has_global_privilege("GROUP_REPLICATION_ADMIN") {
            return Err(DENIED.into());
        }
        if !session.group_online() {
            return Err(CONFIG.into());
        }
        let primary = self.0[i].group_primary.unwrap_or(i);
        let mut members = self.group_ids(primary);
        let index = members
            .iter()
            .position(|&j| self.0[j].uuid.eq_ignore_ascii_case(uuid))
            .ok_or("1123 HY000 Unknown group member")?;
        if members.iter().any(|&j| {
            !self.0[j].online
                || self.0[j].isolated
                || self.0[j].executed() != self.0[primary].executed()
        }) {
            return Err(CONFIG.into());
        }
        if index == 0 {
            return Ok(
                json!({"columns":[alias],"rows":[["The requested member is already the current group primary."]]}),
            );
        }
        members.swap(0, index);
        self.transfer_primary(primary, &members);
        Ok(
            json!({"columns":[alias],"rows":[[format!("Primary server switched to: {}",self.0[members[0]].uuid)]]}),
        )
    }

    pub(super) fn drain_groups(&mut self) {
        for i in 0..self.0.len() {
            let Some(src) = self.0[i].group_primary else {
                continue;
            };
            if !self.0[src].db.group_online() || !self.0[i].db.group_online() {
                self.leave_group(i, false);
                continue;
            }
            while self.0[i].position() < self.0[src].position() {
                let offset = self.0[i].position().checked_sub(self.0[src].base);
                let Some(event) = offset.and_then(|k| self.0[src].log.get(k)).cloned() else {
                    self.leave_group(i, false);
                    break;
                };
                if self.0[i].apply_event(event.clone()).is_err() {
                    self.leave_group(i, false);
                    break;
                }
                self.0[i].db.group_committed(&event.origin, event.seq, true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservations_do_not_cross_history_gaps_or_live_claims() {
        let mut ids = History::default();
        ids.insert("group".into(), 4);
        let mut blocks = Blocks::default();
        for (writer, want) in [("a", 1), ("b", 5), ("a", 3), ("a", 12), ("b", 6)] {
            let seq = blocks.allocate(&ids, "group", writer, 7, |n| n == 2);
            assert_eq!(seq, want);
            ids.insert("group".into(), seq);
        }
    }

    fn interrupted(tries: u32) -> Cluster {
        let mut cluster = Cluster(Vec::new(), None);
        for index in 0..3 {
            let port = 33061 + index;
            let mut db = Database::for_version("8.4").unwrap();
            db.configure_server("root", "fixture", port, index as usize + 1);
            let mut node = Node::new(db, port, 0, false).unwrap();
            node.standalone = true;
            for sql in [
                "SET GLOBAL event_scheduler=OFF",
                "INSTALL PLUGIN group_replication SONAME 'group_replication.so'",
                "SET GLOBAL group_replication_group_name='b4551d96-03a7-11f1-a56b-0242ac120002'",
                &format!("SET GLOBAL group_replication_local_address='127.0.0.1:{port}'"),
                "SET GLOBAL group_replication_group_seeds='127.0.0.1:33061'",
                &format!("SET GLOBAL group_replication_autorejoin_tries={tries}"),
            ] {
                node.db.execute(sql, &[]).unwrap();
            }
            node.db.set_group_recovery("root", "fixture").unwrap();
            cluster.0.push(node);
        }
        cluster.install_view(&[0, 1, 2]);
        cluster.control(1, "isolate", 0).unwrap();
        cluster.0[1].db.set_group_recovery("root", "wrong").unwrap();
        cluster.control(1, "heal", 0).unwrap();
        assert!(!cluster.0[1].db.group_online());
        cluster
    }

    #[test]
    fn rejoin_rechecks_credentials_at_the_deadline_without_event_scheduler() {
        let mut cluster = interrupted(2);
        let retry = cluster.0[1].group_retry.unwrap();
        assert_eq!(retry.remaining, 1);
        assert!(cluster.scheduling());
        cluster.0[1]
            .db
            .set_group_recovery("root", "fixture")
            .unwrap();
        cluster.retry_groups(retry.due - Duration::from_millis(1));
        assert!(!cluster.0[1].db.group_online());
        cluster.retry_groups(retry.due);
        assert_eq!(cluster.0[1].group_primary, Some(0));
        assert!(cluster.0[1].db.group_online());
        assert!(!cluster.scheduling());
    }

    #[test]
    fn rejoin_exhaustion_counts_the_initial_attempt() {
        for tries in [0, 1] {
            assert!(interrupted(tries).0[1].group_retry.is_none());
        }
        let mut cluster = interrupted(3);
        let first = cluster.0[1].group_retry.unwrap().due;
        cluster.retry_groups(first);
        let last = cluster.0[1].group_retry.unwrap();
        assert_eq!(last.due - first, Duration::from_secs(300));
        assert_eq!(last.remaining, 1);
        cluster.retry_groups(last.due);
        cluster.0[1]
            .db
            .set_group_recovery("root", "fixture")
            .unwrap();
        cluster.retry_groups(last.due + REJOIN_INTERVAL);
        assert!(!cluster.0[1].db.group_online());
        assert!(!cluster.scheduling());
    }

    #[test]
    fn stop_and_restart_cancel_pending_recovery() {
        for action in ["stop", "restart", "crash", "remove"] {
            let mut cluster = interrupted(2);
            let due = cluster.0[1].group_retry.unwrap().due;
            cluster.0[1]
                .db
                .set_group_recovery("root", "fixture")
                .unwrap();
            if action == "stop" {
                cluster.0[1]
                    .db
                    .execute("STOP GROUP_REPLICATION", &[])
                    .unwrap();
            } else {
                cluster.control(1, action, 0).unwrap();
            }
            cluster.retry_groups(due);
            assert!(cluster.0[1].group_retry.is_none());
            assert!(!cluster.0[1].db.group_online());
        }
    }
}
