#[cfg(not(target_arch = "wasm32"))]
mod accounts_snapshot;
#[cfg(not(target_arch = "wasm32"))]
pub(super) mod binlog;
pub(crate) mod checks;
mod columns;
pub(crate) mod expiration;
mod foreign_keys;
mod group;
mod history;
mod lockout;
mod quotas;
mod replication;
mod restart;
mod roles;
mod routines;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod storage;
mod threads;
mod users;
pub(crate) mod views;
pub(crate) mod zones;
pub use replication::ReplicationStatus;
#[cfg(not(target_arch = "wasm32"))]
pub use replication::SourceOptions;
// Per-instance server state. Only committed accounts travel with replication.
// Connection activity and configuration remain local to a server.
use super::*;
use sha2::{Digest, Sha256};
use sqlparser::tokenizer::Token;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    ops::ControlFlow,
    rc::{Rc, Weak},
};
use syntax::word;
use Cell::{Null, Num, Text};
pub(crate) const ATTRIBUTE_COLUMNS: &[&str] = &["USER", "HOST", "ATTRIBUTE"];
pub(crate) const HISTORY_COLUMNS: &[&str] = &["Host", "User", "Password_timestamp"];
pub(crate) const USER_COLUMNS: &[&str] = &[
    "Host",
    "User",
    "plugin",
    "account_locked",
    "User_attributes",
    "password_expired",
    "password_last_changed",
    "password_lifetime",
    "Password_reuse_history",
    "Password_reuse_time",
    "Password_require_current",
    "max_questions",
    "max_updates",
    "max_connections",
    "max_user_connections",
    "ssl_type",
    "ssl_cipher",
    "x509_issuer",
    "x509_subject",
    "Select_priv",
    "Insert_priv",
    "Update_priv",
    "Delete_priv",
];
pub(super) type Account = (String, String);
type Scope = (String, String);
#[derive(Clone, Default)]
enum TransportPolicy {
    #[default]
    None,
    Ssl,
    X509,
    Specified(TlsRequirements),
}

#[derive(Clone, Default)]
struct TlsRequirements {
    cipher: Option<String>,
    issuer: Option<String>,
    subject: Option<String>,
}

impl TransportPolicy {
    fn parse(tokens: &[Token]) -> Result<(Self, &[Token])> {
        match kw(tokens, 0).as_str() {
            "SSL" => return Ok((Self::Ssl, &tokens[1..])),
            "X509" => return Ok((Self::X509, &tokens[1..])),
            "NONE" => return Ok((Self::None, &tokens[1..])),
            _ => {}
        }
        let mut requirements = TlsRequirements::default();
        let mut tail = tokens;
        loop {
            let option = kw(tail, 0);
            let target = match option.as_str() {
                "CIPHER" => &mut requirements.cipher,
                "ISSUER" => &mut requirements.issuer,
                "SUBJECT" => &mut requirements.subject,
                _ => return Err(INVALID.into()),
            };
            if target.is_some() {
                return Err(format!(
                    "1225 HY000 Option '{option}' used twice in statement"
                ));
            }
            let Some(Token::SingleQuotedString(value) | Token::DoubleQuotedString(value)) =
                tail.get(1)
            else {
                return Err(INVALID.into());
            };
            *target = Some(value.clone());
            tail = &tail[2..];
            match kw(tail, 0).as_str() {
                "AND" => tail = &tail[1..],
                "CIPHER" | "ISSUER" | "SUBJECT" => {}
                _ => break,
            }
        }
        Ok((Self::Specified(requirements), tail))
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Default)]
pub struct PeerCertificate {
    pub subject: Option<String>,
    pub issuer: Option<String>,
}

