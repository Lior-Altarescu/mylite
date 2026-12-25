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
enum RoutineGrants {
    Create(&'static str, String),
    Drop(&'static str, String),
    Prune,
    None,
}
#[cfg(not(target_arch = "wasm32"))]
pub struct LoggedQuery {
    pub schema: String,
    pub sql: String,
    pub account: bool,
    pub check_flags: u16,
    pub sql_mode: u64,
}

// An optional native encoder stages a log image without publishing it.
// Dropping the prepared value on any storage error leaves the live log intact.
#[cfg(not(target_arch = "wasm32"))]
pub struct PreparedLog {
    /// Null when only the live transaction index is enabled.
    pub archive: Value,
    pub publish: Box<dyn FnOnce()>,
}
#[cfg(not(target_arch = "wasm32"))]
pub type LogEncoder =
    dyn Fn(&Database, &History, &str, u64, Option<&LoggedQuery>) -> Result<PreparedLog>;

// Persistent roots let a dirty read see only a writer's successful statements.
// The hub keeps weak references so a disconnected writer leaves no live image.
struct Pending {
    base: Tree<String, Table>,
    rows: Tree<String, Table>,
}
struct Hub {
    pending: Vec<Weak<Pending>>,
    committed: Database,
    claims: BTreeMap<String, Weak<u32>>,
    #[cfg(not(target_arch = "wasm32"))]
    group_blocks: RefCell<GroupBlocks>,
    #[cfg(not(target_arch = "wasm32"))]
    encoder: Option<Box<LogEncoder>>,
    #[cfg(not(target_arch = "wasm32"))]
    capture_ddl: bool,
    #[cfg(not(target_arch = "wasm32"))]
    capture_accounts: bool,
    #[cfg(not(target_arch = "wasm32"))]
    ddl: Option<(Option<LoggedQuery>, Option<Box<Database>>)>,
    revision: u64,
    ranges: Vec<(String, Term, Weak<u32>)>,
    locks: BTreeMap<Key, Weak<u32>>,
    readers: BTreeMap<Key, Vec<Weak<u32>>>,
}
#[derive(Clone)]
pub(super) struct Session {
    pending: Option<Rc<Pending>>,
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
            pending: None,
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
                pending: vec![],
                committed: self.fork(),
                claims: Default::default(),
                #[cfg(not(target_arch = "wasm32"))]
                group_blocks: Default::default(),
                #[cfg(not(target_arch = "wasm32"))]
                encoder: None,
                #[cfg(not(target_arch = "wasm32"))]
                capture_ddl: false,
                #[cfg(not(target_arch = "wasm32"))]
                capture_accounts: false,
                #[cfg(not(target_arch = "wasm32"))]
                ddl: None,
                revision: 0,
                ranges: vec![],
                locks: Default::default(),
                readers: Default::default(),
            }));
            self.shared = Some(Session::fresh(hub.clone(), self.session_id));
            hub
        };
        let mut other = hub.borrow().committed.fork();
        #[cfg(not(target_arch = "wasm32"))]
        {
            other.table_store = self.table_store.clone();
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            other.row_log = Default::default();
        }
        other.selected = None;
        other.advisory = std::cell::OnceCell::from(Advisory {
            owner: Rc::new(()),
            locks: self.advisory.get_or_init(Advisory::default).locks.clone(),
        });
        other.server = self.server.session();
        other.week_format = self.default_week_format();
        other.max_execution_time = self.default_execution_time();
        other.foreign_checks_disabled = self.default_checks_disabled("foreign_key_checks");
        other.unique_checks_disabled = self.default_checks_disabled("unique_checks");
        other.catalog = None;
        other.connection_collation = None;
        other.raw_results = false;
        other.manual_commit = false;
        other.zone = self.default_zone();
        other.isolation = None;
        other.transaction_read_only = false;
        other.lock_timeout = Some(self.lock_wait_seconds());
        other.relaxed = false;
        other.mode = None;
        other.shared = Some(Session::fresh(hub, other.session_id));
        Ok(other)
    }
    pub(super) fn shared_revision(&self) -> u64 {
        self.shared.as_ref().map_or(0, |s| s.hub.borrow().revision)
    }
    pub(super) fn refresh(&mut self) {
        if let Some(s) = &mut self.shared {
            let hub = s.hub.borrow();
            self.schemas = hub.committed.schemas.clone();
            self.schema_defaults = hub.committed.schema_defaults.clone();
            self.tables = hub.committed.tables.clone();
            self.views = hub.committed.views.clone();
            self.routines = hub.committed.routines.clone();
            self.procedures = hub.committed.procedures.clone();
            self.triggers = hub.committed.triggers.clone();
            self.events = hub.committed.events.clone();
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.row_log = Default::default();
            }
            s.revision = hub.revision;
            s.dirty = false;
            s.pending = None;
            s.owner = Rc::new(self.session_id);
        }
    }
    fn dirty_view(&self) -> Result<Tree<String, Table>> {
        let mut view = self.tables.clone();
        let Some(session) = &self.shared else {
            return Ok(view);
        };
        let hub = session.hub.borrow();
        for writer in hub.pending.iter().filter_map(Weak::upgrade) {
            if session
                .pending
                .as_ref()
                .is_some_and(|own| Rc::ptr_eq(&writer, own))
            {
                continue;
            }
            for (key, base) in writer.base.iter() {
                let Some(changed) = writer.rows.get(key) else {
                    continue;
                };
                if base.rows.ptr_eq(&changed.rows) {
                    continue;
                }
                let latest = view.get(key).ok_or("1412 HY000 table definition changed")?;
                let merged = changed.merge_rows(base, latest)?;
                view.insert_mut(key.clone(), merged);
            }
        }
        Ok(view)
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
            (matches!(
                self.effective_isolation(),
                TransactionIsolationLevel::RepeatableRead | TransactionIsolationLevel::Serializable
            ) && q.limit.is_none())
            .then_some((name, filter)),
        ))
    }
    pub fn claimed_gtids(&self) -> Vec<(String, u64)> {
        let Some(s) = &self.shared else { return vec![] };
        let hub = s.hub.borrow();
        hub.claims
            .iter()
            .filter(|(_, owner)| owner.strong_count() > 0)
            .filter_map(|(key, _)| {
                let (sid, n) = key.rsplit_once(':')?;
                Some((sid.to_owned(), n.parse().ok()?))
            })
            .collect()
    }
    pub fn gtid_claimed(&self, sid: &str, sequence: u64) -> bool {
        self.shared.as_ref().is_some_and(|s| {
            let hub = s.hub.borrow();
            !hub.claims.is_empty()
                && hub
                    .claims
                    .get(&format!("{sid}:{sequence}"))
                    .is_some_and(|owner| owner.strong_count() > 0)
        })
    }

    pub(super) fn claim_gtid(&mut self, key: String) -> Result<Rc<u32>> {
        let session = self.shared.as_ref().ok_or("3062 HY000 GTID mode is off")?;
        let mut hub = session.hub.borrow_mut();
        hub.claims.retain(|_, v| v.strong_count() > 0);
        require(!hub.claims.contains_key(&key), gtid::CLAIM_PENDING)?;
        let owner = Rc::new(self.session_id);
        hub.claims.insert(key, Rc::downgrade(&owner));
        Ok(owner)
    }
    pub(super) fn owned_gtids(&self, global: bool) -> String {
        if !global {
            return self
                .explicit
                .as_ref()
                .filter(|id| matches!(&id.state, gtid::Assignment::Owned(owner) if **owner==self.session_id))
                .map(|id| id.text())
                .unwrap_or_default();
        }
        let Some(s) = &self.shared else {
            return String::new();
        };
        let hub = s.hub.borrow();
        hub.claims
            .iter()
            .filter_map(|(id, v)| v.upgrade().map(|owner| format!("{id}#{owner}")))
            .collect::<Vec<_>>()
            .join(",")
    }

    pub(super) fn command(&mut self, c: Command, args: &[Value], arrays: bool) -> Result<Value> {
        self.command_with_protocol(c, args, arrays, false)
    }
    pub(super) fn command_with_protocol(
        &mut self,
        c: Command,
        args: &[Value],
        arrays: bool,
        prepared: bool,
    ) -> Result<Value> {
        if let Command::Diagnostic(t) = &c {
            require(args.is_empty(), "unused parameters")?;
            if syntax::word(&t[0]) == "GET" {
                let result = self.get_diagnostics(&t[1..]);
                self.refresh_thread_diagnostics();
                return result;
            }
        }
        let settings = matches!(&c,Command::Admin(t) if syntax::word(&t[0])=="SET")
            || matches!(
                &c,
                Command::Sql(
                    Statement::SetTransaction { .. }
                        | Statement::SetVariable { .. }
                        | Statement::SetNames { .. }
                        | Statement::SetNamesDefault {},
                    _
                )
            );
        let preserve = matches!(c, Command::Warnings(_));
        if !preserve {
            self.diag_record = None;
        }
        let result = match c {
            Command::Diagnostic(t) => self.session_signal(&t),
            _ => self.dispatch_command(c, args, arrays, prepared),
        };
        if !preserve {
            self.diag_row_count = match &result {
                Ok(v) if v.get("rows").is_none() => v["affectedRows"].as_i64().unwrap_or(0),
                _ => -1,
            };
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
                        if self.diag_record.as_ref().is_none_or(|r| {
                            r.errno != code || r.state != state || r.message != message
                        }) {
                            self.diag_record =
                                Some(program::Record::generated(code, state, message));
                        }
                    }
                }
            }
        }

        if settings {
            self.refresh_thread_settings();
        }
        self.refresh_thread_diagnostics();
        result
    }
    fn dispatch_command(
        &mut self,
        c: Command,
        args: &[Value],
        arrays: bool,
        prepared: bool,
    ) -> Result<Value> {
        use gtid::Assignment::*;
        use Statement::*;
        let Some(id) = &self.explicit else {
            return self.run_command(c, args, arrays, prepared);
        };
        let commit = matches!(&c, Command::Sql(Commit { .. }, _));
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
        let dml = matches!(
            &c,
            Command::Sql(Insert(_) | Update { .. } | Delete(_) | Call(_), _)
        );
        let account = matches!(&c, Command::Admin(t) if admin::account_change(t));
        let ddl = account
            || matches!(
                &c,
                Command::Program(..)
                    | Command::Sql(
                        CreateDatabase { .. }
                            | CreateView { .. }
                            | AlterTable { .. }
                            | CreateIndex(_)
                            | Truncate { .. }
                            | Drop { .. }
                            | CreateTable(_),
                        _
                    )
            );
        if self.transaction.is_some()
            && (ddl || matches!(&c, Command::Sql(StartTransaction { .. }, _)))
        {
            return Err("1778 HY000 Cannot execute statements with implicit commit inside a transaction when @@SESSION.GTID_NEXT == 'UUID:NUMBER'.".into());
        }
        if !commit && !rollback && !dml && !ddl {
            match &c {
                Command::Admin(t) if !matches!(syntax::word(&t[0]).as_str(), "SHOW" | "SET") => {
                    return Err(
                        "1235 42000 Unsupported administrative command with explicit GTID".into(),
                    )
                }
                Command::Control(prepared::Control::Set(_)) => {
                    return self.run_command(c, args, arrays, prepared)
                }
                Command::Control(_) => {
                    self.check_sql_prepare_state()?;
                    return self.run_command(c, args, arrays, prepared);
                }
                Command::Sql(SetVariable { .. }, _) => {
                    return Err("1235 42000 Unsupported command with explicit GTID".into())
                }
                _ => return self.run_command(c, args, arrays, prepared),
            }
        }
        if matches!(id.state, Spent | Committed) {
            if commit || rollback {
                return self.run_command(c, args, arrays, prepared);
            }
            return Err(id.consumed_error());
        }
        let duplicate = matches!(id.state, Duplicate);
        if duplicate && (dml || ddl) {
            self.authorize(&c)?;
            return Ok(json!({"affectedRows":0}));
        }
        // A replica may have received this transaction since SET GTID_NEXT.
        if !duplicate && !rollback && self.already_executed(id)? {
            self.abort();
            self.refresh();
            self.explicit.as_mut().unwrap().state = Spent;
            return Err("1213 40001 GTID already applied during transaction".into());
        }
        let before = self.shared.as_ref().map(|s| s.hub.borrow().revision);
        let result = self.run_command(c, args, arrays, prepared);
        if self.transaction.is_none() && !result.as_ref().is_err_and(|e| e.starts_with("1205 ")) {
            // Account statements commit even when IF EXISTS matched no user.
            // An autocommit CALL may publish its first write before a later error.
            let published = before != self.shared.as_ref().map(|s| s.hub.borrow().revision);
            let success = result.is_ok() && !duplicate;
            if success && commit || self.sql_log_bin() && (published || success && account) {
                self.explicit.as_mut().unwrap().state = Committed;
            } else if result.is_err() || rollback || duplicate {
                self.explicit.as_mut().unwrap().state = Spent;
            }
        }
        result
    }
    fn run_command(
        &mut self,
        c: Command,
        args: &[Value],
        arrays: bool,
        prepared: bool,
    ) -> Result<Value> {
        if self.blockers.is_empty() && self.wait_elapsed.is_none() {
            self.server.count(&c, prepared)?;
        }
        self.server.observe(self);
        if let Command::Admin(mut t) = c {
            self.server.resolve_password_target(&mut t)?;
            if admin::zones::global_assignment(&t) {
                return self.set_global_zone(&t, args);
            }
            require(args.is_empty(), "unexpected parameters")?;
            #[cfg(not(target_arch = "wasm32"))]
            if admin::account_change(&t)
                && self
                    .shared
                    .as_ref()
                    .is_some_and(|s| self.table_store.is_some() || s.hub.borrow().capture_accounts)
            {
                let before = self.server.account_backup();
                let generation = self.account_revision();
                let session = self.shared.as_ref().unwrap();
                let pending = session.dirty;
                let capture = session.hub.borrow().capture_accounts;
                let result = self.admin(&t, arrays)?;
                if generation != self.account_revision() {
                    let query = if capture {
                        admin::binlog::statement(&t, self.schema()).map(|sql| LoggedQuery {
                            schema: self.schema().to_owned(),
                            sql,
                            account: true,
                            check_flags: self.check_flags(),
                            sql_mode: self.sql_mode_flags(),
                        })
                    } else {
                        None
                    };
                    if self.table_store.is_some() {
                        let image = self.fork();
                        let hub = self.shared.as_ref().unwrap().hub.borrow();
                        if let Err(e) = self.save_session_commit(&image, &hub, query.as_ref()) {
                            self.server.rollback_accounts(&before);
                            return Err(e);
                        }
                    }
                    // Keep the pre-DDL commit distinct even if account capture
                    // is disabled and the account statement has no query event.
                    let prior = if pending {
                        let mut image = self.fork();
                        image.server = before;
                        Some(Box::new(image))
                    } else {
                        None
                    };
                    self.shared.as_ref().unwrap().hub.borrow_mut().ddl = Some((query, prior));
                }
                return Ok(result);
            }
            return self.admin(&t, arrays);
        }
        self.authorize(&c)?;
        self.blockers.clear();
        if let Command::Warnings(request) = c {
            require(args.is_empty(), "unused parameters")?;
            return Ok(self.show_warnings(arrays, request));
        }
        let reading = matches!(&c, Command::Sql(Statement::Query(_), _));
        if !reading {
            self.warnings.clear();
            self.has_error = false;
        }
        if let Command::ShowEvents(t) = c {
            require(args.is_empty(), "unused parameters")?;
            if self.transaction.is_none() {
                self.refresh();
            }
            return self.show_events(&t, arrays);
        }
        self.function_warnings.get_mut().clear();
        let definer_note = self.server.definer_note(&c);
        let grants = self.routine_grant_change(&c);
        let (result, warnings) = diagnostics::command_warnings(prepared, || self.execute_command(c, args, arrays));
        if result.is_ok() {
            self.apply_routine_grants(grants);
            if let Some(message) = definer_note {
                self.warnings.push((1449, message));
            }
        }
        self.server.observe(self);
        if reading {
            self.warnings.clear();
            self.has_error = false;
        }
        self.warnings.append(self.function_warnings.get_mut());
        self.warnings.extend(warnings);
        result
    }
    fn routine_grant_change(&self, c: &Command) -> RoutineGrants {
        use program::Definition::*;
        let change = match c {
            Command::Program(Define(n, _), ..) => Some(("PROCEDURE", n, true)),
            Command::Program(Function(n, ..), ..) => Some(("FUNCTION", n, true)),
            Command::Program(Remove(n, _, false), ..) => Some(("PROCEDURE", n, false)),
            Command::Program(DropFunction(n, _), ..) => Some(("FUNCTION", n, false)),
            _ => None,
        }
        .map(|(kind, n, create)| (kind, schema::key(self.schema(), n), create));
        let drop_db = matches!(
            c,
            Command::Sql(
                Statement::Drop {
                    object_type: ObjectType::Database,
                    ..
                },
                _
            )
        );
        match change {
            Some((kind, key, true)) => RoutineGrants::Create(kind, key),
            Some((kind, key, false)) => RoutineGrants::Drop(kind, key),
            None if drop_db => RoutineGrants::Prune,
            _ => RoutineGrants::None,
        }
    }
    fn apply_routine_grants(&self, change: RoutineGrants) {
        match change {
            RoutineGrants::Create(kind, key) => self.grant_creator(kind, key),
            RoutineGrants::Drop(kind, key) => self.prune_routine_grants(Some((kind, key))),
            RoutineGrants::Prune => self.prune_routine_grants(None),
            RoutineGrants::None => {}
        }
    }
    pub(super) fn execute_command(
        &mut self,
        mut c: Command,
        args: &[Value],
        arrays: bool,
    ) -> Result<Value> {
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
        #[cfg(not(target_arch = "wasm32"))]
        let mut preceding_commit = None;
        use Statement::*;
        let implicit_commit = matches!(
            &c,
            Command::Program(..)
                | Command::Sql(
                    CreateDatabase { .. }
                        | CreateView { .. }
                        | AlterTable { .. }
                        | CreateIndex(_)
                        | Truncate { .. }
                        | Drop {
                            temporary: false,
                            ..
                        }
                        | StartTransaction { .. },
                    _
                )
        ) || matches!(&c, Command::Sql(CreateTable(t),_) if !t.temporary);
        if implicit_commit && self.shared.is_some() && self.transaction.is_some() && args.is_empty()
        {
            #[cfg(not(target_arch = "wasm32"))]
            let split = self
                .shared
                .as_ref()
                .is_some_and(|s| s.dirty && s.hub.borrow().capture_ddl);
            self.finish_pending()?;
            #[cfg(not(target_arch = "wasm32"))]
            if split {
                preceding_commit = Some(Box::new(self.fork()));
            }
        }
        let mut table_read = false;
        let mut access = false;
        if let Command::Sql(stmt, _) = &c {
            // Reading metadata or a scalar does not establish an InnoDB view.
            // A nested table read still counts even with no outer FROM.
            if let Query(q) = stmt {
                use std::ops::ControlFlow;
                table_read = visit_relations(q.as_ref(), |name| {
                    let schema = if name.0.len() == 2 {
                        Some(name.0[0].value.as_str())
                    } else {
                        self.catalog.as_deref()
                    };
                    if schema.is_some_and(|s| {
                        ["information_schema", "performance_schema", "mysql"]
                            .iter()
                            .any(|k| s.eq_ignore_ascii_case(k))
                    }) {
                        ControlFlow::Continue(())
                    } else {
                        ControlFlow::Break(())
                    }
                })
                .is_break();
            }
            if matches!(stmt,Query(q) if q.locks.iter().any(|l|l.lock_type==LockType::Update)) {
                self.require_writable_transaction()?;
            }
            access = matches!(
                stmt,
                Insert(_) | Update { .. } | Delete(_) | Savepoint { .. } | Call(_)
            ) || table_read;
            if self.manual_commit && access && self.transaction.is_none() {
                self.refresh();
                self.begin();
            }
        }
        functions::uuid::set_server(self.server.variable("server_id"));
        collation::begin_statement(self.connection_collation);
        numbers::begin_statement(self.mode.as_deref());
        temporal::begin_statement(self.zone.as_deref(), self.mode.as_deref(), self.week_format, self.version);
        // CALL itself is not an atomic DML statement. Each body write needs
        // its own draft, locks and (in autocommit) publication boundary.
        if matches!(&c, Command::Sql(Call(_), _)) {
            if self.transaction.is_none() {
                self.refresh();
            }
            return self.local_command(c, args, arrays);
        }
        let isolation = self.effective_isolation();
        // Autocommit SELECT is a nonlocking read even at SERIALIZABLE.
        if table_read
            && self.transaction.is_some()
            && isolation == TransactionIsolationLevel::Serializable
        {
            if let Command::Sql(Query(q), _) = &mut c {
                if q.locks.is_empty() {
                    q.locks.push(LockClause {
                        lock_type: LockType::Share,
                        of: None,
                        nonblock: None,
                    });
                }
            }
        }
        let locking = matches!(&c,Command::Sql(Statement::Query(q),_) if !q.locks.is_empty());
        if self.shared.is_none() && !locking {
            let result = self.local_command(c, args, arrays)?;
            if access && self.transaction.is_none() {
                self.next_read_only = None;
                self.next_isolation = None;
            }
            return Ok(result);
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
            && isolation == TransactionIsolationLevel::RepeatableRead
            && table_read;
        let dirty_read =
            table_read && !locking && isolation == TransactionIsolationLevel::ReadUncommitted;
        let fresh = matches!(
            isolation,
            TransactionIsolationLevel::ReadCommitted | TransactionIsolationLevel::ReadUncommitted
        );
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
        if active && !aborting && (fresh || finishing || current || initial) {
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
                    draft.events = hub.committed.events.clone();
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
        let original = if dirty_read {
            let view = draft.dirty_view()?;
            Some(std::mem::replace(&mut draft.tables, view))
        } else if consistent {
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
                    | SetTransaction { .. }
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
        #[cfg(not(target_arch = "wasm32"))]
        let log_query = match &mut c {
            Command::Sql(_, opts) => opts.binlog_ddl.take(),
            Command::Program(_, sql) => sql.take(),
            _ => None,
        }
        .map(|sql| {
            (
                LoggedQuery {
                    schema: draft.schema().to_owned(),
                    sql,
                    account: false,
                    check_flags: draft.check_flags(),
                    sql_mode: draft.sql_mode_flags(),
                },
                preceding_commit,
            )
        });
        let before_write = (active && allocating).then(|| draft.tables.clone());
        #[cfg(not(target_arch = "wasm32"))]
        let grants = self
            .table_store
            .as_ref()
            .map(|_| self.routine_grant_change(&c));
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
            // A statement stops on its first blocked row. All incompatible
            // owners of that one row are visible at the same time.
            for key in &draft.touched {
                let mut add = |other: &Weak<u32>| {
                    if !other.ptr_eq(&owner) {
                        if let Some(id) = other.upgrade() {
                            if !self.blockers.contains(&*id) {
                                self.blockers.push(*id);
                            }
                        }
                    }
                };
                if let Some(holder) = hub.locks.get(key) {
                    add(holder);
                }
                if !share {
                    if let Some(readers) = hub.readers.get(key) {
                        for reader in readers {
                            add(reader);
                        }
                    }
                }
                // A predicate also protects inserts and updates that move
                // an existing row into a locked range.
                if !locking {
                    if let Some(row) = draft.tables.get(&key.0).and_then(|t| t.rows.get(&key.1)) {
                        for (table, filter, other) in &hub.ranges {
                            if table == &key.0 && !other.ptr_eq(&owner) && filter.matches(row)? {
                                add(other);
                            }
                        }
                    }
                }
                if !self.blockers.is_empty() {
                    return Err(if nowait{"3572 HY000 Statement aborted because lock(s) could not be acquired immediately and NOWAIT is set"}else{"1205 HY000 Lock wait timeout exceeded"}.into());
                }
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
                    next.schema_defaults = draft.schema_defaults.clone();
                    next.tables = draft.tables.clone();
                    next.views = draft.views.clone();
                    next.routines = draft.routines.clone();
                    next.procedures = draft.procedures.clone();
                    next.triggers = draft.triggers.clone();
                    // A transaction may predate a scheduler invocation.
                    // Only DDL can replace the committed event catalog.
                    if ddl {
                        next.events = draft.events.clone();
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        next.row_log = std::mem::take(&mut draft.row_log);
                        if self.table_store.is_some() {
                            next.server = self.server.fork();
                            if let Some(change) = grants {
                                next.apply_routine_grants(change);
                            }
                            self.save_session_commit(
                                &next,
                                &hub,
                                log_query.as_ref().map(|(q, _)| q),
                            )?;
                        }
                        hub.ddl = log_query.map(|(query, prior)| (Some(query), prior));
                    }
                    hub.committed = next;
                    hub.revision += 1;
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    draft.row_log = Default::default();
                }
                s.owner = Rc::new(self.session_id);
                s.dirty = false;
                s.pending = None;
            } else {
                if let Some(tx) = draft.transaction.as_ref().filter(|_| s.dirty) {
                    if s.pending
                        .as_ref()
                        .is_none_or(|p| !p.rows.ptr_eq(&draft.tables) || !p.base.ptr_eq(&tx.start))
                    {
                        let image = Rc::new(Pending {
                            base: tx.start.clone(),
                            rows: draft.tables.clone(),
                        });
                        hub.pending.retain(|p| p.strong_count() > 0);
                        hub.pending.push(Rc::downgrade(&image));
                        s.pending = Some(image);
                    }
                }
                if let Some((name, filter)) = range {
                    hub.ranges.push((name, filter, owner.clone()));
                }
                for k in &draft.touched {
                    if let Some(tx) = &mut draft.transaction {
                        let (existing, changed) = if let Some(before) = &before_write {
                            let old = before.get(&k.0).and_then(|table| table.rows.get(&k.1));
                            let new = draft
                                .tables
                                .get(&k.0)
                                .and_then(|table| table.rows.get(&k.1));
                            (old.is_some(), old != new)
                        } else {
                            (true, false)
                        };
                        let new_lock = if share {
                            !hub.readers
                                .get(k)
                                .is_some_and(|r| r.iter().any(|o| o.ptr_eq(&owner)))
                        } else {
                            !hub.locks.contains_key(k)
                        };
                        tx.work.record(k, share, existing, new_lock, changed);
                    }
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
        if access && draft.transaction.is_none() {
            draft.next_read_only = None;
            draft.next_isolation = None;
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
    pub(super) fn apply(&self, id: u32, function: &str, args: &[Cell]) -> Result<Cell> {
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
                    locks.insert(key, (me, id, 1));
                    Num(1)
                }
                "IS_FREE_LOCK" => Num(1),
                _ => Null,
            });
        };
        Ok(match function {
            "IS_FREE_LOCK" => Num(0),
            "IS_USED_LOCK" => Num(*holder as i64),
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
    pub(super) fn copy_committed_log(&mut self) {
        if let Some(s) = &self.shared {
            self.row_log = s.hub.borrow().committed.row_log.clone();
        }
    }

    pub(crate) fn capture_rows(&self) -> bool {
        self.sql_log_bin()
            && self
                .shared
                .as_ref()
                .is_some_and(|s| s.hub.borrow().capture_ddl)
    }

    pub(crate) fn check_flags(&self) -> u16 {
        (u16::from(self.foreign_checks_disabled) << 1)
            | (u16::from(self.unique_checks_disabled) << 2)
    }

    fn save_session_commit(
        &self,
        next: &Database,
        hub: &Hub,
        query: Option<&LoggedQuery>,
    ) -> Result<()> {
        if let Some(store) = &self.table_store {
            let mut ids = store.ids.borrow().clone();
            let mut reservation = None;
            let origin = if let Some(id) = &self.import_origin {
                Some(id.clone())
            } else if !self.sql_log_bin() {
                None
            } else if let Some(id) = &self.explicit {
                Some((id.sid.clone(), id.sequence))
            } else {
                let sid = self.automatic_sid(&store.uuid, self.gtid_tag());
                let claimed = |n| {
                    hub.claims
                        .get(&format!("{sid}:{n}"))
                        .is_some_and(|claim| claim.strong_count() > 0)
                };
                let seq = if let Some(size) = self.group_gtid_block_size(&sid) {
                    // A failed snapshot must not consume a reserved sequence.
                    let mut blocks = hub.group_blocks.borrow().clone();
                    let seq = blocks.allocate(&ids, &sid, &store.uuid, size, claimed);
                    reservation = Some(blocks);
                    seq
                } else {
                    ids.next_free(&sid, claimed)
                };
                Some((sid, seq))
            };
            if let Some((sid, seq)) = &origin {
                ids.insert(sid.clone(), *seq);
            }
            let prepared = match (&hub.encoder, origin) {
                (Some(encode), Some((sid, seq))) => Some(encode(next, &ids, &sid, seq, query)?),
                _ => None,
            };
            next.save_commit(store, &ids, prepared)?;
            if let Some(blocks) = reservation {
                hub.group_blocks.replace(blocks);
            }
        }
        Ok(())
    }

    pub fn replace_group_blocks(&self, blocks: GroupBlocks) -> GroupBlocks {
        self.shared
            .as_ref()
            .expect("group requires a hub")
            .hub
            .borrow()
            .group_blocks
            .replace(blocks)
    }

    pub fn allocate_group_sequence(
        &self,
        ids: &History,
        sid: &str,
        writer: &str,
        size: u64,
        claimed: impl Fn(u64) -> bool,
    ) -> u64 {
        self.shared
            .as_ref()
            .expect("group requires a hub")
            .hub
            .borrow()
            .group_blocks
            .borrow_mut()
            .allocate(ids, sid, writer, size, claimed)
    }

    pub fn install_log_encoder(&self, encoder: Box<LogEncoder>) -> Result<()> {
        let session = self.shared.as_ref().ok_or("server requires a hub")?;
        session.hub.borrow_mut().encoder = Some(encoder);
        Ok(())
    }
    pub fn enable_ddl_capture(&self, accounts: bool) {
        if let Some(s) = &self.shared {
            let mut hub = s.hub.borrow_mut();
            hub.capture_ddl = true;
            hub.capture_accounts = accounts;
        }
    }

    pub fn take_committed_ddl(&self) -> Option<(Option<LoggedQuery>, Option<Box<Database>>)> {
        self.shared.as_ref()?.hub.borrow_mut().ddl.take()
    }

    // Retain only explicitly supported DDL. Administrative SQL can contain
    // credentials and must never enter the binary log as raw text.
    pub(super) fn capture_ddl(&self, sql: &str, cmd: &mut Command) {
        use Statement::*;
        let explicit = match cmd {
            Command::Sql(CreateView { .. }, opts) => opts.view_definer.is_some(),
            Command::Program(program::Definition::Event(e), _) => e.definer.is_some(),
            Command::Program(program::Definition::Trigger(_, t, _), _) => t.definer.is_some(),
            Command::Program(program::Definition::Define(_, p), _) => p.security.definer.is_some(),
            Command::Program(program::Definition::Function(_, _, _, s), _) => s.definer.is_some(),
            _ => false,
        };
        let needs_definer = !explicit
            && matches!(
                cmd,
                Command::Program(..) | Command::Sql(CreateView { .. }, _)
            );
        let target = match cmd {
            Command::Program(_, text) => text,
            Command::Sql(stmt, opts)
                if matches!(&*stmt,CreateTable(t) if !t.temporary && t.query.is_none())
                    || matches!(
                        stmt,
                        AlterTable { .. }
                            | CreateView { .. }
                            | CreateIndex(_)
                            | Truncate { .. }
                            | CreateDatabase { .. }
                            | Drop {
                                temporary: false,
                                object_type: ObjectType::Database
                                    | ObjectType::Table
                                    | ObjectType::Index
                                    | ObjectType::View,
                                ..
                            }
                    ) =>
            {
                &mut opts.binlog_ddl
            }
            _ => return,
        };
        if self
            .shared
            .as_ref()
            .is_some_and(|s| s.hub.borrow().capture_ddl)
        {
            // Use the same account token boundaries as the command parser
            // for a quoted definer account.
            let spaced;
            let sql = if explicit {
                spaced = admin::separate_host(sql);
                &spaced
            } else {
                sql
            };
            *target = syntax::ddl_text(sql).map(|mut text| {
                // Replication threads have no originating client identity.
                // MySQL rejects replicated CREATE TRIGGER without a DEFINER.
                if needs_definer {
                    let prefix = if text
                        .get(..18)
                        .is_some_and(|s| s.eq_ignore_ascii_case("CREATE OR REPLACE "))
                    {
                        18
                    } else if text
                        .get(..7)
                        .is_some_and(|s| s.eq_ignore_ascii_case("CREATE "))
                    {
                        7
                    } else {
                        return text;
                    };
                    text.insert_str(
                        prefix,
                        &format!("DEFINER={} ", self.server.binlog_definer()),
                    );
                }
                text
            });
        }
    }

    pub(crate) fn claim_event(
        &self,
        utc: chrono::NaiveDateTime,
    ) -> Option<(String, events::Event)> {
        let mut hub = self.shared.as_ref()?.hub.borrow_mut();
        let mut events = hub.committed.events.clone();
        let (changed, due) = events::worker::claim(&mut events, utc);
        if changed {
            // Persist the claim before running any body statements. Expiring
            // an event without firing it is also a catalog change, not a GTID.
            if let Some(store) = &self.table_store {
                let mut next = hub.committed.fork();
                next.server = self.server.fork();
                next.events = events.clone();
                let ids = store.ids.borrow().clone();
                if next.save_tables(store, &ids).is_err() {
                    return None;
                }
            }
            hub.committed.events = events;
        }
        due
    }
    pub fn committed_revision(&self) -> (u64, u64) {
        (self.shared_revision(), self.account_revision())
    }
    // Install one persistent committed image without replacing session-local state.
    pub fn apply_commit(&mut self, image: &Self) -> Result<()> {
        let ids = self
            .table_store
            .as_ref()
            .map(|s| s.ids.borrow().clone())
            .unwrap_or_default();
        self.apply_commit_with_history(image, &ids)
    }
    pub fn apply_commit_with_history(&mut self, image: &Self, ids: &History) -> Result<()> {
        self.apply_logged_commit(image, ids, None)
    }
    pub fn apply_logged_commit(
        &mut self,
        image: &Self,
        ids: &History,
        origin: Option<(&str, u64, Option<&LoggedQuery>)>,
    ) -> Result<()> {
        self.apply_image(image, ids, origin, None)
    }

    pub fn apply_seed(
        &mut self,
        image: &Self,
        ids: &History,
        archive: Option<serde_json::Value>,
    ) -> Result<()> {
        self.apply_image(image, ids, None, archive)
    }

    fn apply_image(
        &mut self,
        image: &Self,
        ids: &History,
        origin: Option<(&str, u64, Option<&LoggedQuery>)>,
        archive: Option<serde_json::Value>,
    ) -> Result<()> {
        let session = self.shared.as_ref().ok_or("server requires a hub")?;
        let mut hub = session.hub.borrow_mut();
        if let Some(store) = &self.table_store {
            // Persist the account set as seen by this replica, including its
            // own launcher identity, before publishing the new state.
            let mut local = image.fork();
            local.server = self.server.fork();
            local.replicate_accounts(image);
            let prepared = match (&hub.encoder, origin) {
                (Some(encode), Some((sid, seq, ddl))) => Some(encode(&local, ids, sid, seq, ddl)?),
                _ => archive.map(|archive| PreparedLog {
                    archive,
                    publish: Box::new(|| {}),
                }),
            };
            // A full replacement invalidates this target's import cursors.
            let _reset = origin.is_none().then(|| self.stage_reseed());
            local.save_commit(store, ids, prepared)?;
        }
        hub.committed.tables = image.tables.clone();
        hub.committed.row_log = image.row_log.clone();
        hub.committed.views = image.views.clone();
        hub.committed.schemas = image.schemas.clone();
        hub.committed.schema_defaults = image.schema_defaults.clone();
        hub.committed.triggers = image.triggers.clone();
        hub.committed.events = image.events.clone();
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
