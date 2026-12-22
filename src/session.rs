// Interleaved sessions on a single native thread or Wasm instance.
// Readers retain persistent snapshots. A revision check prevents a writer
// from publishing a stale snapshot over another session's committed changes.
use super::*;
use program::Command;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::{Rc, Weak},
};
type Key = (String, u64);
struct Hub {
    committed: Database,
    revision: u64,
    ranges: Vec<(String, Term, Weak<u32>)>,
    locks: BTreeMap<Key, Weak<u32>>,
    readers: BTreeMap<Key, Vec<Weak<u32>>>,
}
#[derive(Clone)]
pub(super) struct Session {
    hub: Rc<RefCell<Hub>>,
    owner: Rc<u32>,
    revision: u64,
    dirty: bool,
}
impl Session {
    fn fresh(hub: Rc<RefCell<Hub>>, id: u32) -> Self {
        let revision = hub.borrow().revision;
        Self {
            hub,
            owner: Rc::new(id),
            revision,
            dirty: false,
        }
    }
}
impl Database {
    pub(super) fn connect(&mut self) -> Result<Self> {
        require(
            self.transaction.is_none() && self.temporary.is_empty(),
            "connect outside transactions and temporary tables",
        )?;
        let hub = if let Some(s) = &self.shared {
            s.hub.clone()
        } else {
            let hub = Rc::new(RefCell::new(Hub {
                committed: self.fork(),
                revision: 0,
                ranges: vec![],
                locks: Default::default(),
                readers: Default::default(),
            }));
            self.shared = Some(Session::fresh(hub.clone(), self.session_id));
            hub
        };
        let mut other = hub.borrow().committed.fork();
        other.selected = None;
        other.advisory = std::cell::OnceCell::from(Advisory {
            owner: Rc::new(()),
            locks: self.advisory.get_or_init(Advisory::default).locks.clone(),
        });
        other.server = self.server.session();
        other.catalog = None;
        other.connection_collation = None;
        other.manual_commit = false;
        other.zone = None;
        other.read_committed = false;
        other.inherit_variables();
        other.relaxed = false;
        other.mode = None;
        other.shared = Some(Session::fresh(hub, other.session_id));
        Ok(other)
    }
    pub(super) fn refresh(&mut self) {
        if let Some(s) = &mut self.shared {
            let hub = s.hub.borrow();
            self.schemas = hub.committed.schemas.clone();
            self.tables = hub.committed.tables.clone();
            self.views = hub.committed.views.clone();
            self.routines = hub.committed.routines.clone();
            self.procedures = hub.committed.procedures.clone();
            self.triggers = hub.committed.triggers.clone();
            s.revision = hub.revision;
            s.dirty = false;
            s.owner = Rc::new(self.session_id);
        }
    }
    fn locking_read(
        &mut self,
        q: &mut Query,
        args: &[Value],
    ) -> Result<(bool, Option<(String, Term)>)> {
        let [lock] = q.locks.as_slice() else {
            return Err("expected one lock".into());
        };
        let nowait = lock.nonblock == Some(NonBlock::Nowait);
        let skip = lock.nonblock == Some(NonBlock::SkipLocked);
        require(
            lock.of.is_none() && (skip || nowait || lock.nonblock.is_none()),
            "unsupported lock clause",
        )?;
        let SetExpr::Select(s) = &*q.body else {
            return Err("expected SELECT".into());
        };
        require(
            s.from.len() == 1
                && s.from[0].joins.is_empty()
                && s.projection.iter().all(|i| !i.to_string().contains('?')),
            "expected single table locking read",
        )?;
        let (name, alias) = self.resolve_table(&s.from[0].relation)?;
        if skip {
            if let Some(session) = &self.shared {
                let hub = session.hub.borrow();
                let mut visible = self.table(&name)?.clone();
                for ((table, id), owner) in &hub.locks {
                    if table == &name
                        && owner.strong_count() > 0
                        && !owner.ptr_eq(&Rc::downgrade(&session.owner))
                    {
                        visible.remove_row(*id)?;
                    }
                }
                if lock.lock_type == LockType::Update {
                    let me = Rc::downgrade(&session.owner);
                    for ((table, id), readers) in &hub.readers {
                        if table == &name
                            && visible.rows.get(id).is_some()
                            && readers
                                .iter()
                                .any(|o| o.strong_count() > 0 && !o.ptr_eq(&me))
                        {
                            visible.remove_row(*id)?;
                        }
                    }
                }
                self.tables.insert_mut(name.clone(), visible);
            }
        }
        let t = self.table(&name)?;
        let scope = t.scope(&alias);
        let mut params = args.iter();
        let filter = predicate(s.selection.as_ref(), &scope, &mut params)?;
        let mut ids = t.matching(&filter)?;
        if q.limit.is_some() {
            let (limit, offset) = query::page_bounds(q, &mut params)?;
            if let Some(order) = &q.order_by {
                let keys = order
                    .exprs
                    .iter()
                    .map(|e| Ok((col(&scope, &e.expr)?, e.asc.unwrap_or(true))))
                    .collect::<Result<Vec<_>>>()?;
                ids.sort_by(|a, b| {
                    let (l, r) = (t.rows.get(a).unwrap(), t.rows.get(b).unwrap());
                    for &(i, asc) in &keys {
                        let cmp = l[i].cmp(&r[i]);
                        if !cmp.is_eq() {
                            return if asc { cmp } else { cmp.reverse() };
                        }
                    }
                    std::cmp::Ordering::Equal
                });
            }
            // A locking scan also visits rows consumed by OFFSET.
            ids.truncate(if limit == 0 {
                0
            } else {
                offset.saturating_add(limit)
            });
        }
        self.touched
            .extend(ids.into_iter().map(|id| (name.clone(), id)));
        q.locks.clear();
        Ok((
            nowait,
            (!self.current_read_committed() && q.limit.is_none()).then_some((name, filter)),
        ))
    }
    pub(super) fn command(&mut self, c: Command, args: &[Value], arrays: bool) -> Result<Value> {
        // The wire scheduler retries a waiting query from the beginning. Undo
        // earlier lock operations in the same projection before yielding.
        let snapshot = self.advisory.get().filter(|a| self.wire_columns
            && !a.locks.borrow().is_empty()
            && matches!(&c, Command::Sql(Statement::Query(q), _)
                if matches!(&*q.body, SetExpr::Select(s) if s.projection.len() > 1)))
            .map(|a| (a.locks.clone(), a.locks.borrow().clone()));
        let result = self.dispatch(c, args, arrays);
        if result.as_ref().is_err_and(|e| e == LOCK_WAIT_PENDING) {
            if let Some((locks, previous)) = snapshot {
                *locks.borrow_mut() = previous;
            }
        }
        if let Ok(value) = &result {
            self.row_count = if value.get("rows").is_some() {
                -1
            } else if !self.found_rows && value.get("changedRows").is_some() {
                value["changedRows"].as_i64().unwrap_or(0)
            } else {
                value["affectedRows"].as_i64().unwrap_or(0)
            };
        }
        result
    }
    fn dispatch(&mut self, c: Command, args: &[Value], arrays: bool) -> Result<Value> {
        if self.blocker.is_none() && self.wait_elapsed.is_none() {
            self.server.count(&c)
        }
        self.server.observe(self);
        if let Command::Admin(t) = c {
            require(args.is_empty(), "unexpected parameters")?;
            return self.admin(&t, arrays);
        }
        self.authorize(&c)?;

        self.blocker = None;
        if let Command::Warnings(request) = c {
            require(args.is_empty(), "unused parameters")?;
            return Ok(self.show_warnings(arrays, request));
        }
        let reading = matches!(&c, Command::Sql(Statement::Query(_), _));
        if reading {
            self.concat_cut = Some(Default::default());
        } else {
            self.warnings.clear();
            self.has_error = false;
        }
        let result = self.execute_command(c, args, arrays);
        self.server.observe(self);
        if reading {
            self.warnings.clear();
            if let Some(row) = self.concat_cut.take().and_then(|cut| cut.get()) {
                self.warnings.push((1260, format!("Row {row} was cut by GROUP_CONCAT()")));
            }
            self.has_error = false;
        }
        if let Err(msg) = &result {
            let mut parts = msg.splitn(3, ' ');
            if let (Some(code), Some(state), Some(message)) =
                (parts.next(), parts.next(), parts.next())
            {
                if let Ok(code) = code.parse::<u16>() {
                    if state.len() == 5 {
                        self.warnings = vec![(code, message.to_owned())];
                        self.has_error = true;
                    }
                }
            }
        }
        result
    }
    fn execute_command(&mut self, mut c: Command, args: &[Value], arrays: bool) -> Result<Value> {
        if let Command::Control(control) = c {
            return self.prepared_control(control, args, arrays);
        }
        if let Command::Sql(
            Statement::SetVariable {
                variables: OneOrManyWithParens::One(name),
                value,
                ..
            },
            _,
        ) = &c
        {
            if matches!(
                name.to_string().to_ascii_lowercase().as_str(),
                "autocommit" | "@@autocommit" | "@@session.autocommit"
            ) {
                require(
                    args.is_empty() && value.len() == 1,
                    "1231 42000 Invalid autocommit value",
                )?;
                let enabled = match value[0]
                    .to_string()
                    .trim_matches('\'')
                    .to_ascii_uppercase()
                    .as_str()
                {
                    "ON" | "TRUE" | "1" | "DEFAULT" => true,
                    "OFF" | "FALSE" | "0" => false,
                    _ => {
                        return Err(
                            "1231 42000 Variable 'autocommit' can't be set to that value".into(),
                        )
                    }
                };
                if self.manual_commit && enabled && self.transaction.is_some() {
                    self.finish_pending()?;
                }
                self.manual_commit = !enabled;
                return Ok(json!({"affectedRows":0}));
            }
        }
        if let Command::Sql(stmt, _) = &c {
            use Statement::*;
            if let SetTransaction {
                modes,
                snapshot: None,
                session,
            } = stmt
            {
                require(args.is_empty(), "unexpected transaction parameters")?;
                require(self.transaction.is_none(), "1568 25001 active transaction")?;
                use TransactionIsolationLevel::{ReadCommitted, RepeatableRead};
                let level = match modes.as_slice() {
                    [TransactionMode::IsolationLevel(ReadCommitted)] => true,
                    [TransactionMode::IsolationLevel(RepeatableRead)] => false,
                    _ => return Err("1235 42000 Unsupported transaction characteristics".into()),
                };
                if *session {
                    self.read_committed = level;
                } else {
                    self.next_read_committed = Some(level);
                }
                return Ok(json!({"affectedRows":0}));
            }
            let implicit_commit = matches!(
                stmt,
                CreateDatabase { .. }
                    | AlterTable { .. }
                    | CreateView { .. }
                    | CreateIndex(_)
                    | Truncate { .. }
                    | Drop {
                        temporary: false,
                        ..
                    }
                    | StartTransaction { .. }
            ) || matches!(stmt,CreateTable(t) if !t.temporary);
            if implicit_commit
                && self.shared.is_some()
                && self.transaction.is_some()
                && args.is_empty()
            {
                self.finish_pending()?;
            }
            let access = matches!(
                stmt,
                Insert(_) | Update { .. } | Delete(_) | Savepoint { .. } | Call(_)
            ) || matches!(stmt,Query(q) if !matches!(q.body.as_ref(),SetExpr::Select(s) if s.from.is_empty()));
            if access && !self.manual_commit && self.transaction.is_none() {
                // Autocommit statements also consume a pending isolation override.
                self.next_read_committed = None;
            }
            if self.manual_commit && access && self.transaction.is_none() {
                self.refresh();
                self.begin();
            }
        }
        self.check_table_locks(&c)?;
        collation::begin_statement(self.connection_collation);
        numbers::begin_statement(self.mode.as_deref());
        temporal::begin_statement(self.zone.as_deref(), self.mode.as_deref());
        let locking = matches!(&c,Command::Sql(Statement::Query(q),_) if !q.locks.is_empty());
        if self.shared.is_none() && !locking {
            return self.local_command(c, args, arrays);
        }
        let mut draft = self.clone();
        let active = draft.transaction.is_some();
        if !active {
            draft.refresh()
        }
        let finishing = matches!(&c, Command::Sql(Statement::Commit { .. }, _));
        // A role change can make this node read-only during an open transaction.
        if finishing && self.shared.as_ref().is_some_and(|s| s.dirty) {
            self.check_write()?
        }
        let aborting = matches!(
            &c,
            Command::Sql(
                Statement::Rollback {
                    savepoint: None,
                    ..
                },
                _
            )
        );
        let consistent = active
            && !locking
            && !draft.current_read_committed()
            && matches!(&c, Command::Sql(Statement::Query(_), _));
        let current = locking
            || matches!(
                &c,
                Command::Sql(
                    Statement::Insert(_) | Statement::Update { .. } | Statement::Delete(_),
                    _
                )
            );
        let initial = consistent
            && draft
                .transaction
                .as_ref()
                .is_some_and(|tx| tx.view.is_none());
        if active
            && !aborting
            && (draft.current_read_committed() || finishing || current || initial)
        {
            if let Some(session) = &draft.shared {
                let hub = session.hub.borrow();
                if session.revision != hub.revision {
                    draft
                        .transaction
                        .as_mut()
                        .unwrap()
                        .rebase(&mut draft.tables, &hub.committed.tables)?;
                    draft.views = hub.committed.views.clone();
                    draft.triggers = hub.committed.triggers.clone();
                    draft.procedures = hub.committed.procedures.clone();
                    draft.routines = hub.committed.routines.clone();
                    let revision = hub.revision;
                    drop(hub);
                    draft.shared.as_mut().unwrap().revision = revision;
                    draft.references(self, false)?;
                }
            }
        }
        let mut share = false;
        let mut nowait = false;
        let mut range = None;
        let original = if consistent {
            let tables = draft.tables.clone();
            draft.tables = draft
                .transaction
                .as_mut()
                .unwrap()
                .consistent(&tables, draft.shared.as_ref().is_some_and(|s| s.dirty))?;
            Some(tables)
        } else if locking {
            Some(draft.tables.clone())
        } else {
            None
        };
        if let Command::Sql(Statement::Query(q), _) = &mut c {
            if locking {
                share = q.locks[0].lock_type == LockType::Share;
                (nowait, range) = draft.locking_read(q, args)?;
            }
        }
        use Statement::*;
        let ddl = !matches!(
            &c,
            Command::Sql(
                Query(_)
                    | Use(_)
                    | ExplainTable { .. }
                    | ShowColumns { .. }
                    | ShowVariable { .. }
                    | SetNames { .. }
                    | SetNamesDefault {}
                    | ShowVariables { .. }
                    | ShowDatabases { .. }
                    | ShowTables { .. }
                    | ShowCreate { .. }
                    | SetVariable { .. }
                    | Insert(_)
                    | Update { .. }
                    | Delete(_)
                    | Call(_)
                    | StartTransaction { .. }
                    | Commit { .. }
                    | Rollback { .. }
                    | Savepoint { .. }
                    | ReleaseSavepoint { .. },
                _
            )
        );
        let rollback = matches!(
            &c,
            Command::Sql(
                Rollback {
                    savepoint: None,
                    ..
                },
                _
            )
        );
        let boundary = matches!(
            &c,
            Command::Sql(
                Commit { .. }
                    | Rollback {
                        savepoint: None,
                        ..
                    }
                    | StartTransaction { .. },
                _
            )
        );
        if draft.shared.is_some() {
            require(
                !matches!(&c,Command::Sql(CreateTable(t),_) if t.temporary),
                "shared temporary tables unsupported",
            )?;
            require(
                !active || !(ddl || matches!(&c, Command::Sql(StartTransaction { .. }, _))),
                "commit before shared DDL or BEGIN",
            )?;
        }
        // Share allocation counters even when transactions keep different read snapshots.
        let allocating = matches!(
            c,
            Command::Sql(Insert(_) | Update { .. } | Delete(_) | Call(_), _)
        );
        if allocating && active {
            if let Some(session) = &draft.shared {
                let hub = session.hub.borrow();
                for (name, table) in hub.committed.tables.iter() {
                    if let Some(t) = draft.tables.get_mut(name) {
                        t.reserve_from(table)
                    }
                }
            }
        }
        let result = draft.local_command(c, args, arrays)?;
        if let Some(original) = original {
            draft.tables = original;
        }
        if let Some(s) = &mut draft.shared {
            let mut hub = s.hub.borrow_mut();
            hub.readers.retain(|_, readers| {
                readers.retain(|o| o.strong_count() > 0);
                !readers.is_empty()
            });
            hub.locks.retain(|_, owner| owner.strong_count() > 0);
            let owner = Rc::downgrade(&s.owner);
            hub.ranges.retain(|(_, _, o)| o.strong_count() > 0);
            // A predicate lock protects new matching rows and changes that
            // bring an existing row into the range.
            if !locking {
                for (name, id) in &draft.touched {
                    let Some(row) = draft.tables.get(name).and_then(|t| t.rows.get(id)) else {
                        continue;
                    };
                    for (table, filter, other) in &hub.ranges {
                        if name == table && !owner.ptr_eq(other) && filter.matches(row)? {
                            self.blocker = other.upgrade().map(|id| *id);
                            return Err("1205 HY000 Lock wait timeout exceeded".into());
                        }
                    }
                }
            }
            if let Some(other) = draft
                .touched
                .iter()
                .filter_map(|k| hub.locks.get(k))
                .chain(
                    draft
                        .touched
                        .iter()
                        .filter(|_| !share)
                        .filter_map(|k| hub.readers.get(k))
                        .flatten(),
                )
                .find(|other| !other.ptr_eq(&owner))
            {
                self.blocker = other.upgrade().map(|id| *id);
                return Err(if nowait{"3572 HY000 Statement aborted because lock(s) could not be acquired immediately and NOWAIT is set"}else{"1205 HY000 Lock wait timeout exceeded"}.into());
            }
            require(
                !ddl || (hub.locks.is_empty() && hub.readers.is_empty() && hub.ranges.is_empty()),
                "1205 HY000 Lock wait timeout exceeded",
            )?;
            if allocating && active {
                for (name, _) in &draft.touched {
                    if let (Some(committed), Some(local)) =
                        (hub.committed.tables.get_mut(name), draft.tables.get(name))
                    {
                        committed.reserve_from(local)
                    }
                }
            }
            if !locking && !draft.touched.is_empty() || ddl {
                s.dirty = true
            }
            if !rollback && (locking || (s.dirty && boundary)) {
                require(
                    hub.revision == s.revision,
                    "1213 40001 stale transaction snapshot, retry transaction",
                )?;
            }
            if !active && draft.transaction.is_none() || boundary {
                if s.dirty && !rollback {
                    let mut next = hub.committed.fork();
                    next.schemas = draft.schemas.clone();
                    next.tables = draft.tables.clone();
                    next.views = draft.views.clone();
                    next.routines = draft.routines.clone();
                    next.procedures = draft.procedures.clone();
                    next.triggers = draft.triggers.clone();
                    hub.committed = next;
                    hub.revision += 1;
                }
                s.owner = Rc::new(self.session_id);
                s.dirty = false;
            } else {
                if let Some((name, filter)) = range {
                    hub.ranges.push((name, filter, owner.clone()));
                }
                for k in &draft.touched {
                    if share {
                        let readers = hub.readers.entry(k.clone()).or_default();
                        if !readers.iter().any(|r| r.ptr_eq(&owner)) {
                            readers.push(owner.clone());
                        }
                    } else {
                        hub.locks.insert(k.clone(), owner.clone());
                    }
                }
            }
        }
        draft.touched.clear();
        *self = draft;
        Ok(result)
    }
}