#[derive(Clone, Default)]
struct User {
    roles: BTreeMap<Account, bool>,
    defaults: BTreeSet<Account>,
    verifier: Option<[u8; 32]>,
    metadata: Option<Value>,
    locked: bool,
    failed_login_attempts: u16,
    password_lock_time: i16,
    password_expired: bool,
    password_lifetime: Option<u16>,
    password_require_current: Option<bool>,
    password_history: Option<u16>,
    password_reuse_interval: Option<u16>,
    password_records: Vec<(u64, [u8; 32])>,
    password_changed: u64,
    max_questions: u32,
    max_updates: u32,
    max_connections: u32,
    max_user_connections: u32,
    transport: TransportPolicy,
    grants: BTreeMap<Scope, BTreeSet<String>>,
    routine_grants: routines::Grants,
    columns: BTreeMap<Scope, columns::Grants>,
}
impl User {
    fn password(&mut self, p: &str) {
        self.password_changed = expiration::now();
        self.password_expired = false;
        self.verifier = Self::password_verifier(p);
    }
    fn password_verifier(p: &str) -> Option<[u8; 32]> {
        (!p.is_empty()).then(|| Sha256::digest(Sha256::digest(p.as_bytes())).into())
    }
    fn permits(&self, action: &str, db: &str, table: &str) -> bool {
        self.grants.iter().any(|((d, t), p)| {
            (d == "*" || d == db)
                && (t == "*" || t == table)
                && (p.contains(action) || p.contains("ALL PRIVILEGES"))
        })
    }
}
#[derive(Default)]
struct Activity {
    settings: Vec<(&'static str, String)>,
    errors: u16,
    warnings: u16,
    owned: String,
    connect_attrs: Vec<(String, String)>,
    account: Option<Account>,
    tls_cipher: String,
    tls_version: String,
    #[cfg(not(target_arch = "wasm32"))]
    client_certificate: Option<PeerCertificate>,
    questions: i64,
    commands: BTreeMap<&'static str, u64>,
    id: u32,
    user: String,
    db: String,
    transaction: bool,
    modified: usize,
    locked: usize,
    structures: usize,
    isolation: Option<TransactionIsolationLevel>,
    read_only: bool,
    waiting: Vec<u32>,
    gtid_wait: Option<GtidWait>,
}
struct GtidWait {
    assignment: bool,
    sql: Option<String>,
}
#[derive(Default)]
struct State {
    failed_logins: BTreeMap<Account, lockout::Failures>,
    usage: BTreeMap<Account, quotas::Usage>,
    #[cfg(not(target_arch = "wasm32"))]
    started: Option<std::time::Instant>,
    local_admin: Option<Account>,
    users: BTreeMap<Account, User>,
    generation: u64,
    vars: BTreeMap<String, Cell>,
    persisted: BTreeMap<String, String>,
    #[cfg(not(target_arch = "wasm32"))]
    store: Option<storage::Store>,
    variable_sources: BTreeMap<String, &'static str>,
    replica_default: bool,
    startup_disconnect: Option<bool>,
    table_locks: BTreeMap<String, Vec<(Weak<RefCell<Activity>>, bool)>>,
    sessions: Vec<Weak<RefCell<Activity>>>,
    connections: i64,
    questions: i64,
    commands: BTreeMap<&'static str, u64>,
    group: Option<group::Group>,
    replication: Option<ReplicationStatus>,
}
#[derive(Clone)]
pub(super) struct Server {
    handles_expired: bool,
    restricted: bool,
    state: Rc<RefCell<State>>,
    activity: Rc<RefCell<Activity>>,
    account: Option<Account>,
    active: BTreeSet<Account>,
    scope_global: BTreeSet<&'static str>,
    scope_schema: Option<(String, BTreeSet<&'static str>)>,
    role_access: Rc<User>,
}
impl Default for Server {
    fn default() -> Self {
        let mut s = State::default();
        s.vars = restart::defaults();
        s.vars.insert("server_id".into(), Num(1));
        s.vars.insert("port".into(), Num(3306));
        s.vars.insert("gtid_purged".into(), Text(String::new()));
        s.vars.insert("persisted_globals_load".into(), Num(1));
        let mut root = User::default();
        root.grants
            .entry(("*".into(), "*".into()))
            .or_default()
            .insert("ALL PRIVILEGES".into());
        s.users.insert(("root".into(), "localhost".into()), root);
        Self {
            state: Rc::new(RefCell::new(s)),
            activity: Default::default(),
            account: None,
            handles_expired: false,
            restricted: false,
            scope_global: Default::default(),
            scope_schema: None,
            active: Default::default(),
            role_access: Default::default(),
        }
    }
}
impl Server {
    pub(super) fn session(&self) -> Self {
        Self {
            state: self.state.clone(),
            account: self.account.clone(),
            handles_expired: self.handles_expired,
            restricted: self.restricted,
            scope_global: self.scope_global.clone(),
            scope_schema: self.scope_schema.clone(),
            active: Default::default(),
            role_access: Default::default(),
            activity: Default::default(),
        }
    }
    pub(super) fn fork(&self) -> Self {
        let s = self.state.borrow();
        Self {
            state: Rc::new(RefCell::new(State {
                group: s.group.clone(),
                vars: s.vars.clone(),
                persisted: s.persisted.clone(),
                variable_sources: s.variable_sources.clone(),
                replica_default: s.replica_default,
                startup_disconnect: s.startup_disconnect,
                users: s.users.clone(),
                local_admin: s.local_admin.clone(),
                generation: s.generation,
                ..Default::default()
            })),
            ..self.session()
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn binlog_definer(&self) -> String {
        let (user, host) = self
            .account
            .as_ref()
            .map(|(u, h)| (u.as_str(), h.as_str()))
            .unwrap_or(("root", "localhost"));
        format!(
            "`{}`@`{}`",
            user.replace('`', "``"),
            host.replace('`', "``")
        )
    }

    pub(super) fn login_identity(&self) -> String {
        self.activity
            .borrow()
            .account
            .as_ref()
            .map(|(u, h)| format!("{u}@{h}"))
            .unwrap_or_else(|| "root@localhost".into())
    }
    pub(super) fn identity(&self) -> String {
        self.account
            .as_ref()
            .map(|(u, h)| format!("{u}@{h}"))
            .unwrap_or_else(|| "root@localhost".into())
    }
    pub(super) fn count(&self, c: &program::Command, prepared: bool) -> Result<()> {
        use Statement::*;
        let mut s = self.state.borrow_mut();
        s.questions += 1;
        let mut activity = self.activity.borrow_mut();
        activity.questions += 1;
        // COM_STMT_EXECUTE contributes to status counters, but the MySQL
        // hourly statement checks run only for text commands.
        if !prepared {
            if let Some(key) = &self.account {
                s.charge_statement(key, c)?;
            }
        }
        let key = match c {
            program::Command::Sql(stmt, _) => match stmt {
                Query(_) => "Com_select",
                Insert(_) => "Com_insert",
                Update { .. } => "Com_update",
                Delete(_) => "Com_delete",
                Commit { .. } => "Com_commit",
                Rollback { .. } => "Com_rollback",
                _ => return Ok(()),
            },
            _ => return Ok(()),
        };
        *s.commands.entry(key).or_default() += 1;
        *activity.commands.entry(key).or_default() += 1;
        Ok(())
    }
    pub(super) fn observe(&self, db: &Database) {
        if self.activity.borrow().id == 0 {
            db.refresh_thread_settings();
        }
        let mut a = self.activity.borrow_mut();
        if a.id == 0 {
            let mut s = self.state.borrow_mut();
            s.sessions.retain(|w| w.strong_count() > 0);
            s.sessions.push(Rc::downgrade(&self.activity));
            s.connections += 1;
        }
        a.id = db.session_id;
        a.db = db.schema().into();
        a.transaction = db.transaction.is_some();
        if let Some(tx) = &db.transaction {
            a.modified = tx.work.modified;
            a.structures = tx.work.structures() + usize::from(!db.blockers.is_empty());
            a.locked = tx.work.locked + usize::from(!db.blockers.is_empty());
            a.isolation = Some(tx.isolation);
            a.read_only = tx.read_only;
        }
        a.waiting.clone_from(&db.blockers);
        a.account = self.account.clone();
        a.user = self.account.as_ref().map_or("root", |x| &x.0).into();
    }
    pub(super) fn account_connection_limit(&self) -> Option<i64> {
        let state = self.state.borrow();
        let user = state.users.get(self.account.as_ref()?)?;
        (user.max_user_connections != 0).then_some(user.max_user_connections.into())
    }
    pub(super) fn variable(&self, key: &str) -> Option<Cell> {
        self.state.borrow().vars.get(key).cloned()
    }
    pub(crate) fn permits(&self, action: &str, d: &str, t: &str) -> bool {
        self.account
            .as_ref()
            .is_none_or(|a| self.allowed(a, |u| u.permits(action, d, t)))
    }
    pub(super) fn can_event(&self, db: &str) -> bool {
        self.permits("EVENT", db, "*")
    }
    pub(super) fn can_trigger(&self, key: &str) -> bool {
        let (schema, table) = schema::parts(key);
        self.permits("TRIGGER", schema, table)
    }

    // Re-resolve grants and default roles on every firing statement. The
    // invoker's active roles must never supplement the definer's privileges.
    fn missing_definer(&self, account: &Account) -> Option<String> {
        (!self.state.borrow().users.contains_key(account)).then(|| {
            format!(
                "The user specified as a definer ('{}'@'{}') does not exist",
                account.0, account.1
            )
        })
    }

    pub(super) fn definer_note(&self, command: &program::Command) -> Option<String> {
        use program::{Command, Definition};
        let account = match command {
            Command::Sql(Statement::CreateView { .. }, opts) => opts.view_definer.as_ref(),
            Command::Program(definition, ..) => match definition {
                Definition::Define(_, p) => p.security.definer.as_ref(),
                Definition::Function(_, _, _, security) => security.definer.as_ref(),
                Definition::Trigger(_, trigger, _) => trigger.definer.as_ref(),
                Definition::Event(event) => event.definer.as_ref(),
                _ => None,
            },
            _ => None,
        }?;
        self.missing_definer(account)
    }

    pub(super) fn definer_context(&self, account: &Account) -> Result<Self> {
        if let Some(message) = self.missing_definer(account) {
            return Err(format!("1449 HY000 {message}"));
        }
        let mut context = self.clone();
        context.account = Some(account.clone());
        context.scope_global = self.state.borrow().users[account].scope_rights("*");
        context.scope_schema = None;
        context.reset_roles();
        Ok(context)
    }

    pub(super) fn require_execute(&self, kind: &str, key: &str) -> Result<()> {
        require(
            self.can_execute(kind, key),
            "1370 42000 Execute command denied for routine",
        )
    }

    pub(super) fn trigger_context(&self, account: &Account, key: &str) -> Result<Self> {
        let context = self.definer_context(account)?;
        require(
            context.can_trigger(key),
            "1142 42000 TRIGGER command denied for table",
        )?;
        Ok(context)
    }

    pub(super) fn trigger_access<'a>(
        &self,
        key: &str,
        body: Option<&Statement>,
        mut reads: impl Iterator<Item = &'a str>,
        assigns: Option<&str>,
    ) -> Result<()> {
        if self.privileged() {
            return Ok(());
        }
        let denied = "1142 42000 Command denied for table";
        let column = "1143 42000 Command denied for column";
        let (db, table) = schema::parts(key);
        if let Some(stmt) = body {
            let action = match stmt {
                Statement::Insert(_) => "INSERT",
                Statement::Update { .. } => "UPDATE",
                Statement::Delete(_) => "DELETE",
                _ => return Err(DENIED.into()),
            };
            let mut targets = 0;
            let access = visit_relations(stmt, |name| {
                targets += 1;
                let schema = if name.0.len() == 2 {
                    &name.0[0].value
                } else {
                    db
                };
                let target = &name.0.last().unwrap().value;
                if name.0.len() > 2 || !self.permits(action, schema, target) {
                    return ControlFlow::Break(denied);
                }
                if !self.permits("SELECT", schema, target)
                    && visit_expressions(stmt, |expr| {
                        if matches!(expr, Expr::Identifier(_) | Expr::CompoundIdentifier(_)) {
                            ControlFlow::Break(())
                        } else {
                            ControlFlow::Continue(())
                        }
                    })
                    .is_break()
                {
                    return ControlFlow::Break(column);
                }
                ControlFlow::Continue(())
            });
            if let ControlFlow::Break(err) = access {
                return Err(err.into());
            }
            require(targets == 1, denied)?;
        }
        let scope = (db.to_owned(), table.to_owned());
        let permitted = |action: &str, name: &str| {
            self.permits(action, db, table)
                || self.account.as_ref().is_some_and(|account| {
                    self.allowed(account, |user| {
                        user.columns
                            .get(&scope)
                            .and_then(|c| c.get(action))
                            .is_some_and(|fields| {
                                fields.iter().any(|n| n.eq_ignore_ascii_case(name))
                            })
                    })
                })
        };
        require(reads.all(|name| permitted("SELECT", name)), column)?;
        require(assigns.is_none_or(|name| permitted("UPDATE", name)), column)?;
        Ok(())
    }

    pub(super) fn privileged(&self) -> bool {
        self.permits("ALL PRIVILEGES", "*", "*")
    }
}
const DENIED: &str = "1227 42000 Access denied";
const INVALID: &str = "1064 42000 Invalid administrative statement";
fn atom(t: &Token) -> Result<String> {
    match t {
        Token::Word(w) => Ok(w.value.clone()),
        Token::SingleQuotedString(s) | Token::DoubleQuotedString(s) | Token::Number(s, _) => {
            Ok(s.clone())
        }
        Token::Mul => Ok("*".into()),
        _ => Err(INVALID.into()),
    }
}
pub(super) fn account(t: &[Token]) -> Result<(Account, &[Token])> {
    let (u, tail) = t.split_first().ok_or(INVALID)?;
    let u = atom(u)?;
    let (host, rest) = match tail {
        [at, h, r @ ..] if at.to_string() == "@" => (atom(h)?, r),
        [h, r @ ..] if h.to_string().starts_with('@') => (h.to_string()[1..].to_owned(), r),
        _ => ("%".into(), tail),
    };
    require(!u.is_empty() && !host.is_empty(), INVALID)?;
    Ok(((u, host), rest))
}
fn kw(t: &[Token], i: usize) -> String {
    t.get(i).map(word).unwrap_or_default()
}
const WEEK_TYPE: &str = "1232 42000 Incorrect argument type to variable 'default_week_format'";
fn gtid_offset(t: &[Token], name: &str) -> Option<usize> {
    let i = match kw(t, 1).as_str() {
        "SESSION" | "GLOBAL" | "LOCAL" => 2,
        "@@SESSION" | "@@GLOBAL" | "@@LOCAL" if t.get(2) == Some(&Token::Period) => 3,
        key if key.strip_prefix("@@") == Some(name) => return Some(1),
        _ => 1,
    };
    (kw(t, i) == name).then_some(i)
}

// SET ROLE only affects this connection. SET DEFAULT ROLE changes the account.
pub(super) fn account_change(t: &[Token]) -> bool {
    match kw(t, 0).as_str() {
        "CREATE" | "ALTER" | "DROP" => matches!(kw(t, 1).as_str(), "USER" | "ROLE"),
        "RENAME" => kw(t, 1) == "USER",
        "GRANT" | "REVOKE" => true,
        "SET" => kw(t, 1) == "DEFAULT" && kw(t, 2) == "ROLE",
        _ => false,
    }
}

pub(super) fn handles(t: &[Token]) -> bool {
    match kw(t, 0).as_str() {
        "INSTALL" | "UNINSTALL" => kw(t, 1) == "PLUGIN",
        "START" | "STOP" => kw(t, 1) == "GROUP_REPLICATION",
        "CREATE" | "DROP" | "ALTER" => {
            kw(t, 1) == "USER" || kw(t, 1) == "ROLE" && kw(t, 0) != "ALTER"
        }
        "RENAME" => kw(t, 1) == "USER",
        "GRANT" | "REVOKE" => true,
        "FLUSH" => matches!(kw(t, 1).as_str(), "PRIVILEGES" | "USER_RESOURCES"),
        "SET" => {
            matches!(
                kw(t, 1).as_str(),
                "ROLE"
                    | "DEFAULT"
                    | "GLOBAL"
                    | "@@GLOBAL"
                    | "INNODB_LOCK_WAIT_TIMEOUT"
                    | "@@INNODB_LOCK_WAIT_TIMEOUT"
                    | "MAX_EXECUTION_TIME"
                    | "@@MAX_EXECUTION_TIME"
            ) || gtid_offset(t, "DEFAULT_WEEK_FORMAT").is_some()
                || gtid_offset(t, "EVENT_SCHEDULER").is_some()
                || gtid_offset(t, "PASSWORD_HISTORY").is_some()
                || gtid_offset(t, "PASSWORD_REUSE_INTERVAL").is_some()
                || gtid_offset(t, "PASSWORD_REQUIRE_CURRENT").is_some()
                || gtid_offset(t, "DEFAULT_PASSWORD_LIFETIME").is_some()
                || gtid_offset(t, "DISCONNECT_ON_EXPIRED_PASSWORD").is_some()
                || gtid_offset(t, "GTID_PURGED").is_some()
                || gtid_offset(t, "SQL_LOG_BIN").is_some()
                || checks::handles(t)
                || gtid_offset(t, "GTID_NEXT").is_some()
                || matches!(kw(t, 1).as_str(), "PERSIST" | "PERSIST_ONLY")
                || (kw(t, 1) == "SESSION" && kw(t, 2) == "INNODB_LOCK_WAIT_TIMEOUT")
                || (kw(t, 1) == "@@SESSION" && kw(t, 3) == "INNODB_LOCK_WAIT_TIMEOUT")
                || (kw(t, 1) == "SESSION" && kw(t, 2) == "MAX_EXECUTION_TIME")
                || (kw(t, 1) == "@@SESSION" && kw(t, 3) == "MAX_EXECUTION_TIME")
        }
        "RESET" => kw(t, 1) == "PERSIST",
        "SHOW" => {
            matches!(kw(t, 1).as_str(), "GRANTS" | "STATUS" | "PROCESSLIST")
                || kw(t, 1) == "FULL" && kw(t, 2) == "PROCESSLIST"
                || matches!(kw(t, 1).as_str(), "GLOBAL" | "SESSION" | "LOCAL")
                    && matches!(kw(t, 2).as_str(), "STATUS" | "VARIABLES")
        }
        _ => false,
    }
}
fn quote(s: &str) -> String {
    if s == "*" {
        "*".into()
    } else {
        format!("`{}`", s.replace('`', "``"))
    }
}
fn display(k: &Account) -> String {
    format!("{}@{}", quote(&k.0), quote(&k.1))
}
fn pattern(v: &str, p: &str) -> bool {
    let lower = v.to_ascii_lowercase();
    let mut ok = vec![false; lower.len() + 1];
    ok[0] = true;
    for c in p.to_ascii_lowercase().bytes() {
        if c == b'%' {
            for i in 1..ok.len() {
                ok[i] |= ok[i - 1]
            }
        } else {
            for i in (1..ok.len()).rev() {
                ok[i] = ok[i - 1] && (c == b'_' || c == lower.as_bytes()[i - 1])
            }
            ok[0] = false
        }
    }
    ok[lower.len()]
}
impl Database {
    pub(super) fn lock_tables(&mut self, tables: &[LockTable]) -> Result<Value> {
        require(!tables.is_empty(), INVALID)?;
        let mut locked = BTreeMap::new();
        for table in tables {
            let name = self.table_key(&ObjectName(vec![table.table.clone()]))?;
            let (db, table_name) = schema::parts(&name);
            require(
                self.tables.contains_key(&name),
                "1146 42S02 Table doesn't exist",
            )?;
            require(
                self.is_admin()
                    || (self.server.permits("LOCK TABLES", db, table_name)
                        && self.server.permits("SELECT", db, table_name)),
                "1142 42000 LOCK TABLES command denied",
            )?;
            let mode = match table.lock_type {
                LockTableType::Read { .. } => "READ",
                LockTableType::Write { .. } => "WRITE",
            };
            self.check_lock_acquire(&name, mode == "WRITE")?;
            locked.insert(name, mode.to_owned());
        }
        self.release_table_locks();
        {
            let mut state = self.server.state.borrow_mut();
            for (name, mode) in &locked {
                state
                    .table_locks
                    .entry(name.clone())
                    .or_default()
                    .push((Rc::downgrade(&self.server.activity), mode == "WRITE"));
            }
        }
        self.locked_tables = locked;
        Ok(json!({"affectedRows":0}))
    }
    fn check_lock_acquire(&self, name: &str, write: bool) -> Result<()> {
        let mut state = self.server.state.borrow_mut();
        let Some(locks) = state.table_locks.get_mut(name) else {
            return Ok(());
        };
        locks.retain(|(owner, _)| owner.strong_count() > 0);
        let conflict = locks.iter().any(|(owner, other_write)| {
            owner
                .upgrade()
                .is_some_and(|owner| !Rc::ptr_eq(&owner, &self.server.activity))
                && (write || *other_write)
        });
        require(!conflict, "1205 HY000 Lock wait timeout exceeded")
    }
    pub(super) fn release_table_locks(&self) {
        let mut state = self.server.state.borrow_mut();
        for holders in state.table_locks.values_mut() {
            holders.retain(|(owner, _)| {
                owner
                    .upgrade()
                    .is_some_and(|owner| !Rc::ptr_eq(&owner, &self.server.activity))
            });
        }
        state.table_locks.retain(|_, holders| !holders.is_empty());
    }
    fn check_table_lock(&self, name: &str, write: bool) -> Result<()> {
        let own = self.locked_tables.get(name);
        if !self.locked_tables.is_empty() {
            require(
                own.is_some(),
                "1100 HY000 Table was not locked with LOCK TABLES",
            )?;
            require(
                !write || own.is_some_and(|mode| mode == "WRITE"),
                "1099 HY000 Table was locked with a READ lock",
            )?;
        }
        self.check_lock_acquire(name, write)
    }
    pub(super) fn analyze_table(&self, name: &ObjectName, arrays: bool) -> Result<Value> {
        let key = self.table_key(name)?;
        let (db, table_name) = schema::parts(&key);
        require(
            self.tables.contains_key(&key),
            "1146 42S02 Table doesn't exist",
        )?;
        self.check_table_lock(&key, false)?;
        require(
            self.is_admin()
                || (self.server.permits("SELECT", db, table_name)
                    && self.server.permits("INSERT", db, table_name)),
            "1142 42000 ANALYZE command denied",
        )?;
        Ok(self.report(
            &["Table", "Op", "Msg_type", "Msg_text"],
            vec![vec![
                json!(format!("{db}.{table_name}")),
                json!("analyze"),
                json!("status"),
                json!("OK"),
            ]],
            arrays,
        ))
    }
    pub fn lock_wait_seconds(&self) -> u32 {
        self.lock_timeout.unwrap_or_else(|| {
            match self.server.variable("innodb_lock_wait_timeout") {
                Some(Num(n)) => n as u32,
                _ => 50,
            }
        })
    }
    pub fn has_global_privilege(&self, privilege: &str) -> bool {
        self.server.permits(privilege, "*", "*")
    }
    pub fn begin_gtid_wait(&self, assignment: bool, sql: Option<&str>) {
        self.server.activity.borrow_mut().gtid_wait = Some(GtidWait {
            assignment,
            sql: sql.map(str::to_owned),
        });
    }
    pub fn waiting_for_assignment(&self) -> bool {
        self.server
            .activity
            .borrow()
            .gtid_wait
            .as_ref()
            .is_some_and(|w| w.assignment)
    }
    pub fn end_wait(&mut self) {
        self.server.activity.borrow_mut().gtid_wait = None;
        self.blockers.clear();
        self.server.observe(self);
    }
    pub fn is_admin(&self) -> bool {
        self.server.privileged()
    }
    pub fn check_schema(&self, n: &str) -> Result<()> {
        if let Some(a) = &self.server.account {
            require(
                self.server.allowed(a, |u| {
                    u.columns.keys().any(|(db, _)| db == n)
                        || u.routine_grants
                            .keys()
                            .any(|(_, key)| schema::parts(key).0 == n)
                        || u.grants.iter().any(|((d, _), p)| {
                            (d == "*" || d == n) && p.iter().any(|p| p != "USAGE")
                        })
                }),
                "1044 42000 Access denied for database",
            )?;
        }
        Ok(())
    }
    pub(super) fn authorize(&self, c: &program::Command) -> Result<()> {
        let s = &self.server;

        let admin = s.privileged();
        let stmt = match c {
            program::Command::Sql(
                Statement::CreateView {
                    name, or_replace, ..
                },
                opts,
            ) => {
                self.check_write()?;
                return s.authorize_view(&self.table_key(name)?, *or_replace, opts);
            }
            program::Command::Sql(stmt, _) => stmt,
            program::Command::ShowEvents(_) => return Ok(()),
            program::Command::Program(program::Definition::Event(e), ..) => {
                s.authorize_definer(e.definer.as_ref())?;
                require(
                    s.can_event(e.schema.as_deref().unwrap_or(self.schema())),
                    "1044 42000 Access denied for database",
                )?;
                return self.check_write();
            }
            program::Command::Program(program::Definition::Trigger(_, t, _), ..) if !admin => {
                s.authorize_definer(t.definer.as_ref())?;
                s.require_trusted_creator()?;
                require(
                    s.can_trigger(&schema::key(self.schema(), &t.table)),
                    "1142 42000 TRIGGER command denied for table",
                )?;
                return self.check_write();
            }
            // Resolve DROP privileges against the refreshed trigger catalog.
            program::Command::Program(program::Definition::Remove(_, _, true), ..) => {
                return self.check_write();
            }
            program::Command::Program(definition, ..) if !admin => {
                s.authorize_routine(definition, self.schema())?;
                return self.check_write();
            }
            // The prepared command authorizes its own operation at execution.
            program::Command::Control(_) => return Ok(()),
            program::Command::Warnings(_) => return Ok(()),
            _ => {
                require(admin, DENIED)?;
                return self.check_write();
            }
        };
        self.authorize_sql(stmt)
    }

