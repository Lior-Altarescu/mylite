use super::*;
use std::rc::Rc;

type Snapshot = Tree<String, Table>;

#[derive(Clone)]
pub(super) struct Transaction {
    start: Snapshot,
    pub(super) read_committed: bool,
    pub(super) view: Option<Snapshot>,
    points: Rc<Vec<(String, Snapshot)>>,
}

impl Database {
    pub(super) fn abort(&mut self) {
        if let Some(tx) = self.transaction.take() {
            self.restore(tx.start);
        }
    }
    pub(super) fn finish_pending(&mut self) -> Result<()> {
        self.command(
            program::Command::Sql(Statement::Commit { chain: false }, Default::default()),
            &[],
            false,
        )?;
        Ok(())
    }
    pub(super) fn current_read_committed(&self) -> bool {
        self.transaction
            .as_ref()
            .map_or(self.read_committed, |tx| tx.read_committed)
    }
    pub(super) fn begin(&mut self) {
        // A second BEGIN commits the previous transaction.
        self.transaction = Some(Transaction {
            start: self.tables.clone(),
            read_committed: self
                .next_read_committed
                .take()
                .unwrap_or(self.read_committed),
            view: None,
            points: Default::default(),
        });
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

    pub(super) fn control(&mut self, stmt: &Statement, args: &[Value]) -> Option<Result<Value>> {
        use Statement::*;
        if !matches!(
            stmt,
            StartTransaction { .. }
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
                StartTransaction {
                    modes, modifier, ..
                } => {
                    require(
                        modes.is_empty() && modifier.is_none(),
                        "unsupported transaction mode",
                    )?;
                    self.begin();
                }
                Commit { chain }
                | Rollback {
                    chain,
                    savepoint: None,
                } => {
                    if let Some(tx) = self.transaction.take() {
                        if *chain {
                            self.next_read_committed = Some(tx.read_committed);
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
                    let existing = tx.points.iter().position(|(n, _)| *n == key);
                    if matches!(stmt, Savepoint { .. }) {
                        let points = Rc::make_mut(&mut tx.points);
                        if let Some(i) = existing {
                            points.remove(i);
                        }
                        points.push((key, self.tables.clone()));
                    } else {
                        let i = existing.ok_or_else(missing)?;
                        let points = Rc::make_mut(&mut tx.points);
                        if matches!(stmt, ReleaseSavepoint { .. }) {
                            points.remove(i);
                        } else {
                            points.truncate(i + 1);
                            let root = points[i].1.clone();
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
        for (_, point) in Rc::make_mut(&mut self.points) {
            *point = merge(point)?;
        }
        self.start = latest.clone();
        Ok(())
    }
}
