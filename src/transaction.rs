use super::*;
use std::rc::Rc;

type Snapshot = Tree<String, Table>;

// Approximate an InnoDB lock structure per table and record lock mode.
// Savepoint rollback undoes changes but retains acquired record locks.
#[derive(Clone, Default)]
pub(super) struct Work {
    pub(super) modified: usize,
    pub(super) locked: usize,
    groups: Tree<String, u8>,
}
impl Work {
    pub(super) fn record(
        &mut self,
        key: &(String, u64),
        share: bool,
        existing: bool,
        new_lock: bool,
        changed: bool,
    ) {
        self.modified += usize::from(changed);
        let previous = self.groups.get(&key.0).copied().unwrap_or(0);
        let mut modes = previous | 1; // table intention lock
        if existing && new_lock {
            self.locked += 1;
            modes |= if share { 2 } else { 4 };
        }
        if modes != previous {
            self.groups.insert_mut(key.0.clone(), modes);
        }
    }
    pub(super) fn structures(&self) -> usize {
        self.groups
            .iter()
            .map(|(_, v)| v.count_ones() as usize)
            .sum()
    }
}
#[derive(Clone)]
pub(super) struct Transaction {
    pub(super) work: Work,
    pub(super) isolation: TransactionIsolationLevel,
    pub(super) read_only: bool,
    pub(super) start: Snapshot,
    pub(super) view: Option<Snapshot>,
    points: Rc<Vec<SavepointState>>,
}

#[derive(Clone)]
struct SavepointState {
    name: String,
    tables: Snapshot,
    modified: usize,
    #[cfg(not(target_arch = "wasm32"))]
    row_log: table::changes::RowLog,
}