    pub(super) fn authorize_sql(&self, stmt: &Statement) -> Result<()> {
        use Statement::*;
        let s = &self.server;
        let admin = s.privileged();
        let action = match stmt {
            Call(f) => {
                let mut name = f.name.clone();
                let local = table_name(&name)?.value.to_ascii_lowercase();
                name.0.last_mut().unwrap().value = local;
                return s.require_execute("PROCEDURE", &schema::parent(self.schema(), &name)?);
            }
            Query(_) => "SELECT",
            Insert(i) => {
                if i.replace_into || i.on.is_some() {
                    let key = self.table_key(&i.table_name)?;
                    let (db, name) = schema::parts(&key);
                    require(
                        (!i.replace_into || s.permits("DELETE", db, name))
                            && (i.on.is_none() || s.permits("UPDATE", db, name)),
                        "1142 42000 Command denied for table",
                    )?;
                }
                "INSERT"
            }
            Update { .. } => "UPDATE",
            Delete(_) => "DELETE",
            CreateTable(_) => "CREATE",
            AlterTable { .. } => "ALTER",
            Drop {
                object_type: ObjectType::View,
                names,
                ..
            } => {
                self.check_write()?;
                for name in names {
                    let key = self.table_key(name)?;
                    self.check_table_lock(&key, true)?;
                    require(
                        s.view_privilege("DROP", &key),
                        "1142 42000 DROP command denied for view",
                    )?;
                }
                return Ok(());
            }
            Drop { .. } | Truncate { .. } => "DROP",
            StartTransaction { .. }
            | Commit { .. }
            | Rollback { .. }
            | Savepoint { .. }
            | ReleaseSavepoint { .. }
            | SetTransaction { .. }
            | SetVariable { .. }
            | ShowVariables { .. }
            | LockTables { .. }
            | UnlockTables
            | Analyze { .. } => return Ok(()),
            Use(_) => {
                if !admin {
                    return self.check_schema(stmt.to_string()[4..].trim_matches('`'));
                }
                return Ok(());
            }
            ShowCreate { .. } | ShowTables { .. } | ShowColumns { .. } | ShowVariable { .. } => {
                return require(admin, DENIED)
            }
            _ => {
                require(admin, DENIED)?;
                return self.check_write();
            }
        };
        if action != "SELECT" {
            self.check_write()?
        }
        if !admin {
            self.check_references(stmt)?;
        }
        let mut lock_result = Ok(());
        let _ = visit_relations(stmt, |n| {
            if lock_result.is_ok() {
                if let Ok(name) = self.table_key(n) {
                    lock_result = self.check_table_lock(&name, action != "SELECT");
                }
            }
            if lock_result.is_err() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        lock_result?;
        if admin {
            return Ok(());
        }
        if let Some(result) = self.column_access(stmt, action) {
            return result;
        }
        let mut count = 0;
        let check = visit_relations(stmt, |n| {
            count += 1;
            let d = if n.0.len() == 2 {
                &n.0[0].value
            } else {
                self.schema()
            };
            let t = &n.0.last().unwrap().value;
            let own_metadata = action == "SELECT"
                && d.eq_ignore_ascii_case("information_schema")
                && matches!(
                    t.to_ascii_lowercase().as_str(),
                    "views"
                        | "columns"
                        | "character_sets"
                        | "collations"
                        | "collation_character_set_applicability"
                        | "events"
                        | "triggers"
                        | "routines"
                        | "enabled_roles"
                        | "user_attributes"
                        | "user_privileges"
                        | "column_privileges"
                        | "table_privileges"
                        | "schema_privileges"
                );
            let own_metadata = own_metadata
                || (action == "SELECT"
                    && d.eq_ignore_ascii_case("performance_schema")
                    && t.eq_ignore_ascii_case("session_account_connect_attrs"));
            if n.0.len() > 2 || (!own_metadata && !s.permits(action, d, t)) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        require(
            check.is_continue() && (action == "SELECT" || count == 1),
            "1142 42000 Command denied for table",
        )
    }
    pub(super) fn check_write(&self) -> Result<()> {
        let s = &self.server;
        require(
            !self.group_fenced()
                && !matches!(s.variable("super_read_only"), Some(Num(1)))
                && (!matches!(s.variable("read_only"), Some(Num(1)))
                    || s.permits("CONNECTION_ADMIN", "*", "*")),
            "1290 HY000 Server is read only",
        )
    }
    pub(super) fn report(&self, names: &[&str], rows: Vec<Vec<Value>>, arrays: bool) -> Value {
        if self.wire_columns {
            return json!({"columns":names,"rows":rows});
        }
        if arrays {
            return json!({"rows":rows});
        }
        let rows: Vec<Value> = rows
            .into_iter()
            .map(|r| Value::Object(names.iter().map(|s| s.to_string()).zip(r).collect()))
            .collect();
        json!({"rows":rows})
    }
    pub fn sql_log_bin(&self) -> bool {
        !self.log_bin_disabled
    }
    fn set_sql_log_bin(&mut self, args: &[Token]) -> Result<Value> {
        let [Token::Eq, v] = args else {
            return Err(INVALID.into());
        };
        require(["SUPER","SYSTEM_VARIABLES_ADMIN","SESSION_VARIABLES_ADMIN"].iter().any(|p|self.has_global_privilege(p)),
            "1227 42000 Access denied; you need (at least one of) the SUPER, SYSTEM_VARIABLES_ADMIN or SESSION_VARIABLES_ADMIN privilege(s) for this operation")?;
        require(
            self.transaction.is_none(),
            "1694 HY000 Cannot modify @@session.sql_log_bin inside a transaction",
        )?;
        self.log_bin_disabled = !self.boolean_setting("sql_log_bin", v, true)?;
        self.warnings.clear();
        self.has_error = false;
        Ok(json!({"affectedRows":0}))
    }

    fn boolean_setting(&self, name: &str, v: &Token, default: bool) -> Result<bool> {
        let raw = atom(v)?;
        let value = match v {
            Token::Word(_) if raw.eq_ignore_ascii_case("DEFAULT") => return Ok(default),
            Token::Word(_) if raw.starts_with("@@") => self.checked_variable(&raw)?,
            Token::Word(_) if raw.starts_with('@') => {
                self.cache.user_value(&raw.to_ascii_lowercase())?
            }
            Token::Word(_) if raw.eq_ignore_ascii_case("TRUE") => Num(1),
            Token::Word(_) if raw.eq_ignore_ascii_case("FALSE") => Num(0),
            Token::Number(_, _) if raw == "0" => Num(0),
            Token::Number(_, _) if raw == "1" => Num(1),
            _ => Text(raw),
        };
        match value {
            Num(0) => Ok(false),
            Num(1) => Ok(true),
            Text(ref s) if s.eq_ignore_ascii_case("OFF") => Ok(false),
            Text(ref s) if s.eq_ignore_ascii_case("ON") => Ok(true),
            _ => {
                let shown = match value {
                    Text(s) => s,
                    Cell::Null => "NULL".into(),
                    v => v.json().to_string(),
                };
                Err(format!(
                    "1231 42000 Variable '{name}' can't be set to the value of '{shown}'"
                ))
            }
        }
    }

    pub fn gtid_tag(&self) -> Option<&str> {
        self.gtid_tag.as_deref()
    }

    fn set_gtid_next(&mut self, args: &[Token]) -> Result<Value> {
        let [Token::Eq, v] = args else {
            return Err(INVALID.into());
        };
        require(self.transaction.is_none(),"1766 HY000 The system variable gtid_next cannot be set when there is an ongoing transaction")?;
        self.check_gtid_assignment(false)?;
        let value = atom(v)?;
        let admin = [
            "SYSTEM_VARIABLES_ADMIN",
            "SESSION_VARIABLES_ADMIN",
            "REPLICATION_APPLIER",
        ]
        .iter()
        .any(|p| self.has_global_privilege(p));
        let tag = if let Some((_, tag)) = value
            .split_once(':')
            .filter(|(m, _)| m.eq_ignore_ascii_case("AUTOMATIC"))
        {
            let tag = tag.trim();
            require(
                (1..=32).contains(&tag.len())
                    && tag.bytes().enumerate().all(|(i, c)| {
                        c == b'_' || c.is_ascii_alphabetic() || i > 0 && c.is_ascii_digit()
                    }),
                &format!("1774 HY000 Malformed GTID specification '{value}'"),
            )?;
            require(admin && self.has_global_privilege("TRANSACTION_GTID_TAG"),"6038 HY000 Access denied; you need the TRANSACTION_GTID_TAG and at least one of the: SYSTEM_VARIABLES_ADMIN, SESSION_VARIABLES_ADMIN or REPLICATION_APPLIER privilege(s) for this operation")?;
            Some(tag.to_ascii_lowercase())
        } else {
            require(admin,"1227 42000 Access denied; you need (at least one of) the SUPER, SYSTEM_VARIABLES_ADMIN, SESSION_VARIABLES_ADMIN or REPLICATION_APPLIER privilege(s) for this operation")?;
            require(!value.eq_ignore_ascii_case("ANONYMOUS"),"1782 HY000 @@SESSION.GTID_NEXT cannot be set to ANONYMOUS when @@GLOBAL.GTID_MODE = ON")?;
            if !value.eq_ignore_ascii_case("AUTOMATIC")
                && !matches!(v,Token::Word(w) if w.quote_style.is_none() && value.eq_ignore_ascii_case("DEFAULT"))
            {
                if value.contains(':') {
                    let (sid, sequence) = gtid::single(&value)?;
                    if sid.contains(':') {
                        require(
                            self.has_global_privilege("TRANSACTION_GTID_TAG"),
                            "6038 HY000 Access denied for tagged GTID",
                        )?;
                    }
                    self.assign_explicit(sid, sequence)?;
                    return Ok(json!({"affectedRows":0}));
                }
                return Err(format!("1774 HY000 Malformed GTID specification '{value}'").into());
            }
            None
        };
        self.explicit = None;
        self.gtid_tag = tag;
        Ok(json!({"affectedRows":0}))
    }

    fn routine_exists(&self, kind: &str, key: &str) -> bool {
        if kind == "PROCEDURE" {
            self.procedures.contains_key(key)
        } else {
            self.routines.contains_key(key)
        }
    }
    pub(super) fn prune_routine_grants(&self, dropped: Option<(&str, String)>) {
        if dropped.is_some()
            && matches!(
                self.server.variable("automatic_sp_privileges"),
                Some(Num(0))
            )
        {
            return;
        }
        let mut state = self.server.state.borrow_mut();
        let mut changed = false;
        for user in state.users.values_mut() {
            let old = user.routine_grants.len();
            user.routine_grants.retain(|(kind, key), _| match &dropped {
                Some((k, n)) => kind != k || key != n,
                None => self.routine_exists(kind, key),
            });
            changed |= user.routine_grants.len() != old;
        }
        if changed {
            state.generation += 1;
        }
    }
    pub(super) fn admin(&mut self, t: &[Token], arrays: bool) -> Result<Value> {
        let op = kw(t, 0);
        let kind = kw(t, 1);
        match (op.as_str(), kind.as_str()) {
            ("INSTALL" | "UNINSTALL", "PLUGIN") => return self.group_plugin(t),
            ("START" | "STOP", "GROUP_REPLICATION") => return self.group_control(t),
            ("SET", "GLOBAL" | "@@GLOBAL")
                if kw(t, if kind == "GLOBAL" { 2 } else { 3 })
                    .starts_with("GROUP_REPLICATION_") =>
            {
                return self.set_global(t)
            }
            _ => {}
        }
        if matches!(op.as_str(), "GRANT" | "REVOKE")
            && !t.iter().any(|v| v.to_string().eq_ignore_ascii_case("ON"))
            || matches!(op.as_str(), "CREATE" | "DROP" | "SET") && kind == "ROLE"
            || op == "SET" && kind == "DEFAULT"
        {
            return self.role_command(t);
        }
        if op == "SHOW" {
            return self.show_admin(t, arrays);
        }
        if op == "RESET" && kind == "PERSIST" {
            return self.reset_persist(t);
        }
        if op == "SET" && matches!(kind.as_str(), "PERSIST" | "PERSIST_ONLY") {
            self.check_persist_privileges(kind == "PERSIST_ONLY")?;
            return self.set_global(t);
        }
        if op == "SET" {
            if gtid_offset(t, "DISCONNECT_ON_EXPIRED_PASSWORD").is_some() {
                return Err(
                    "1238 HY000 Variable 'disconnect_on_expired_password' is a read only variable"
                        .into(),
                );
            }
            for name in [
                "PASSWORD_HISTORY",
                "PASSWORD_REUSE_INTERVAL",
                "PASSWORD_REQUIRE_CURRENT",
                "DEFAULT_PASSWORD_LIFETIME",
            ] {
                if gtid_offset(t, name).is_some() {
                    if !matches!(kind.as_str(), "GLOBAL" | "@@GLOBAL") {
                        return Err(format!("1229 HY000 Variable '{}' is a GLOBAL variable and should be set with SET GLOBAL", name.to_ascii_lowercase()));
                    }
                    require(
                        self.has_global_privilege("SYSTEM_VARIABLES_ADMIN")
                            || self.has_global_privilege("SUPER"),
                        DENIED,
                    )?;
                    return self.set_global(t);
                }
            }
            if gtid_offset(t, "EVENT_SCHEDULER").is_some() {
                require(matches!(kind.as_str(),"GLOBAL"|"@@GLOBAL"),"1229 HY000 Variable 'event_scheduler' is a GLOBAL variable and should be set with SET GLOBAL")?;
                require(self.has_global_privilege("SYSTEM_VARIABLES_ADMIN"), DENIED)?;
                return self.set_global(t);
            }
            if gtid_offset(t, "GTID_PURGED").is_some() {
                require(matches!(kind.as_str(),"GLOBAL"|"@@GLOBAL"),"1229 HY000 Variable 'gtid_purged' is a GLOBAL variable and should be set with SET GLOBAL")?;
                return Err("1295 HY000 GTID_PURGED requires the native binary log".into());
            }
            if checks::handles(t) {
                return self.set_checks(t);
            }
            if let Some(i) = gtid_offset(t, "SQL_LOG_BIN") {
                require(!matches!(kind.as_str(),"GLOBAL"|"@@GLOBAL"),"1228 HY000 Variable 'sql_log_bin' is a SESSION variable and can't be used with SET GLOBAL")?;
                return self.set_sql_log_bin(&t[i + 1..]);
            }
            if let Some(i) = gtid_offset(t, "GTID_NEXT") {
                require(!matches!(kind.as_str(),"GLOBAL"|"@@GLOBAL"),"1228 HY000 Variable 'gtid_next' is a SESSION variable and can't be used with SET GLOBAL")?;
                return self.set_gtid_next(&t[i + 1..]);
            }
        }
        if op == "SET" && !matches!(kind.as_str(), "GLOBAL" | "@@GLOBAL") {
            if let Some(i) = gtid_offset(t, "DEFAULT_WEEK_FORMAT") {
                let n = match &t[i + 1..] {
                    [Token::Eq, v] if word(v) == "DEFAULT" => i64::from(self.default_week_format()),
                    [Token::Eq, Token::Number(n, _)] => n.parse::<i64>().map_err(|_| WEEK_TYPE)?,
                    [Token::Eq, Token::Minus, Token::Number(n, _)] => {
                        -n.parse::<i64>().map_err(|_| WEEK_TYPE)?
                    }
                    [Token::Eq, _] => return Err(WEEK_TYPE.into()),
                    _ => return Err(INVALID.into()),
                };
                if !(0..=7).contains(&n) {
                    self.warnings.push((
                        1292,
                        format!("Truncated incorrect default_week_format value: '{n}'"),
                    ));
                }
                self.week_format = n.clamp(0, 7) as u8;
                return Ok(json!({"affectedRows":0}));
            }
            let offset = match kind.as_str() {
                "SESSION" => 2,
                "@@SESSION" => 3,
                _ => 1,
            };
            let [_, Token::Eq, v] = &t[offset..] else {
                return Err(INVALID.into());
            };
            let name = atom(&t[offset])?
                .trim_start_matches('@')
                .to_ascii_lowercase();
            let n = atom(v)?
                .parse::<u32>()
                .map_err(|_| "1231 42000 Invalid timeout")?;
            if name == "max_execution_time" {
                self.max_execution_time = n;
            } else {
                require((1..=1073741824).contains(&n), "1231 42000 Invalid timeout")?;
                self.lock_timeout = Some(n);
            }
            return Ok(json!({"affectedRows":0}));
        }
        let delegate = matches!(op.as_str(), "GRANT" | "REVOKE");
        if op == "FLUSH" {
            require(t.len() == 2, INVALID)?;
            require(
                self.is_admin() || self.server.permits("RELOAD", "*", "*"),
                DENIED,
            )?;
            if self.transaction.is_some() {
                self.finish_pending()?;
            }
            let mut state = self.server.state.borrow_mut();
            state.usage.clear();
            if kw(t, 1) == "PRIVILEGES" {
                state.failed_logins.clear();
            }
            return Ok(json!({"affectedRows":0}));
        }
        if op == "ALTER" && kind == "USER" {
            let (_, rest) = account(&t[2..])?;
            if kw(rest, 0) == "DEFAULT" && kw(rest, 1) == "ROLE" {
                let mut set = vec![Token::make_keyword("SET")];
                set.extend_from_slice(rest);
                set.push(Token::make_keyword("TO"));
                set.extend_from_slice(&t[2..t.len() - rest.len()]);
                return self.role_command(&set);
            }
        }
        let administrator = self.is_admin()
            || kind == "USER" && self.has_global_privilege("CREATE USER");
        require(
            administrator || delegate || self.server.changes_own_password(t),
            DENIED,
        )?;
        if op == "SET" {
            return self.set_global(t);
        }
        self.check_write()?;
        if self.transaction.is_some() {
            self.finish_pending()?
        }
        self.require_writable_ddl()?;
        if delegate {
            if let Some(on) = t.iter().position(|x| word(x) == "ON") {
                if matches!(kw(t, on + 1).as_str(), "PROCEDURE" | "FUNCTION") {
                    return self.change_routine_grants(t, on, op == "GRANT");
                }
            }
        }
        if kind == "USER" && op != "ALTER" || delegate && t.contains(&Token::LParen) {
            self.refresh();
        }
        let mut s = self.server.state.borrow_mut();
        if op == "RENAME" {
            let pairs = users::rename_pairs(&t[2..])?;
            let mut notes = Vec::new();
            for (old, new) in &pairs {
                s.can_manage(&self.server, old)?;
                self.definer_warnings(old, &mut notes);
                self.definer_warnings(new, &mut notes);
            }
            s.rename_users(pairs)?;
            self.warnings = notes;
            self.has_error = false;
        } else if kind == "USER" {
            let (changed, notes) = s.change_users(&op, &t[2..], self, administrator)?;
            self.warnings = notes;
            self.has_error = false;
            if !changed {
                return Ok(json!({"affectedRows":0}));
            }
        } else {
            let on = t.iter().position(|x| word(x) == "ON").ok_or(INVALID)?;
            let (scope, target) = match &t[on + 1..] {
                [db, Token::Period, table, tail @ ..] => ((atom(db)?, atom(table)?), tail),
                [table, tail @ ..] if !self.schema().is_empty() => {
                    ((self.schema().to_owned(), atom(table)?), tail)
                }
                _ => return Err(INVALID.into()),
            };
            require(
                on > 1 && kw(target, 0) == if op == "GRANT" { "TO" } else { "FROM" },
                INVALID,
            )?;
            let (key, tail) = account(&target[1..])?;
            let (whole, mut column_rights) = columns::parse(&t[1..on])?;
            if !column_rights.is_empty() {
                self.validate_columns(&scope, &mut column_rights)?;
            }
            let mut rights = BTreeSet::new();
            for p in whole {
                let p = if p == "ALL" {
                    "ALL PRIVILEGES".to_owned()
                } else {
                    p
                };
                require(
                    matches!(
                        p.as_str(),
                        "ALL PRIVILEGES"
                            | "USAGE"
                            | "SELECT"
                            | "INSERT"
                            | "UPDATE"
                            | "DELETE"
                            | "CREATE"
                            | "ALTER"
                            | "DROP"
                            | "LOCK TABLES"
                            | "REFERENCES"
                            | "CREATE VIEW"
                            | "SHOW VIEW"
                            | "EVENT"
                            | "TRIGGER"
                            | "EXECUTE"
                            | "CREATE ROUTINE"
                            | "ALTER ROUTINE"
                            | "PROCESS"
                            | "REPLICATION SLAVE"
                            | "REPLICATION CLIENT"
                            | "BINLOG_ADMIN"
                            | "TRANSACTION_GTID_TAG"
                            | "SYSTEM_VARIABLES_ADMIN"
                            | "PERSIST_RO_VARIABLES_ADMIN"
                            | "SESSION_VARIABLES_ADMIN"
                            | "REPLICATION_APPLIER"
                            | "REPLICATION_SLAVE_ADMIN"
                            | "GROUP_REPLICATION_ADMIN"
                            | "GROUP_REPLICATION_STREAM"
                            | "RELOAD"
                            | "CONNECTION_ADMIN"
                            | "SYSTEM_USER"
                            | "CREATE USER"
                            | "CREATE ROLE"
                            | "DROP ROLE"
                            | "ROLE_ADMIN"
                            | "SET_ANY_DEFINER"
                            | "ALLOW_NONEXISTENT_DEFINER"
                            | "GRANT OPTION"
                    ),
                    INVALID,
                )?;
                require(
                    p != "EVENT" || scope.1 == "*",
                    "1144 42000 Illegal GRANT/REVOKE command",
                )?;
                if matches!(
                    p.as_str(),
                    "CONNECTION_ADMIN"
                        | "SYSTEM_USER"
                        | "CREATE USER"
                        | "CREATE ROLE"
                        | "DROP ROLE"
                        | "ROLE_ADMIN"
                        | "SET_ANY_DEFINER"
                        | "ALLOW_NONEXISTENT_DEFINER"
                        | "BINLOG_ADMIN"
                        | "TRANSACTION_GTID_TAG"
                        | "SYSTEM_VARIABLES_ADMIN"
                        | "PERSIST_RO_VARIABLES_ADMIN"
                        | "SESSION_VARIABLES_ADMIN"
                        | "REPLICATION_APPLIER"
                        | "REPLICATION_SLAVE_ADMIN"
                        | "GROUP_REPLICATION_ADMIN"
                        | "GROUP_REPLICATION_STREAM"
                        | "RELOAD"
                        | "REPLICATION CLIENT"
                        | "REPLICATION SLAVE"
                ) {
                    require(
                        scope.0 == "*" && scope.1 == "*",
                        "1221 HY000 Incorrect usage of DB GRANT and GLOBAL PRIVILEGES",
                    )?;
                }
                require(
                    !routines::RIGHTS.contains(&p.as_str()) || scope.1 == "*",
                    "1144 42000 Illegal GRANT/REVOKE command",
                )?;
                rights.insert(p);
            }
            if !tail.is_empty() {
                require(
                    op == "GRANT"
                        && tail.len() == 3
                        && kw(tail, 0) == "WITH"
                        && kw(tail, 1) == "GRANT"
                        && kw(tail, 2) == "OPTION",
                    INVALID,
                )?;
                rights.insert("GRANT OPTION".into());
            }
            if let Some(actor) = &self.server.account {
                let a = s.users.get(actor).ok_or(DENIED)?;
                require(
                    (a.permits("ALL PRIVILEGES", "*", "*")
                        || a.grants.iter().any(|((d, t), rights)| {
                            (d == "*" || d == &scope.0)
                                && (t == "*" || t == &scope.1)
                                && rights.contains("GRANT OPTION")
                        }))
                        && column_rights.iter().all(|(p, fields)| {
                            a.permits(p, &scope.0, &scope.1)
                                || a.columns
                                    .get(&scope)
                                    .and_then(|c| c.get(p))
                                    .is_some_and(|allowed| fields.is_subset(allowed))
                        })
                        && rights.iter().all(|privilege| {
                            privilege == "GRANT OPTION" || a.permits(privilege, &scope.0, &scope.1)
                        }),
                    DENIED,
                )?;
            }
            s.can_manage(&self.server, &key)?;
            let u = s.users.get_mut(&key).ok_or("1410 42000 Unknown account")?;
            if op == "GRANT" {
                u.change_columns(&scope, column_rights, &rights, true)?;
                u.grants.entry(scope).or_default().extend(rights)
            } else {
                let mut updated = u
                    .grants
                    .get(&scope)
                    .ok_or("1141 42000 No such grant")?
                    .clone();
                let current = &mut updated;
                if rights.contains("ALL PRIVILEGES") {
                    current.clear()
                } else {
                    if current.remove("ALL PRIVILEGES") {
                        current.extend(
                            [
                                "SELECT", "INSERT", "UPDATE", "DELETE", "CREATE", "ALTER", "DROP",
                            ]
                            .map(String::from),
                        );
                        if scope.1 == "*" {
                            current.extend(routines::RIGHTS.map(String::from));
                        }
                    }
                    require(
                        rights.iter().all(|p| {
                            current.contains(p)
                                || u.columns.get(&scope).is_some_and(|c| c.contains_key(p))
                        }),
                        "1141 42000 No such grant",
                    )?;
                    current.retain(|x| !rights.contains(x))
                }
                u.change_columns(&scope, column_rights, &rights, false)?;
                if current.is_empty() && !u.columns.contains_key(&scope) {
                    u.grants.remove(&scope);
                } else {
                    u.grants.insert(scope, updated);
                }
            }
        }
        s.generation += 1;
        Ok(json!({"affectedRows":0}))
    }
    fn set_global(&mut self, t: &[Token]) -> Result<Value> {
        let scope = kw(t, 1);
        let start = if scope != "@@GLOBAL" {
            2
        } else {
            require(t.get(2) == Some(&Token::Period), INVALID)?;
            3
        };
        let (k, v, negative) = match &t[start..] {
            [k, Token::Eq, v] => (k, v, false),
            [k, Token::Eq, Token::Minus, v @ Token::Number(_, _)]
                if matches!(
                    word(k).as_str(),
                    "DEFAULT_WEEK_FORMAT"
                        | "DEFAULT_PASSWORD_LIFETIME"
                        | "PASSWORD_HISTORY"
                        | "PASSWORD_REUSE_INTERVAL"
                ) =>
            {
                (k, v, true)
            }
            _ => return Err(INVALID.into()),
        };
        let key = atom(k)?.to_ascii_lowercase();
        if key.starts_with("group_replication_") {
            return self.group_setting(key, v, &scope);
        }
        let mut raw = atom(v)?.to_ascii_uppercase();
        if negative {
            raw.insert(0, '-');
        }
        if key == "disconnect_on_expired_password" && scope != "PERSIST_ONLY" {
            return Err(
                "1238 HY000 Variable 'disconnect_on_expired_password' is a read only variable"
                    .into(),
            );
        }
        if key == "event_scheduler" {
            let enabled = self.boolean_setting(&key, v, true)?;
            #[cfg(target_arch = "wasm32")]
            require(
                !enabled,
                "1235 42000 Event scheduler requires the native server",
            )?;
            let mut s = self.server.state.borrow_mut();
            let value = if enabled { "ON" } else { "OFF" };
            if matches!(scope.as_str(), "PERSIST" | "PERSIST_ONLY") {
                s.persist(|records| {
                    records.insert(key.clone(), value.into());
                })?;
            }
            if scope != "PERSIST_ONLY" {
                s.set_runtime(key, Text(value.into()));
            }
            self.warnings.clear();
            self.has_error = false;
            return Ok(json!({"affectedRows":0}));
        }
        let (min, max) = restart::bounds(&key, scope == "PERSIST_ONLY")
            .ok_or("1193 HY000 Unknown or immutable global variable")?;
        let mut value = match raw.as_str() {
            _ if key == "default_week_format"
                && word(v) != "DEFAULT"
                && !matches!(v,Token::Number(n,_) if n.parse::<i64>().is_ok()) =>
            {
                return Err(WEEK_TYPE.into())
            }
            _ if key == "password_require_current" => self.boolean_setting(&key, v, false)? as i64,
            _ if key == "disconnect_on_expired_password" => {
                self.boolean_setting(&key, v, true)? as i64
            }
            "DEFAULT"
                if matches!(
                    key.as_str(),
                    "default_week_format"
                        | "default_password_lifetime"
                        | "password_history"
                        | "password_reuse_interval"
                ) && word(v) == "DEFAULT" =>
            {
                0
            }
            _ if matches!(key.as_str(), "foreign_key_checks" | "unique_checks") => {
                self.boolean_setting(&key, v, true)? as i64
            }
            "ON" | "TRUE" if max == 1 => 1,
            "OFF" | "FALSE" if max == 1 => 0,
            _ => raw.parse::<i64>().map_err(|_| "1231 42000 Invalid value")?,
        };
        self.warnings.clear();
        self.has_error = false;
        if matches!(
            key.as_str(),
            "default_week_format"
                | "replica_net_timeout"
                | "default_password_lifetime"
                | "password_history"
                | "password_reuse_interval"
        ) && !(min..=max).contains(&value)
        {
            self.warnings
                .push((1292, format!("Truncated incorrect {key} value: '{value}'")));
            value = value.clamp(min, max);
        }
        require(
            (min..=max).contains(&value),
            "1231 42000 Invalid global variable value",
        )?;
        let mut s = self.server.state.borrow_mut();
        if matches!(scope.as_str(), "PERSIST" | "PERSIST_ONLY") {
            let stored = if max == 1 {
                if value == 0 {
                    "OFF".into()
                } else {
                    "ON".into()
                }
            } else {
                value.to_string()
            };
            s.persist(|records| {
                records.insert(key.clone(), stored);
            })?;
            if scope == "PERSIST_ONLY" {
                return Ok(json!({"affectedRows":0}));
            }
        }
        if key == "replica_net_timeout"
            && s.replication
                .as_ref()
                .is_some_and(|r| i64::from(r.options.heartbeat_ms) > value * 1000)
        {
            self.warnings
                .push((1704, replication::HEARTBEAT_TIMEOUT.into()));
        }
        s.set_runtime(key, Num(value));
        Ok(json!({"affectedRows":0}))
    }
    pub(super) fn default_week_format(&self) -> u8 {
        match self.server.variable("default_week_format") {
            Some(Num(value)) => value as u8,
            _ => 0,
        }
    }
    pub(super) fn default_execution_time(&self) -> u32 {
        match self.server.variable("max_execution_time") {
            Some(Num(value)) => value as u32,
            _ => 0,
        }
    }
    fn check_persist_privileges(&self, read_only: bool) -> Result<()> {
        let admin = self.has_global_privilege("SYSTEM_VARIABLES_ADMIN");
        if read_only {
            require(admin && self.has_global_privilege("PERSIST_RO_VARIABLES_ADMIN"),
                "3630 42000 Access denied; you need SYSTEM_VARIABLES_ADMIN and PERSIST_RO_VARIABLES_ADMIN privileges for this operation")
        } else {
            require(admin || self.has_global_privilege("SUPER"), DENIED)
        }
    }

    fn reset_persist(&mut self, t: &[Token]) -> Result<Value> {
        let (name, optional) = match t {
            [_, _, condition, exists, key]
                if word(condition) == "IF" && word(exists) == "EXISTS" =>
            {
                (Some(atom(key)?.to_ascii_lowercase()), true)
            }
            [_, _, key] => (Some(atom(key)?.to_ascii_lowercase()), false),
            [_, _] => (None, false),
            _ => return Err(INVALID.into()),
        };
        {
            let state = self.server.state.borrow();
            if let Some(key) = &name {
                if !state.persisted.contains_key(key) {
                    require(optional, "3615 HY000 Variable not found")?;
                    return Ok(json!({"affectedRows":0}));
                }
            }
            // Resetting a dynamic setting requires only SYSTEM_VARIABLES_ADMIN,
            // even when it was staged using PERSIST_ONLY. Check the full set
            // before clearing anything on an unqualified RESET.
            let read_only = |key: &str| {
                matches!(
                    key,
                    "disconnect_on_expired_password" | "innodb_log_file_size"
                )
            };
            if name.is_none() && state.persisted.keys().any(|k| !read_only(k)) {
                self.check_persist_privileges(false)?;
            }
            self.check_persist_privileges(match &name {
                Some(key) => read_only(key),
                None => state.persisted.keys().any(|k| read_only(k)),
            })?;
        }
        self.server.state.borrow_mut().persist(|records| {
            if let Some(key) = name {
                records.remove(&key);
            } else {
                records.clear();
            }
        })?;
        Ok(json!({"affectedRows":0}))
    }
    fn variable_text(key: &str, value: Cell) -> String {
        match value {
            Num(n)
                if matches!(
                    key,
                    "read_only"
                        | "password_require_current"
                        | "disconnect_on_expired_password"
                        | "group_replication_bootstrap_group"
                        | "group_replication_recovery_get_public_key"
                        | "group_replication_start_on_boot"
                        | "group_replication_single_primary_mode"
                        | "performance_schema"
                        | "persisted_globals_load"
                        | "super_read_only"
                        | "transaction_read_only"
                        | "sql_log_bin"
                        | "local_infile"
                        | "autocommit"
                        | "foreign_key_checks"
                        | "unique_checks"
                ) =>
            {
                if n == 0 {
                    "OFF".into()
                } else {
                    "ON".into()
                }
            }
            Text(v) => v,
            _ => value.json().to_string(),
        }
    }
    fn show_admin(&self, t: &[Token], arrays: bool) -> Result<Value> {
        let s = self.server.state.borrow();
        if kw(t, 1) == "GRANTS" {
            let k = if t.len() == 2 {
                self.server
                    .account
                    .clone()
                    .unwrap_or_else(|| ("root".into(), "localhost".into()))
            } else {
                require(kw(t, 2) == "FOR", INVALID)?;
                let (k, tail) = account(&t[3..])?;
                require(tail.is_empty(), INVALID)?;
                k
            };
            require(
                self.is_admin() || Some(&k) == self.server.account.as_ref(),
                DENIED,
            )?;
            let user = s.users.get(&k).ok_or("1141 42000 No such grant")?;
            let mut rows = vec![];
            if !user.grants.contains_key(&("*".into(), "*".into())) {
                rows.push(vec![json!(format!(
                    "GRANT USAGE ON *.* TO {}",
                    display(&k)
                ))])
            }
            for ((db, table), rights) in &user.grants {
                let list = columns::render(
                    rights
                        .iter()
                        .filter(|p| p.as_str() != "GRANT OPTION")
                        .cloned(),
                    user.columns.get(&(db.clone(), table.clone())),
                );
                let option = if rights.contains("GRANT OPTION") {
                    " WITH GRANT OPTION"
                } else {
                    ""
                };
                rows.push(vec![json!(format!(
                    "GRANT {list} ON {}.{} TO {}{option}",
                    quote(db),
                    quote(table),
                    display(&k)
                ))])
            }
            for ((kind, key), rights) in &user.routine_grants {
                let list = routines::RIGHTS
                    .into_iter()
                    .filter(|p| rights.contains(p))
                    .collect::<Vec<_>>()
                    .join(", ");
                let (db, routine) = schema::parts(key);
                rows.push(vec![json!(format!(
                    "GRANT {list} ON {kind} {}.{} TO {}",
                    quote(db),
                    quote(routine),
                    display(&k)
                ))]);
            }
            for admin in [false, true] {
                let roles = user
                    .roles
                    .iter()
                    .filter(|(_, v)| **v == admin)
                    .map(|(k, _)| display(k))
                    .collect::<Vec<_>>();
                if !roles.is_empty() {
                    rows.push(vec![json!(format!(
                        "GRANT {} TO {}{}",
                        roles.join(","),
                        display(&k),
                        if admin { " WITH ADMIN OPTION" } else { "" }
                    ))])
                }
            }
            return Ok(self.report(&[&format!("Grants for {}@{}", k.0, k.1)], rows, arrays));
        }
        let full = kw(t, 1) == "FULL";
        if kw(t, 1 + usize::from(full)) == "PROCESSLIST" {
            require(t.len() == 2 + usize::from(full), INVALID)?;
            let rows = self
                .processes()
                .into_iter()
                .map(|mut r| {
                    if !full {
                        if let Text(sql) = &mut r[7] {
                            *sql = sql.chars().take(100).collect();
                        }
                    }
                    r.iter().map(Cell::json).collect()
                })
                .collect();
            return Ok(self.report(
                &[
                    "Id", "User", "Host", "db", "Command", "Time", "State", "Info",
                ],
                rows,
                arrays,
            ));
        }
        let global = kw(t, 1) == "GLOBAL";
        let i = if matches!(kw(t, 1).as_str(), "GLOBAL" | "SESSION" | "LOCAL") {
            2
        } else {
            1
        };
        let (filter, exact) = match &t[i + 1..] {
            [] => ("%".into(), false),
            [l, v] if word(l) == "LIKE" => (atom(v)?, false),
            [w, k, op, v]
                if word(w) == "WHERE"
                    && atom(k)?.eq_ignore_ascii_case("variable_name")
                    && (*op == Token::Eq || word(op) == "LIKE") =>
            {
                (atom(v)?, *op == Token::Eq)
            }
            _ => return Err(INVALID.into()),
        };
        let values = if kw(t, i) == "STATUS" {
            s.status((!global).then_some(&*self.server.activity.borrow()))
        } else {
            self.variables(&filter, global)
        };
        let rows = values
            .into_iter()
            .filter(|(k, _)| {
                if exact {
                    k.eq_ignore_ascii_case(&filter)
                } else {
                    pattern(k, &filter)
                }
            })
            .map(|(k, v)| vec![json!(k), json!(v)])
            .collect();
        Ok(self.report(&["Variable_name", "Value"], rows, arrays))
    }
    fn variables(&self, filter: &str, global: bool) -> Vec<(String, String)> {
        let s = self.server.state.borrow();
        let scope = if global { "global" } else { "session" };
        let mut names = s.vars.keys().cloned().collect::<BTreeSet<_>>();
        names.extend(
            [
                "version",
                "version_comment",
                "gtid_owned",
                "socket",
                "lower_case_table_names",
                "max_allowed_packet",
                "wait_timeout",
                "interactive_timeout",
                "auto_increment_increment",
                "performance_schema",
                "init_connect",
                "license",
                "net_write_timeout",
                "transaction_isolation",
                "transaction_read_only",
                "autocommit",
                "character_set_server",
                "character_set_client",
                "character_set_results",
                "character_set_connection",
                "collation_connection",
                "foreign_key_checks",
                "unique_checks",
                "hostname",
                "collation_server",
                "sql_mode",
                "system_time_zone",
            ]
            .map(String::from),
        );
        if !global {
            names.insert("gtid_next".into());
            names.insert("sql_log_bin".into());
        }
        if !filter.contains('%') {
            names.insert(filter.to_ascii_lowercase());
        }
        names
            .into_iter()
            .filter_map(|k| {
                self.variable(&format!("@@{scope}.{k}")).map(|v| {
                    let val = Self::variable_text(&k, v);
                    (k, val)
                })
            })
            .collect()
    }
    fn processes(&self) -> Vec<Row> {
        self.process_rows(self.server.permits("PROCESS", "*", "*"))
    }
    fn process_rows(&self, all: bool) -> Vec<Row> {
        self.server
            .state
            .borrow()
            .sessions
            .iter()
            .filter_map(Weak::upgrade)
            .filter_map(|r| {
                let a = r.borrow();
                let me = a.id == self.session_id;
                if !all && !me {
                    return None;
                }
                Some(vec![
                    Num(a.id as i64),
                    Text(a.user.clone()),
                    Text("localhost".into()),
                    Text(a.db.clone()),
                    Text(
                        if me || !a.waiting.is_empty() || a.gtid_wait.is_some() {
                            "Query"
                        } else {
                            "Sleep"
                        }
                        .into(),
                    ),
                    Num(0),
                    Text(
                        if a.gtid_wait.is_some() {
                            "Waiting for GTID to be committed"
                        } else if !a.waiting.is_empty() {
                            "Waiting for row lock"
                        } else {
                            ""
                        }
                        .into(),
                    ),
                    a.gtid_wait
                        .as_ref()
                        .and_then(|w| w.sql.clone())
                        .map_or(Null, Text),
                ])
            })
            .collect()
    }
    pub(crate) fn system_table(&self, kind: &str) -> Result<Option<Table>> {
        let s = self.server.state.borrow();
        let (names, rows): (&[&str], Vec<Row>) = match kind.to_ascii_lowercase().as_str() {
            "plugins" => (
                &[
                    "PLUGIN_NAME",
                    "PLUGIN_VERSION",
                    "PLUGIN_STATUS",
                    "PLUGIN_TYPE",
                    "PLUGIN_LIBRARY",
                    "LOAD_OPTION",
                ],
                s.group
                    .iter()
                    .map(|_| {
                        [
                            "group_replication",
                            "1.1",
                            "ACTIVE",
                            "GROUP REPLICATION",
                            "group_replication.so",
                            "ON",
                        ]
                        .into_iter()
                        .map(|v| Text(v.into()))
                        .collect()
                    })
                    .collect(),
            ),
            "performance_schema.replication_group_members"
            | "performance_schema.replication_group_member_stats" => {
                let stats =
                    kind.eq_ignore_ascii_case("performance_schema.replication_group_member_stats");
                require(
                    self.server.permits(
                        "SELECT",
                        "performance_schema",
                        if stats {
                            "replication_group_member_stats"
                        } else {
                            "replication_group_members"
                        },
                    ),
                    DENIED,
                )?;
                s.group_rows(self.version, stats)
            }
            "mysql.role_edges" | "mysql.default_roles" => {
                let edges = kind.eq_ignore_ascii_case("mysql.role_edges");
                require(
                    self.server.permits(
                        "SELECT",
                        "mysql",
                        if edges { "role_edges" } else { "default_roles" },
                    ),
                    DENIED,
                )?;
                let mut rows = vec![];
                for ((u, h), user) in &s.users {
                    for ((r, host), admin) in &user.roles {
                        if edges {
                            rows.push(vec![
                                Text(host.clone()),
                                Text(r.clone()),
                                Text(h.clone()),
                                Text(u.clone()),
                                Text(if *admin { "Y" } else { "N" }.into()),
                            ])
                        } else if user.defaults.contains(&(r.clone(), host.clone())) {
                            rows.push(vec![
                                Text(h.clone()),
                                Text(u.clone()),
                                Text(host.clone()),
                                Text(r.clone()),
                            ])
                        }
                    }
                }
                if edges {
                    (
                        &[
                            "FROM_HOST",
                            "FROM_USER",
                            "TO_HOST",
                            "TO_USER",
                            "WITH_ADMIN_OPTION",
                        ],
                        rows,
                    )
                } else {
                    (
                        &["HOST", "USER", "DEFAULT_ROLE_HOST", "DEFAULT_ROLE_USER"],
                        rows,
                    )
                }
            }
            "enabled_roles" => {
                let me = self
                    .server
                    .account
                    .clone()
                    .unwrap_or_else(|| ("root".into(), "localhost".into()));
                (
                    &["ROLE_NAME", "ROLE_HOST", "IS_DEFAULT", "IS_MANDATORY"],
                    self.server
                        .active
                        .iter()
                        .cloned()
                        .map(|r| {
                            let d = s.users.get(&me).is_some_and(|u| u.defaults.contains(&r));
                            vec![
                                Text(r.0),
                                Text(r.1),
                                Text(if d { "YES" } else { "NO" }.into()),
                                Text("NO".into()),
                            ]
                        })
                        .collect(),
                )
            }
            "mysql.password_history" => {
                require(
                    self.server.permits("SELECT", "mysql", "password_history"),
                    DENIED,
                )?;
                (HISTORY_COLUMNS, s.password_history_rows())
            }
            "mysql.user" => {
                require(self.server.permits("SELECT", "mysql", "user"), DENIED)?;
                (
                    USER_COLUMNS,
                    s.users
                        .iter()
                        .map(|((u, h), a)| {
                            let mut r = vec![
                                Text(h.clone()),
                                Text(u.clone()),
                                Text("caching_sha2_password".into()),
                                Text(if a.locked { "Y" } else { "N" }.into()),
                                a.attributes(),
                                Text(if a.password_expired { "Y" } else { "N" }.into()),
                                a.password_last_changed(),
                                a.password_lifetime.map_or(Null, |n| Num(n.into())),
                                a.password_history.map_or(Null, |n| Num(n.into())),
                                a.password_reuse_interval.map_or(Null, |n| Num(n.into())),
                                a.password_require_current.map_or(Null, |required| {
                                    Text(if required { "Y" } else { "N" }.into())
                                }),
                                Num(a.max_questions.into()),
                                Num(a.max_updates.into()),
                                Num(a.max_connections.into()),
                                Num(a.max_user_connections.into()),
                                Text(
                                    match a.transport {
                                        TransportPolicy::Specified(_) => "SPECIFIED",
                                        TransportPolicy::Ssl => "ANY",
                                        TransportPolicy::X509 => "X509",
                                        TransportPolicy::None => "",
                                    }
                                    .into(),
                                ),
                            ];
                            let options = match &a.transport {
                                TransportPolicy::Specified(p) => [
                                    p.cipher.as_deref(),
                                    p.issuer.as_deref(),
                                    p.subject.as_deref(),
                                ],
                                _ => [None; 3],
                            };
                            r.extend(
                                options.map(|s| {
                                    Cell::Bytes(s.unwrap_or_default().as_bytes().to_vec())
                                }),
                            );
                            r.extend(["SELECT", "INSERT", "UPDATE", "DELETE"].map(|p| {
                                Text(if a.permits(p, "*", "*") { "Y" } else { "N" }.into())
                            }));
                            r
                        })
                        .collect(),
                )
            }
            "user_attributes" => {
                let all = self.is_admin() || self.server.permits("SELECT", "mysql", "*");
                let rows = s
                    .users
                    .iter()
                    .filter(|(key, _)| all || self.server.account.as_ref() == Some(*key))
                    .map(|((name, host), user)| {
                        vec![
                            Text(name.clone()),
                            Text(host.clone()),
                            user.metadata
                                .as_ref()
                                .map_or(Null, |v| Text(document::mysql_text(v))),
                        ]
                    })
                    .collect();
                (ATTRIBUTE_COLUMNS, rows)
            }
            "column_privileges" => {
                let mut rows = vec![];
                for (account, user) in &s.users {
                    if !self.is_admin() && self.server.account.as_ref() != Some(account) {
                        continue;
                    }
                    for (scope, grants) in &user.columns {
                        let grantable = user
                            .grants
                            .get(scope)
                            .is_some_and(|p| p.contains("GRANT OPTION"));
                        for (action, fields) in grants {
                            for field in fields {
                                rows.push(vec![
                                    Text(format!(
                                        "'{}'@'{}'",
                                        account.0.replace('\'', "''"),
                                        account.1.replace('\'', "''")
                                    )),
                                    Text("def".into()),
                                    Text(scope.0.clone()),
                                    Text(scope.1.clone()),
                                    Text(field.clone()),
                                    Text(action.clone()),
                                    Text(if grantable { "YES" } else { "NO" }.into()),
                                ]);
                            }
                        }
                    }
                }
                (
                    &[
                        "GRANTEE",
                        "TABLE_CATALOG",
                        "TABLE_SCHEMA",
                        "TABLE_NAME",
                        "COLUMN_NAME",
                        "PRIVILEGE_TYPE",
                        "IS_GRANTABLE",
                    ][..],
                    rows,
                )
            }
            "user_privileges" | "schema_privileges" | "table_privileges" => {
                let global = kind.eq_ignore_ascii_case("user_privileges");
                let table = kind.eq_ignore_ascii_case("table_privileges");
                let mut rows = vec![];
                for (account, user) in &s.users {
                    if !self.is_admin() && self.server.account.as_ref() != Some(account) {
                        continue;
                    }
                    for ((schema, name), rights) in &user.grants {
                        if global != (schema == "*") || table == (name == "*") {
                            continue;
                        }
                        for right in rights {
                            if matches!(right.as_str(), "GRANT OPTION" | "USAGE") {
                                continue;
                            }
                            let mut row = vec![
                                Text(format!(
                                    "'{}'@'{}'",
                                    account.0.replace('\'', "''"),
                                    account.1.replace('\'', "''")
                                )),
                                Text("def".into()),
                            ];
                            if !global {
                                row.push(Text(schema.clone()))
                            }
                            if table {
                                row.push(Text(name.clone()))
                            }
                            row.push(Text(right.clone()));
                            row.push(Text(
                                if rights.contains("GRANT OPTION") {
                                    "YES"
                                } else {
                                    "NO"
                                }
                                .into(),
                            ));
                            rows.push(row)
                        }
                    }
                }
                let names: &[&str] = if global {
                    &["GRANTEE", "TABLE_CATALOG", "PRIVILEGE_TYPE", "IS_GRANTABLE"]
                } else if table {
                    &[
                        "GRANTEE",
                        "TABLE_CATALOG",
                        "TABLE_SCHEMA",
                        "TABLE_NAME",
                        "PRIVILEGE_TYPE",
                        "IS_GRANTABLE",
                    ]
                } else {
                    &[
                        "GRANTEE",
                        "TABLE_CATALOG",
                        "TABLE_SCHEMA",
                        "PRIVILEGE_TYPE",
                        "IS_GRANTABLE",
                    ]
                };
                (names, rows)
            }
            "performance_schema.session_connect_attrs"
            | "performance_schema.session_account_connect_attrs" => {
                let account_only =
                    kind.eq_ignore_ascii_case("performance_schema.session_account_connect_attrs");
                if !account_only {
                    require(
                        self.server.permits(
                            "SELECT",
                            "performance_schema",
                            "session_connect_attrs",
                        ),
                        "1142 42000 Command denied for table",
                    )?;
                }
                let mut rows = vec![];
                for session in s.sessions.iter().filter_map(Weak::upgrade) {
                    let a = session.borrow();
                    if account_only && a.account != self.server.account {
                        continue;
                    }
                    for (i, (name, value)) in a.connect_attrs.iter().enumerate() {
                        rows.push(vec![
                            Num(a.id.into()),
                            Text(name.clone()),
                            if value.is_empty() {
                                Null
                            } else {
                                Text(value.clone())
                            },
                            Num(i as i64),
                        ]);
                    }
                }
                (
                    &[
                        "PROCESSLIST_ID",
                        "ATTR_NAME",
                        "ATTR_VALUE",
                        "ORDINAL_POSITION",
                    ],
                    rows,
                )
            }
            "performance_schema.data_lock_waits" => {
                require(
                    self.server
                        .permits("SELECT", "performance_schema", "data_lock_waits"),
                    "1142 42000 Command denied for table",
                )?;
                let mut rows = Vec::new();
                for session in s.sessions.iter().filter_map(Weak::upgrade) {
                    let a = session.borrow();
                    for &holder in &a.waiting {
                        rows.push(vec![
                            Text("INNODB".into()),
                            Num(a.id.into()),
                            Num(holder.into()),
                        ]);
                    }
                }
                (
                    &["ENGINE", "REQUESTING_THREAD_ID", "BLOCKING_THREAD_ID"],
                    rows,
                )
            }
            "processlist" => (
                &[
                    "ID", "USER", "HOST", "DB", "COMMAND", "TIME", "STATE", "INFO",
                ],
                self.processes(),
            ),
            "innodb_trx" => {
                require(self.server.permits("PROCESS", "*", "*"), DENIED)?;
                (
                    &[
                        "trx_id",
                        "trx_state",
                        "trx_mysql_thread_id",
                        "trx_query",
                        "trx_weight",
                        "trx_lock_structs",
                        "trx_rows_locked",
                        "trx_rows_modified",
                        "trx_isolation_level",
                        "trx_is_read_only",
                    ],
                    s.sessions
                        .iter()
                        .filter_map(Weak::upgrade)
                        .filter_map(|r| {
                            let a = r.borrow();
                            a.transaction.then(|| {
                                vec![
                                    Text(a.id.to_string()),
                                    Text(
                                        if !a.waiting.is_empty() {
                                            "LOCK WAIT"
                                        } else {
                                            "RUNNING"
                                        }
                                        .into(),
                                    ),
                                    Num(a.id as i64),
                                    Null,
                                    Num((a.structures + a.modified) as i64),
                                    Num(a.structures as i64),
                                    Num(a.locked as i64),
                                    Num(a.modified as i64),
                                    Text(
                                        a.isolation
                                            .unwrap_or(TransactionIsolationLevel::RepeatableRead)
                                            .to_string(),
                                    ),
                                    Num(a.read_only.into()),
                                ]
                            })
                        })
                        .collect(),
                )
            }
            "performance_schema.variables_by_thread" | "performance_schema.status_by_thread" => {
                let status = kind.eq_ignore_ascii_case("performance_schema.status_by_thread");
                let table = if status {
                    "status_by_thread"
                } else {
                    "variables_by_thread"
                };
                require(
                    self.server.permits("SELECT", "performance_schema", table),
                    "1142 42000 Command denied for table",
                )?;
                (
                    &["THREAD_ID", "VARIABLE_NAME", "VARIABLE_VALUE"],
                    s.thread_rows(status),
                )
            }
            "performance_schema.threads" => {
                require(
                    self.server
                        .permits("SELECT", "performance_schema", "threads"),
                    "1142 42000 Command denied for table",
                )?;
                (
                    &[
                        "THREAD_ID",
                        "NAME",
                        "TYPE",
                        "PROCESSLIST_ID",
                        "PROCESSLIST_USER",
                        "PROCESSLIST_HOST",
                        "PROCESSLIST_DB",
                        "PROCESSLIST_COMMAND",
                        "PROCESSLIST_TIME",
                        "PROCESSLIST_STATE",
                        "PROCESSLIST_INFO",
                    ],
                    self.process_rows(true)
                        .into_iter()
                        .map(|r| {
                            let mut row = vec![
                                r[0].clone(),
                                Text("thread/sql/one_connection".into()),
                                Text("FOREGROUND".into()),
                            ];
                            row.extend(r);
                            row
                        })
                        .collect(),
                )
            }
            "performance_schema.replication_connection_configuration" => (
                replication::CONNECTION,
                s.replication
                    .iter()
                    .map(|r| r.connection_row(self.version))
                    .collect(),
            ),
            "performance_schema.replication_applier_configuration" => {
                let modern = matches!(self.version, Version::V267 | Version::V2610);
                let columns = replication::APPLIER;
                (
                    if modern { columns } else { &columns[..7] },
                    s.replication
                        .iter()
                        .map(|r| r.applier_row(modern))
                        .collect(),
                )
            }
            "performance_schema.replication_connection_status" => (
                &[
                    "CHANNEL_NAME",
                    "SOURCE_UUID",
                    "SERVICE_STATE",
                    "LAST_ERROR_NUMBER",
                    "LAST_ERROR_MESSAGE",
                    "RECEIVED_TRANSACTION_SET",
                ],
                s.replication
                    .iter()
                    .map(|r| {
                        vec![
                            Text(r.options.channel.clone()),
                            Text(r.uuid.clone()),
                            Text(if r.receiver { "ON" } else { "OFF" }.into()),
                            Num(r.io_errno.into()),
                            Text(r.error.clone()),
                            Text(r.received.clone()),
                        ]
                    })
                    .collect(),
            ),
            "performance_schema.replication_applier_status" => (
                &["CHANNEL_NAME", "SERVICE_STATE"],
                s.replication
                    .iter()
                    .map(|r| {
                        vec![
                            Text(r.options.channel.clone()),
                            Text(if r.running { "ON" } else { "OFF" }.into()),
                        ]
                    })
                    .collect(),
            ),
            "performance_schema.global_status" | "performance_schema.session_status" => (
                &["VARIABLE_NAME", "VARIABLE_VALUE"],
                s.status(
                    kind.eq_ignore_ascii_case("performance_schema.session_status")
                        .then_some(&*self.server.activity.borrow()),
                )
                .into_iter()
                .filter(|(k, _)| !k.starts_with("Com_"))
                .map(|(k, v)| vec![Text(k), Text(v)])
                .collect(),
            ),
            "performance_schema.global_variables" | "performance_schema.session_variables" => (
                &["VARIABLE_NAME", "VARIABLE_VALUE"],
                self.variables(
                    "%",
                    kind.eq_ignore_ascii_case("performance_schema.global_variables"),
                )
                .into_iter()
                .map(|(k, v)| vec![Text(k), Text(v)])
                .collect(),
            ),
            "performance_schema.variables_info" => (
                &["VARIABLE_NAME", "VARIABLE_SOURCE"],
                s.vars
                    .keys()
                    .map(|key| {
                        vec![
                            Text(key.clone()),
                            Text(
                                s.variable_sources
                                    .get(key)
                                    .copied()
                                    .unwrap_or("COMPILED")
                                    .into(),
                            ),
                        ]
                    })
                    .collect(),
            ),
            "performance_schema.persisted_variables" => (
                &["VARIABLE_NAME", "VARIABLE_VALUE"],
                s.persisted
                    .iter()
                    .map(|(k, v)| vec![Text(k.clone()), Text(v.clone())])
                    .collect(),
            ),
            _ => return Ok(None),
        };
        Ok(Some(Table::virtual_table(names, rows)))
    }
}
impl State {
    fn status(&self, session: Option<&Activity>) -> Vec<(String, String)> {
        let connected = self
            .sessions
            .iter()
            .filter(|w| w.strong_count() > 0)
            .count();
        let row_waits = self
            .sessions
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|a| !a.borrow().waiting.is_empty())
            .count();
        let running = 1
            + row_waits
            + self
                .sessions
                .iter()
                .filter_map(Weak::upgrade)
                .filter(|a| a.borrow().gtid_wait.is_some())
                .count();
        let mut status = vec![
            (
                "Ssl_cipher".into(),
                session.map(|a| a.tls_cipher.clone()).unwrap_or_default(),
            ),
            (
                "Ssl_version".into(),
                session.map(|a| a.tls_version.clone()).unwrap_or_default(),
            ),
            ("Threads_connected".into(), connected.to_string()),
            ("Connections".into(), self.connections.to_string()),
            (
                "Questions".into(),
                session.map_or(self.questions, |a| a.questions).to_string(),
            ),
            ("Threads_running".into(), running.to_string()),
            (
                "Innodb_row_lock_current_waits".into(),
                row_waits.to_string(),
            ),
        ];
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(started) = self.started {
            status.push(("Uptime".into(), started.elapsed().as_secs().to_string()));
        }
        for key in [
            "Com_select",
            "Com_update",
            "Com_insert",
            "Com_delete",
            "Com_commit",
            "Com_rollback",
        ] {
            status.push((
                key.into(),
                session
                    .map_or(&self.commands, |a| &a.commands)
                    .get(key)
                    .copied()
                    .unwrap_or(0)
                    .to_string(),
            ))
        }
        status
    }
}
#[cfg(not(target_arch = "wasm32"))]
impl Database {
    pub fn can_kill(&self, target: &Self) -> bool {
        self.server.account == target.server.account
            || (self.server.permits("CONNECTION_ADMIN", "*", "*")
                && (!target.server.permits("SYSTEM_USER", "*", "*")
                    || self.server.permits("SYSTEM_USER", "*", "*")))
    }
    pub fn set_connect_attrs(&self, attrs: Vec<(String, String)>) {
        self.server.activity.borrow_mut().connect_attrs = attrs;
    }
    pub fn start_statistics(&self) {
        let mut state = self.server.state.borrow_mut();
        state.started = Some(std::time::Instant::now());
        state.questions = 0;
        state.connections = 0;
        state.commands.clear();
    }
    pub fn wire_statistics(&self) -> String {
        let mut state = self.server.state.borrow_mut();
        state.questions += 1;
        self.server.activity.borrow_mut().questions += 1;
        let uptime = state.started.map_or(0, |t| t.elapsed().as_secs());
        let threads = state
            .sessions
            .iter()
            .filter(|w| w.strong_count() > 0)
            .count();
        let questions = state.questions;
        let qps = if uptime == 0 {
            0.0
        } else {
            questions as f64 / uptime as f64
        };
        // There is no physical table cache or slow query log in the test engine.
        format!("Uptime: {uptime}  Threads: {threads}  Questions: {questions}  Slow queries: 0  Opens: 0  Flush tables: 0  Open tables: {}  Queries per second avg: {qps:.3}",self.tables.size())
    }
    pub fn set_tls_status(
        &self,
        cipher: String,
        version: String,
        client_certificate: Option<PeerCertificate>,
    ) {
        let mut a = self.server.activity.borrow_mut();
        a.tls_cipher = cipher;
        a.tls_version = version;
        a.client_certificate = client_certificate;
    }
    pub fn copy_tls_status(&self, source: &Self) {
        let a = source.server.activity.borrow();
        self.set_tls_status(
            a.tls_cipher.clone(),
            a.tls_version.clone(),
            a.client_certificate.clone(),
        );
    }
    pub fn configure_server(&mut self, user: &str, password: &str, port: u16, id: usize) {
        let mut u = User::default();
        u.password(password);
        u.grants
            .entry(("*".into(), "*".into()))
            .or_default()
            .insert("ALL PRIVILEGES".into());
        let mut s = self.server.state.borrow_mut();
        s.users.clear();
        s.users.insert((user.into(), "localhost".into()), u);
        s.vars.insert(
            "server_uuid".into(),
            Text(format!("00000000-0000-4000-8000-{id:012}")),
        );
        drop(s);
        self.set_endpoint(port, id);
    }
    pub fn set_endpoint(&self, port: u16, id: usize) {
        let mut s = self.server.state.borrow_mut();
        s.vars.insert("port".into(), Num(port.into()));
        s.vars.insert("server_id".into(), Num(id as i64));
    }
    pub fn encrypted_transport(&self) -> bool {
        !self.server.activity.borrow().tls_cipher.is_empty()
    }
    pub fn login(&mut self, name: &str, salt: &[u8], response: &[u8]) -> Result<()> {
        self.authenticate(name, Some(salt), response)
    }
    pub fn login_over_tls(&mut self, name: &str, packet: &[u8]) -> Result<()> {
        require(self.encrypted_transport(), "3159 HY000 TLS required")?;
        let password = packet
            .strip_suffix(&[0])
            .ok_or("1045 28000 Access denied")?;
        self.authenticate(name, None, password)
    }
    fn authenticate(&mut self, name: &str, salt: Option<&[u8]>, response: &[u8]) -> Result<()> {
        use subtle::ConstantTimeEq;
        let mut s = self.server.state.borrow_mut();
        let denied = "1045 28000 Access denied";
        let key = s.login_account(name, |u| {
            if let Some(hash) = u.verifier {
                if let Some(salt) = salt {
                    require(response.len() == 32, denied)?;
                    let mask = Sha256::new()
                        .chain_update(hash)
                        .chain_update(salt)
                        .finalize();
                    let stage: Vec<u8> = response.iter().zip(mask).map(|(a, b)| a ^ b).collect();
                    require(
                        bool::from(Sha256::digest(stage).as_slice().ct_eq(&hash)),
                        denied,
                    )?;
                } else {
                    let candidate = Sha256::digest(Sha256::digest(response));
                    require(bool::from(candidate.as_slice().ct_eq(&hash)), denied)?;
                }
            } else {
                require(
                    response.is_empty() || (salt.is_some() && response == [0]),
                    denied,
                )?
            }
            Ok(())
        })?;
        let (k, u) = s.users.get_key_value(&key).ok_or(denied)?;
        require(
            match &u.transport {
                TransportPolicy::None => true,
                TransportPolicy::Ssl => self.encrypted_transport(),
                TransportPolicy::X509 => {
                    self.encrypted_transport()
                        && self.server.activity.borrow().client_certificate.is_some()
                }
                TransportPolicy::Specified(policy) => {
                    let session = self.server.activity.borrow();
                    !session.tls_cipher.is_empty()
                        && session.client_certificate.as_ref().is_some_and(|peer| {
                            policy
                                .cipher
                                .as_ref()
                                .is_none_or(|v| v == &session.tls_cipher)
                                && policy
                                    .issuer
                                    .as_ref()
                                    .is_none_or(|v| peer.issuer.as_ref() == Some(v))
                                && policy
                                    .subject
                                    .as_ref()
                                    .is_none_or(|v| peer.subject.as_ref() == Some(v))
                        })
                }
            },
            denied,
        )?;
        require(!u.locked, "3118 HY000 Account locked")?;
        let expired = u.expired_at(expiration::now(), s.password_lifetime());
        // OFF permits a restricted connection. It never clears the expired flag.
        require(
            !expired || self.server.handles_expired
                || matches!(s.vars.get("disconnect_on_expired_password"), Some(Num(0))),
            "1862 HY000 Your password has expired. To log in you must change it using a client that supports expired passwords.",
        )?;
        let (limit, failure) = if u.max_user_connections != 0 {
            (
                i64::from(u.max_user_connections),
                "1226 42000 User has exceeded the 'max_user_connections' resource",
            )
        } else {
            let global = match s.vars.get("max_user_connections") {
                Some(Num(n)) => *n,
                _ => 0,
            };
            (
                global,
                "1203 42000 User already has more than 'max_user_connections' active connections",
            )
        };
        if limit > 0 {
            // A change of user replaces the current session, even for the same account.
            let active = s
                .sessions
                .iter()
                .filter_map(|w| w.upgrade())
                .filter(|a| {
                    !Rc::ptr_eq(a, &self.server.activity) && a.borrow().account.as_ref() == Some(k)
                })
                .count();
            require(active < limit as usize, failure)?;
        }
        if let Some(Num(max)) = s.vars.get("max_connections") {
            require(
                s.sessions.iter().filter(|x| x.strong_count() > 0).count() < *max as usize,
                "1040 08004 Too many connections",
            )?
        }

        let key = k.clone();
        let rights = u.scope_rights("*");
        s.charge_login(&key)?;
        self.server.restricted = expired;
        self.server.scope_global = rights;
        self.server.scope_schema = None;
        self.server.account = Some(key);
        drop(s);
        self.server.reset_roles();
        self.server.select_scope_schema(&self.schema().to_owned());
        self.server.observe(self);
        Ok(())
    }
    pub fn set_replica_role(&self, read_only: bool) {
        let mut state = self.server.state.borrow_mut();
        state.replica_default = read_only;
        for k in ["super_read_only", "read_only"] {
            state.vars.insert(k.into(), Num(read_only.into()));
        }
    }
    pub fn set_instance_id(&self, id: &str) {
        let mut s = self.server.state.borrow_mut();
        s.vars.insert("server_uuid".into(), Text(id.into()));
        for key in ["log_bin", "log_replica_updates"] {
            s.vars.insert(key.into(), Num(1));
        }
        for (key, value) in [
            ("binlog_format", "ROW"),
            ("binlog_checksum", "CRC32"),
            ("binlog_row_image", "FULL"),
        ] {
            s.vars.insert(key.into(), Text(value.into()));
        }
        s.vars.insert("gtid_mode".into(), Text("ON".into()));
    }
    pub fn replication_status(
        &self,
        status: Option<ReplicationStatus>,
        executed: String,
        purged: &str,
    ) {
        let mut state = self.server.state.borrow_mut();
        state.replication = status;
        state.vars.insert("gtid_purged".into(), Text(purged.into()));
        state.vars.insert("gtid_mode".into(), Text("ON".into()));
        state.vars.insert("gtid_executed".into(), Text(executed));
    }
    pub fn source_login(&self, name: &str, password: &str) -> Result<()> {
        use subtle::ConstantTimeEq;
        let mut s = self.server.state.borrow_mut();
        let mut candidate = User::default();
        candidate.password(password);
        let key = s.login_account(name, |user| {
            let matches = match (&user.verifier, &candidate.verifier) {
                (None, None) => true,
                (Some(a), Some(b)) => bool::from(a.ct_eq(b)),
                _ => false,
            };
            require(matches, "1045 28000 Replication source access denied")
        })?;
        let valid = s.users.get(&key).is_some_and(|user| {
            !user.locked
                && !user.expired_at(expiration::now(), s.password_lifetime())
                && matches!(user.transport, TransportPolicy::None)
                && user.permits("REPLICATION SLAVE", "*", "*")
        });
        require(valid, "1045 28000 Replication source access denied")
    }
    pub fn account_revision(&self) -> u64 {
        self.server.state.borrow().generation
    }
    /// Independently started servers keep their own startup credentials.
    pub fn keep_local_admin(&self, user: &str) {
        self.server.state.borrow_mut().local_admin = Some((user.into(), "localhost".into()));
    }
    pub fn replicate_accounts(&self, source: &Self) {
        let mut s = self.server.state.borrow_mut();
        let from = source.server.state.borrow();
        let mut users = from.users.clone();
        if let Some(key) = &from.local_admin {
            users.remove(key);
        }
        if let Some(key) = &s.local_admin {
            users.remove(key);
            if let Some(admin) = s.users.get(key) {
                users.insert(key.clone(), admin.clone());
            }
        }
        let State {
            usage,
            failed_logins,
            users: old,
            ..
        } = &mut *s;
        failed_logins.retain(|key, _| {
            users
                .get(key)
                .is_some_and(|u| Some(u.locking()) == old.get(key).map(User::locking))
        });
        usage.retain(|key, _| {
            users
                .get(key)
                .is_some_and(|u| Some(u.limits()) == old.get(key).map(User::limits))
        });
        s.users = users;
        s.generation = from.generation
    }
}
// MySqlDialect consumes the opening quote in @'host' as an identifier byte.
// Separate the delimiter only outside SQL strings and quoted identifiers.
pub(super) fn separate_host(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut chars = sql.chars().peekable();
    let mut quote = None;
    while let Some(c) = chars.next() {
        out.push(c);
        if let Some(q) = quote {
            if c == '\\' {
                if let Some(x) = chars.next() {
                    out.push(x)
                }
            } else if c == q {
                quote = None
            }
        } else if matches!(c, '\'' | '"' | '`') {
            quote = Some(c)
        } else if c == '@' && matches!(chars.peek(), Some('\'' | '"' | '`')) {
            out.push(' ')
        }
    }
    out
}