// Advisory locks survive transaction boundaries but belong to one connection.
// The map holds weak references so disconnects release every acquisition.
#[derive(Default, Clone)]
pub(super) struct Advisory {
    owner: Rc<()>,
    locks: Rc<RefCell<BTreeMap<String, (Weak<()>, u32, u32)>>>,
}
impl Advisory {
    pub(super) fn reset(&mut self) {
        self.owner = Rc::new(());
    }
    pub(super) fn release_all(&self) -> Cell {
        let me = Rc::downgrade(&self.owner);
        let mut count = 0i64;
        self.locks.borrow_mut().retain(|_, (owner, _, depth)| {
            if owner.ptr_eq(&me) {
                count += i64::from(*depth);
                return false;
            }
            owner.strong_count() > 0
        });
        Cell::Num(count)
    }
    pub(super) fn apply(&self, db: &Database, function: &str, args: &[Cell]) -> Result<Cell> {
        use Cell::*;
        require(
            args.len() == if function == "GET_LOCK" { 2 } else { 1 },
            "1582 42000 Incorrect parameter count",
        )?;
        if args.contains(&Null) {
            return Ok(Null);
        }
        let Text(name) = args[0].raw() else {
            return Err("3579 HY000 Incorrect user-level lock name".into());
        };
        require(
            !name.is_empty() && name.chars().count() <= 64,
            "3579 HY000 Incorrect user-level lock name",
        )?;
        let mut locks = self.locks.borrow_mut();
        locks.retain(|_, (owner, _, _)| owner.strong_count() > 0);
        let key = name.to_lowercase();
        let me = Rc::downgrade(&self.owner);
        let Some((owner, holder, count)) = locks.get_mut(&key) else {
            return Ok(match function {
                "GET_LOCK" => {
                    locks.insert(key, (me, db.session_id, 1));
                    Num(1)
                }
                "IS_FREE_LOCK" => Num(1),
                _ => Null,
            });
        };
        Ok(match function {
            "IS_FREE_LOCK" => Num(0),
            "IS_USED_LOCK" => Num(*holder as i64),
            "GET_LOCK" if !owner.ptr_eq(&me) && db.wire_columns => {
                let value = args[1].json();
                let seconds = value.as_f64().or_else(|| value.as_str()?.parse().ok())
                    .filter(|s| s.is_finite()).ok_or("1210 HY000 Incorrect timeout")?;
                if seconds < 0. || db.wait_elapsed.unwrap_or_default().as_secs_f64() < seconds {
                    return Err(LOCK_WAIT_PENDING.into());
                }
                Num(0)
            }
            _ if !owner.ptr_eq(&me) => Num(0),
            "GET_LOCK" => {
                *count = count.checked_add(1).ok_or("lock count overflow")?;
                Num(1)
            }
            _ => {
                *count -= 1;
                if *count == 0 {
                    locks.remove(&key);
                }
                Num(1)
            }
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Database {
    pub fn committed_revision(&self) -> (u64, u64) {
        (
            self.shared.as_ref().map_or(0, |s| s.hub.borrow().revision),
            self.account_revision(),
        )
    }
    // Install one persistent committed image without replacing session-local state.
    pub fn apply_commit(&mut self, image: &Self) -> Result<()> {
        let session = self.shared.as_ref().ok_or("server requires a hub")?;
        let mut hub = session.hub.borrow_mut();
        hub.committed.tables = image.tables.clone();
        hub.committed.views = image.views.clone();
        hub.committed.schemas = image.schemas.clone();
        hub.committed.triggers = image.triggers.clone();
        hub.committed.procedures = image.procedures.clone();
        hub.committed.routines = image.routines.clone();
        hub.revision += 1;
        self.replicate_accounts(image);
        Ok(())
    }
    pub fn set_connection_id(&mut self, id: u32) {
        self.session_id = id;
    }
}