impl Database {
    pub(super) fn abort(&mut self) {
        if let Some(tx) = self.transaction.take() {
            self.restore(tx.start);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub fn rollback_deadlock(&mut self) -> String {
        const MESSAGE: &str = "Deadlock found when trying to get lock; try restarting transaction";
        self.abort();
        self.refresh();
        if let Some(id) = &mut self.explicit {
            id.state = gtid::Assignment::Spent;
        }
        self.end_wait();
        self.has_error = true;
        self.warnings = vec![(1213, MESSAGE.into())];
        self.refresh_thread_diagnostics();
        format!("1213 40001 {MESSAGE}")
    }
    pub(super) fn finish_pending(&mut self) -> Result<()> {
        self.command(
            program::Command::Sql(Statement::Commit { chain: false }, Default::default()),
            &[],
            false,
        )?;
        Ok(())
    }
    pub(super) fn begin(&mut self) {
        // A second BEGIN commits the previous transaction.
        self.transaction = Some(Transaction {
            work: Default::default(),
            isolation: self
                .next_isolation
                .take()
                .unwrap_or_else(|| self.default_isolation()),
            read_only: self
                .next_read_only
                .take()
                .unwrap_or(self.transaction_read_only),
            start: self.tables.clone(),
            view: None,
            points: Default::default(),
        });
    }

    pub(super) fn default_isolation(&self) -> TransactionIsolationLevel {
        self.isolation
            .unwrap_or(TransactionIsolationLevel::RepeatableRead)
    }
    pub(super) fn effective_isolation(&self) -> TransactionIsolationLevel {
        self.transaction
            .as_ref()
            .map(|tx| tx.isolation)
            .or(self.next_isolation)
            .unwrap_or_else(|| self.default_isolation())
    }
    pub fn transaction_weight(&self) -> usize {
        self.transaction
            .as_ref()
            .map_or(0, |tx| tx.work.modified + tx.work.structures())
            + usize::from(!self.blockers.is_empty())
    }
    pub fn in_read_only_transaction(&self) -> bool {
        self.transaction.as_ref().is_some_and(|tx| tx.read_only)
    }
    pub(super) fn require_writable_transaction(&self) -> Result<()> {
        let read_only = self.transaction.as_ref().map_or(
            self.next_read_only.unwrap_or(self.transaction_read_only),
            |tx| tx.read_only,
        );
        require(
            !read_only,
            "1792 25006 Cannot execute statement in a READ ONLY transaction.",
        )
    }
    // Implicit commits end a one-shot mode before executing persistent DDL.
    pub(super) fn require_writable_ddl(&mut self) -> Result<()> {
        self.next_read_only = None;
        self.next_isolation = None;
        require(
            !self.transaction_read_only,
            "1792 25006 Cannot execute statement in a READ ONLY transaction.",
        )
    }
    fn restore(&mut self, mut snapshot: Snapshot) {
        // InnoDB doesn't recycle generated keys after a successful INSERT is undone.
        for (name, current) in self.tables.iter() {
            if let Some(old) = snapshot.get(name) {
                if let Some(updated) = old.keep_sequence(current) {
                    snapshot.insert_mut(name.clone(), updated);
                }
            }
        }
        self.tables = snapshot;
    }

    pub(super) fn control(
        &mut self,
        stmt: &Statement,
        args: &[Value],
        snapshot: bool,
    ) -> Option<Result<Value>> {
        use Statement::*;
        if !matches!(
            stmt,
            SetTransaction { .. }
                | StartTransaction { .. }
                | Commit { .. }
                | Rollback { .. }
                | Savepoint { .. }
                | ReleaseSavepoint { .. }
        ) {
            return None;
        }
        Some((|| {
            require(args.is_empty(), "unexpected transaction parameters")?;
            match stmt {
                SetTransaction {
                    modes,
                    session,
                    snapshot,
                } => {
                    require(*session||self.transaction.is_none(),"1568 25001 Transaction characteristics can't be changed while a transaction is in progress")?;
                    require(
                        snapshot.is_none() && !modes.is_empty(),
                        "1064 42000 Invalid transaction characteristics",
                    )?;
                    let (mut isolation, mut access) = (None, None);
                    for mode in modes {
                        match mode {
                            TransactionMode::AccessMode(level) => {
                                require(access.is_none(), "1064 42000 Duplicate access mode")?;
                                access = Some(*level == TransactionAccessMode::ReadOnly);
                            }
                            TransactionMode::IsolationLevel(level) => {
                                require(
                                    isolation.is_none(),
                                    "1064 42000 Duplicate isolation level",
                                )?;
                                isolation = Some(*level);
                            }
                        }
                    }
                    if let Some(v) = isolation {
                        if *session {
                            self.isolation = Some(v);
                            self.next_isolation = None;
                        } else {
                            self.next_isolation = Some(v);
                        }
                    }
                    if let Some(v) = access {
                        if *session {
                            self.transaction_read_only = v;
                            self.next_read_only = None;
                        } else {
                            self.next_read_only = Some(v);
                        }
                    }
                }
                StartTransaction {
                    modes, modifier, ..
                } => {
                    require(modifier.is_none(), "unsupported transaction mode")?;
                    match modes.as_slice() {
                        [] => {}
                        [TransactionMode::AccessMode(mode)] => {
                            self.next_read_only = Some(*mode == TransactionAccessMode::ReadOnly)
                        }
                        _ => return Err("1064 42000 Invalid transaction mode".into()),
                    }
                    self.begin();
                    if snapshot {
                        let tx = self.transaction.as_mut().unwrap();
                        if tx.isolation != TransactionIsolationLevel::RepeatableRead {
                            self.warnings.push((138,"InnoDB: WITH CONSISTENT SNAPSHOT was ignored because this phrase can only be used with REPEATABLE READ isolation level.".into()));
                        } else {
                            tx.view = Some(tx.start.clone());
                        }
                    }
                }
                Commit { chain }
                | Rollback {
                    chain,
                    savepoint: None,
                } => {
                    self.next_read_only = None;
                    self.next_isolation = None;
                    if let Some(tx) = self.transaction.take() {
                        if *chain {
                            self.next_read_only = Some(tx.read_only);
                            self.next_isolation = Some(tx.isolation);
                        }
                        if matches!(stmt, Rollback { .. }) {
                            self.restore(tx.start);
                        }
                    }
                    if *chain {
                        self.begin();
                    }
                }
                Savepoint { name }
                | ReleaseSavepoint { name }
                | Rollback {
                    chain: false,
                    savepoint: Some(name),
                } => {
                    if self.transaction.is_none() && matches!(stmt, Savepoint { .. }) {
                        return Ok(json!({"affectedRows":0}));
                    }
                    let missing = || format!("1305 42000 SAVEPOINT {name} does not exist");
                    let tx = self.transaction.as_mut().ok_or_else(missing)?;
                    let key = name.value.to_ascii_lowercase();
                    let existing = tx.points.iter().position(|p| p.name == key);
                    if matches!(stmt, Savepoint { .. }) {
                        let points = Rc::make_mut(&mut tx.points);
                        if let Some(i) = existing {
                            points.remove(i);
                        }
                        points.push(SavepointState {
                            name: key,
                            tables: self.tables.clone(),
                            modified: tx.work.modified,
                            #[cfg(not(target_arch = "wasm32"))]
                            row_log: self.row_log.clone(),
                        });
                    } else {
                        let i = existing.ok_or_else(missing)?;
                        let points = Rc::make_mut(&mut tx.points);
                        if matches!(stmt, ReleaseSavepoint { .. }) {
                            points.remove(i);
                        } else {
                            points.truncate(i + 1);
                            tx.work.modified = points[i].modified;
                            #[cfg(not(target_arch = "wasm32"))]
                            {
                                self.row_log = points[i].row_log.clone();
                            }
                            let root = points[i].tables.clone();
                            self.restore(root);
                        }
                    }
                }
                _ => return Err("unsupported transaction option".into()),
            }
            Ok(json!({"affectedRows":0}))
        })())
    }
}

impl Transaction {
    pub(super) fn consistent(&mut self, local: &Snapshot, dirty: bool) -> Result<Snapshot> {
        let Some(view) = &self.view else {
            self.view = Some(self.start.clone());
            return Ok(local.clone());
        };
        if !dirty {
            return Ok(view.clone());
        }
        let mut result = view.clone();
        for (name, base) in self.start.iter() {
            if let (Some(current), Some(old)) = (local.get(name), view.get(name)) {
                result.insert_mut(name.clone(), current.overlay_rows(base, old, false)?);
            }
        }
        Ok(result)
    }
    pub(super) fn rebase(&mut self, tables: &mut Snapshot, latest: &Snapshot) -> Result<()> {
        let merge = |local: &Snapshot| -> Result<Snapshot> {
            let mut result = latest.clone();
            for (name, base) in self.start.iter() {
                let now = latest
                    .get(name)
                    .ok_or("1412 HY000 table definition changed")?;
                let written = local
                    .get(name)
                    .ok_or("1412 HY000 table definition changed")?;
                result.insert_mut(name.clone(), written.merge_rows(base, now)?);
            }
            Ok(result)
        };
        *tables = merge(tables)?;
        for point in Rc::make_mut(&mut self.points) {
            point.tables = merge(&point.tables)?;
        }
        self.start = latest.clone();
        Ok(())
    }
}
