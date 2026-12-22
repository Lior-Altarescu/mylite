mod maintenance;
mod roles;
mod settings;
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

// Identify the actual write node, even when a nested SELECT mentions a table
// with the same name. Other relation nodes in these statements are reads.
fn mutation_source(stmt: &Statement, relation: &ObjectName) -> bool {
    let (from, set, delete) = match stmt {
        Statement::Update { table, assignments, .. } => (table, Some(assignments.as_slice()), &[][..]),
        Statement::Delete(d) => match &d.from {
            FromTable::WithFromKeyword(tables) if tables.len() == 1 => (&tables[0], None, d.tables.as_slice()),
            _ => return false,
        },
        _ => return false,
    };
    for (index, factor) in multi::factors(from).enumerate() {
        if matches!(factor, TableFactor::Table { name, .. } if std::ptr::eq(name, relation)) {
            return !multi::target(index, factor, set, delete);
        }
    }
    true
}
use Cell::{Null, Num, Text};
type Account = (String, String);
type Scope = (String, String);
#[derive(Clone, Default)]
#[cfg_attr(feature = "replication", derive(serde::Serialize, serde::Deserialize))]
struct User {
    roles: BTreeMap<Account, bool>,
    defaults: BTreeSet<Account>,
    verifier: Option<[u8; 32]>,
    locked: bool,
    grants: BTreeMap<Scope, BTreeSet<String>>,
}
impl User {
    fn password(&mut self, p: &str) {
        self.verifier =
            (!p.is_empty()).then(|| Sha256::digest(Sha256::digest(p.as_bytes())).into());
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
    metadata: BTreeMap<String, bool>,
    pending: Option<(String, String)>,
    tables: BTreeMap<String, bool>,
    questions: i64,
    commands: BTreeMap<&'static str, u64>,
    id: u32,
    user: String,
    db: String,
    transaction: bool,
    waiting: Option<u32>,
}
#[derive(Default)]
struct State {
    #[cfg(not(target_arch = "wasm32"))]
    path: Option<std::path::PathBuf>,
    users: BTreeMap<Account, User>,
    generation: u64,
    vars: BTreeMap<String, Cell>,
    persisted: BTreeMap<String, Cell>,
    boot: BTreeMap<String, Cell>,
    sessions: Vec<Weak<RefCell<Activity>>>,
    connections: i64,
    questions: i64,
    commands: BTreeMap<&'static str, u64>,
    replication: Option<(String, bool, bool, String, String)>,
}
#[derive(Clone)]
pub(super) struct Server {
    state: Rc<RefCell<State>>,
    activity: Rc<RefCell<Activity>>,
    account: Option<Account>,
    active: BTreeSet<Account>,
    role_access: Rc<User>,
}
impl Default for Server {
    fn default() -> Self {
        let mut s = State::default();
        for &(k, v, ..) in settings::SETTINGS {
            s.vars.insert(k.into(), Num(v));
        }
        s.vars.insert("server_id".into(), Num(1));
        s.vars.insert("port".into(), Num(3306));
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
            active: Default::default(),
            role_access: Default::default(),
            activity: Default::default(),
        }
    }
    pub(super) fn fork(&self) -> Self {
        let s = self.state.borrow();
        Self {
            state: Rc::new(RefCell::new(State {
                vars: s.vars.clone(),
                persisted: s.persisted.clone(),
                boot: s.boot.clone(),
                users: s.users.clone(),
                generation: s.generation,
                ..Default::default()
            })),
            ..self.session()
        }
    }
    pub(super) fn identity(&self) -> String {
        self.account
            .as_ref()
            .map(|(u, h)| format!("{u}@{h}"))
            .unwrap_or_else(|| "root@localhost".into())
    }
    pub(super) fn count(&self, c: &program::Command) {
        use Statement::*;
        let mut s = self.state.borrow_mut();
        s.questions += 1;
        let mut activity = self.activity.borrow_mut();
        activity.questions += 1;
        let key = match c {
            program::Command::Sql(stmt, _) => match stmt {
                Query(_) => "Com_select",
                Insert(_) => "Com_insert",
                Update { .. } => "Com_update",
                Delete(_) => "Com_delete",
                Commit { .. } => "Com_commit",
                Rollback { .. } => "Com_rollback",
                _ => return,
            },
            _ => return,
        };
        *s.commands.entry(key).or_default() += 1;
        *activity.commands.entry(key).or_default() += 1;
    }
    pub(super) fn observe(&self, db: &Database) {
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
        if !a.transaction {
            a.metadata.clear()
        }
        if db.blocker.is_none() {
            a.pending = None
        }
        a.waiting = db.blocker;
        a.user = self.account.as_ref().map_or("root", |x| &x.0).into();
    }
    pub(super) fn variable(&self, key: &str) -> Option<Cell> {
        self.state.borrow().vars.get(key).cloned()
    }
    fn permits(&self, action: &str, d: &str, t: &str) -> bool {
        self.account
            .as_ref()
            .is_none_or(|a| self.allowed(a, |u| u.permits(action, d, t)))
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
fn account(t: &[Token]) -> Result<(Account, &[Token])> {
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
pub(super) fn handles(t: &[Token]) -> bool {
    match kw(t, 0).as_str() {
        "CREATE" | "DROP" | "ALTER" => {
            kw(t, 1) == "USER" || kw(t, 1) == "ROLE" && kw(t, 0) != "ALTER"
        }
        "GRANT" | "REVOKE" => true,
        "LOCK" | "UNLOCK" => kw(t, 1) == "TABLES",
        "ANALYZE" => kw(t, 1) == "TABLE",
        "RESET" => kw(t, 1) == "PERSIST",
        "FLUSH" => kw(t, 1) == "PRIVILEGES",
        "SET" => match kw(t, 1).as_str() {
            "GLOBAL" | "@@GLOBAL" | "ROLE" | "DEFAULT" | "PERSIST" | "PERSIST_ONLY" => true,
            "SESSION" | "LOCAL" => settings::session(&kw(t, 2)),
            "@@SESSION" | "@@LOCAL" => settings::session(&kw(t, 3)),
            k => settings::session(k),
        },
        "SHOW" => {
            matches!(kw(t, 1).as_str(), "GRANTS" | "STATUS" | "PROCESSLIST")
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
    pub fn reload_persisted(&self) {
        let mut s = self.server.state.borrow_mut();
        let boot = s.boot.clone();
        s.vars.extend(boot);
        let persisted = s.persisted.clone();
        s.vars.extend(persisted);
        if s.vars.get("super_read_only") == Some(&Num(1)) {
            s.vars.insert("read_only".into(), Num(1));
        }
    }
    pub fn execution_limit_ms(&self) -> u32 {
        match self.session_value("max_execution_time") {
            Some(Num(n)) => n as u32,
            _ => 0,
        }
    }
    pub fn deadlock_detection(&self) -> bool {
        self.server.variable("innodb_deadlock_detect") != Some(Num(0))
    }
    pub fn identity_for_wire(&self) -> String {
        self.server.identity()
    }
    pub fn lock_wait_seconds(&self) -> u32 {
        let name = if self.server.activity.borrow().pending.is_some() {
            "lock_wait_timeout"
        } else {
            "innodb_lock_wait_timeout"
        };
        match self.session_value(name) {
            Some(Num(n)) => n as u32,
            _ => 50,
        }
    }
    pub fn monitor_replication(&self) -> bool {
        self.server.permits("REPLICATION CLIENT", "*", "*")
    }
    pub fn end_wait(&mut self) {
        self.blocker = None;
        self.server.observe(self);
    }
    pub fn is_admin(&self) -> bool {
        self.server.privileged()
    }
    pub fn check_schema(&self, n: &str) -> Result<()> {
        if let Some(a) = &self.server.account {
            require(
                self.server.allowed(a, |u| {
                    u.grants
                        .iter()
                        .any(|((d, _), p)| (d == "*" || d == n) && p.iter().any(|p| p != "USAGE"))
                }),
                "1044 42000 Access denied for database",
            )?;
        }
        Ok(())
    }
    pub(super) fn authorize(&self, c: &program::Command) -> Result<()> {
        use Statement::*;
        let s = &self.server;

        let admin = s.privileged();
        let stmt = match c {
            program::Command::Sql(stmt, _) => stmt,
            program::Command::Control(_) if admin => return Ok(()),
            _ => {
                require(admin, DENIED)?;
                return self.check_write();
            }
        };
        let action = match stmt {
            Query(_) => "SELECT",
            Insert(_) => "INSERT",
            Update { .. } => "UPDATE",
            Delete(_) => "DELETE",
            CreateTable(_) => "CREATE",
            AlterTable { .. } => "ALTER",
            Drop { .. } | Truncate { .. } => "DROP",
            StartTransaction { .. }
            | Commit { .. }
            | Rollback { .. }
            | Savepoint { .. }
            | ReleaseSavepoint { .. }
            | SetTransaction { .. }
            | SetVariable { .. }
            | ShowVariables { .. } => return Ok(()),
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
        if admin {
            return Ok(());
        }
        let mut count = 0;
        let check = visit_relations(stmt, |n| {
            let action = if mutation_source(stmt, n) {
                "SELECT"
            } else {
                count += 1;
                action
            };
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
                    "enabled_roles" | "user_privileges" | "table_privileges" | "schema_privileges"
                );
            if n.0.len() > 2 || (!own_metadata && !s.permits(action, d, t)) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        require(
            check.is_continue() && (action == "SELECT" || count == 1
                || (count > 1 && matches!(stmt, Update { .. } | Delete(_)))),
            "1142 42000 Command denied for table",
        )
    }
    pub(super) fn check_write(&self) -> Result<()> {
        let s = &self.server;
        require(
            !matches!(s.variable("super_read_only"), Some(Num(1)))
                && (!matches!(s.variable("read_only"), Some(Num(1)))
                    || s.permits("CONNECTION_ADMIN", "*", "*")),
            "1290 HY000 Server is read only",
        )
    }
    fn report(&self, names: &[&str], rows: Vec<Vec<Value>>, arrays: bool) -> Value {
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
    pub(super) fn admin(&mut self, t: &[Token], arrays: bool) -> Result<Value> {
        let op = kw(t, 0);
        let kind = kw(t, 1);
        if matches!(op.as_str(), "LOCK" | "UNLOCK" | "ANALYZE") {
            return self.maintenance(t, arrays);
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
        if op == "RESET" {
            require(self.is_admin(), DENIED)?;
            let optional = kw(t, 2) == "IF" && kw(t, 3) == "EXISTS";
            let mut state = self.server.state.borrow_mut();
            let mut next = state.persisted.clone();
            match &t[if optional { 4 } else { 2 }..] {
                [] if !optional => next.clear(),
                [k] => {
                    let key = atom(k)?.to_ascii_lowercase();
                    require(
                        next.remove(&key).is_some() || optional,
                        "3615 HY000 Variable does not exist in persisted config",
                    )?;
                }
                _ => return Err(INVALID.into()),
            }
            state.persist(next)?;
            return Ok(json!({"affectedRows":0}));
        }
        if op == "SET"
            && !matches!(
                kind.as_str(),
                "GLOBAL" | "@@GLOBAL" | "PERSIST" | "PERSIST_ONLY"
            )
        {
            let offset = match kind.as_str() {
                "SESSION" | "LOCAL" => 2,
                "@@SESSION" | "@@LOCAL" => 3,
                _ => 1,
            };
            let [k, Token::Eq, v] = &t[offset..] else {
                return Err(INVALID.into());
            };
            let key = atom(k)?.trim_start_matches('@').to_ascii_lowercase();
            let val = if word(v) == "DEFAULT" {
                self.server.variable(&key).ok_or(INVALID)?
            } else {
                Num(settings::parse(&key, &atom(v)?.to_ascii_uppercase())?)
            };
            self.session_settings.insert(key, val);
            return Ok(json!({"affectedRows":0}));
        }
        let delegate = matches!(op.as_str(), "GRANT" | "REVOKE");
        require(self.is_admin() || delegate, DENIED)?;
        if op == "SET" {
            return self.set_global(t);
        }
        self.check_write()?;
        if self.transaction.is_some() {
            self.finish_pending()?
        }
        let mut s = self.server.state.borrow_mut();
        if op == "FLUSH" {
            require(t.len() == 2, INVALID)?;
            return Ok(json!({"affectedRows":0}));
        }
        if kind == "USER" {
            let mut tail = &t[2..];
            let optional = kw(tail, 0) == "IF";
            if optional {
                let n = if op == "CREATE" {
                    require(kw(tail, 1) == "NOT", INVALID)?;
                    2
                } else {
                    1
                };
                require(kw(tail, n) == "EXISTS", INVALID)?;
                tail = &tail[n + 1..]
            }
            let (key, mut tail) = account(tail)?;
            let present = s.users.contains_key(&key);
            if present == (op == "CREATE") {
                require(optional, "1396 HY000 Operation failed for user")?;
                return Ok(json!({"affectedRows":0}));
            }
            if op == "DROP" {
                require(tail.is_empty(), INVALID)?;
                roles::remove(&mut s.users, &key);
            } else {
                let mut user = s.users.get(&key).cloned().unwrap_or_default();
                require(op == "CREATE" || !tail.is_empty(), INVALID)?;
                if kw(tail, 0) == "IDENTIFIED" {
                    tail = &tail[1..];
                    if kw(tail, 0) == "WITH" {
                        require(
                            kw(tail, 1) == "CACHING_SHA2_PASSWORD",
                            "1524 HY000 Plugin unavailable",
                        )?;
                        tail = &tail[2..]
                    }
                    require(kw(tail, 0) == "BY" && tail.len() >= 2, INVALID)?;
                    user.password(&atom(&tail[1])?);
                    tail = &tail[2..];
                }
                if !tail.is_empty() {
                    require(
                        tail.len() == 2
                            && kw(tail, 0) == "ACCOUNT"
                            && matches!(kw(tail, 1).as_str(), "LOCK" | "UNLOCK"),
                        INVALID,
                    )?;
                    user.locked = kw(tail, 1) == "LOCK"
                }
                s.users.insert(key, user);
            }
        } else {
            let on = t.iter().position(|x| word(x) == "ON").ok_or(INVALID)?;
            require(
                on > 1
                    && t.len() > on + 5
                    && t[on + 2] == Token::Period
                    && kw(t, on + 4) == if op == "GRANT" { "TO" } else { "FROM" },
                INVALID,
            )?;
            let scope = (atom(&t[on + 1])?, atom(&t[on + 3])?);
            let (key, tail) = account(&t[on + 5..])?;
            let mut rights = BTreeSet::new();
            for tokens in t[1..on].split(|x| *x == Token::Comma) {
                let p = tokens.iter().map(word).collect::<Vec<_>>().join(" ");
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
                            | "PROCESS"
                            | "LOCK TABLES"
                            | "REPLICATION SLAVE"
                            | "REPLICATION CLIENT"
                            | "CONNECTION_ADMIN"
                            | "GRANT OPTION"
                    ),
                    INVALID,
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
                        && rights.iter().all(|privilege| {
                            privilege == "GRANT OPTION" || a.permits(privilege, &scope.0, &scope.1)
                        }),
                    DENIED,
                )?;
            }
            let u = s.users.get_mut(&key).ok_or("1410 42000 Unknown account")?;
            if op == "GRANT" {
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
                        )
                    }
                    require(rights.is_subset(current), "1141 42000 No such grant")?;
                    current.retain(|x| !rights.contains(x))
                }
                if current.is_empty() {
                    u.grants.remove(&scope);
                } else {
                    u.grants.insert(scope, updated);
                }
            }
        }
        s.generation += 1;
        Ok(json!({"affectedRows":0}))
    }
    fn set_global(&self, t: &[Token]) -> Result<Value> {
        let mode = kw(t, 1);
        let start = if mode != "@@GLOBAL" {
            2
        } else {
            require(t.get(2) == Some(&Token::Period), INVALID)?;
            3
        };
        let [k, Token::Eq, v] = &t[start..] else {
            return Err(INVALID.into());
        };
        let key = atom(k)?.to_ascii_lowercase();
        let raw = atom(v)?.to_ascii_uppercase();
        let value = settings::parse(&key, &raw)?;
        let mut s = self.server.state.borrow_mut();
        if let Some(original) = s.vars.get(&key).cloned() {
            s.boot.entry(key.clone()).or_insert(original);
        }
        if mode.starts_with("PERSIST") {
            let mut next = s.persisted.clone();
            next.insert(key.clone(), Num(value));
            s.persist(next)?;
            if mode == "PERSIST_ONLY" {
                return Ok(json!({"affectedRows":0}));
            }
        }
        if key == "super_read_only" && value == 1 {
            s.vars.insert("read_only".into(), Num(1));
        }
        if key == "read_only" && value == 0 {
            s.vars.insert("super_read_only".into(), Num(0));
        }
        s.vars.insert(key, Num(value));
        Ok(json!({"affectedRows":0}))
    }
    fn variable_text(key: &str, value: Cell) -> String {
        match value {
            Num(n)
                if matches!(
                    key,
                    "read_only"
                        | "super_read_only"
                        | "slow_query_log"
                        | "general_log"
                        | "innodb_print_all_deadlocks"
                        | "innodb_deadlock_detect"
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
                let list = rights
                    .iter()
                    .filter(|p| p.as_str() != "GRANT OPTION")
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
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
        if kw(t, 1) == "PROCESSLIST" {
            require(t.len() == 2, INVALID)?;
            let rows = self
                .processes()
                .into_iter()
                .map(|r| r.iter().map(Cell::json).collect())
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
                "socket",
                "lower_case_table_names",
                "max_allowed_packet",
                "wait_timeout",
                "transaction_isolation",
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
                "time_zone",
            ]
            .map(String::from),
        );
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
        let all = self.server.permits("PROCESS", "*", "*");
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
                        if me || a.waiting.is_some() {
                            "Query"
                        } else {
                            "Sleep"
                        }
                        .into(),
                    ),
                    Num(0),
                    Text(
                        if a.pending.is_some() {
                            "Waiting for table metadata lock"
                        } else if a.waiting.is_some() {
                            "Waiting for row lock"
                        } else {
                            ""
                        }
                        .into(),
                    ),
                    Null,
                ])
            })
            .collect()
    }
    pub(crate) fn system_table(&self, kind: &str) -> Result<Option<Table>> {
        let s = self.server.state.borrow();
        let (names, rows): (&[&str], Vec<Row>) = match kind.to_ascii_lowercase().as_str() {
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
            "mysql.user" => {
                require(self.server.permits("SELECT", "mysql", "user"), DENIED)?;
                (
                    &[
                        "Host",
                        "User",
                        "plugin",
                        "account_locked",
                        "Select_priv",
                        "Insert_priv",
                        "Update_priv",
                        "Delete_priv",
                    ],
                    s.users
                        .iter()
                        .map(|((u, h), a)| {
                            let mut r = vec![
                                Text(h.clone()),
                                Text(u.clone()),
                                Text("caching_sha2_password".into()),
                                Text(if a.locked { "Y" } else { "N" }.into()),
                            ];
                            r.extend(["SELECT", "INSERT", "UPDATE", "DELETE"].map(|p| {
                                Text(if a.permits(p, "*", "*") { "Y" } else { "N" }.into())
                            }));
                            r
                        })
                        .collect(),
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
            "performance_schema.data_lock_waits" => (
                &["ENGINE", "REQUESTING_THREAD_ID", "BLOCKING_THREAD_ID"],
                s.sessions
                    .iter()
                    .filter_map(Weak::upgrade)
                    .filter_map(|r| {
                        let a = r.borrow();
                        a.waiting.map(|holder| {
                            vec![Text("INNODB".into()), Num(a.id.into()), Num(holder.into())]
                        })
                    })
                    .collect(),
            ),
            "processlist" => (
                &[
                    "ID", "USER", "HOST", "DB", "COMMAND", "TIME", "STATE", "INFO",
                ],
                self.processes(),
            ),
            "innodb_trx" => {
                require(self.server.permits("PROCESS", "*", "*"), DENIED)?;
                (
                    &["trx_id", "trx_state", "trx_mysql_thread_id", "trx_query"],
                    s.sessions
                        .iter()
                        .filter_map(Weak::upgrade)
                        .filter_map(|r| {
                            let a = r.borrow();
                            a.transaction.then(|| {
                                vec![
                                    Text(a.id.to_string()),
                                    Text(
                                        if a.waiting.is_some() {
                                            "LOCK WAIT"
                                        } else {
                                            "RUNNING"
                                        }
                                        .into(),
                                    ),
                                    Num(a.id as i64),
                                    Null,
                                ]
                            })
                        })
                        .collect(),
                )
            }
            "performance_schema.metadata_locks" => {
                let mut rows = vec![];
                for session in s.sessions.iter().filter_map(Weak::upgrade) {
                    let a = session.borrow();
                    if !self.server.permits("PROCESS", "*", "*") && a.id != self.session_id {
                        continue;
                    }
                    let mut push = |name: &str, kind: &str, duration: &str, status: &str| {
                        let (db, table) = schema::parts(name);
                        rows.push(vec![
                            Text("TABLE".into()),
                            Text(db.into()),
                            Text(table.into()),
                            Text(kind.into()),
                            Text(duration.into()),
                            Text(status.into()),
                            Num(a.id as i64),
                        ])
                    };
                    for (name, write) in &a.metadata {
                        push(
                            name,
                            if *write {
                                "SHARED_WRITE"
                            } else {
                                "SHARED_READ"
                            },
                            "TRANSACTION",
                            "GRANTED",
                        )
                    }
                    for (name, write) in &a.tables {
                        push(
                            name,
                            if *write {
                                "SHARED_NO_READ_WRITE"
                            } else {
                                "SHARED_READ_ONLY"
                            },
                            "EXPLICIT",
                            "GRANTED",
                        )
                    }
                    if let Some((name, kind)) = &a.pending {
                        push(name, kind, "TRANSACTION", "PENDING")
                    }
                }
                (
                    &[
                        "OBJECT_TYPE",
                        "OBJECT_SCHEMA",
                        "OBJECT_NAME",
                        "LOCK_TYPE",
                        "LOCK_DURATION",
                        "LOCK_STATUS",
                        "OWNER_THREAD_ID",
                    ],
                    rows,
                )
            }
            "performance_schema.threads" => (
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
                self.processes()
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
            ),
            "performance_schema.replication_connection_status" => (
                &[
                    "CHANNEL_NAME",
                    "SOURCE_UUID",
                    "SERVICE_STATE",
                    "LAST_ERROR_MESSAGE",
                    "RECEIVED_TRANSACTION_SET",
                ],
                s.replication
                    .iter()
                    .map(|(uuid, running, _, error, executed)| {
                        vec![
                            Text(String::new()),
                            Text(uuid.clone()),
                            Text(if *running { "ON" } else { "OFF" }.into()),
                            Text(error.clone()),
                            Text(executed.clone()),
                        ]
                    })
                    .collect(),
            ),
            "performance_schema.replication_applier_status" => (
                &["CHANNEL_NAME", "SERVICE_STATE"],
                s.replication
                    .iter()
                    .map(|(_, _, running, _, _)| {
                        vec![
                            Text(String::new()),
                            Text(if *running { "ON" } else { "OFF" }.into()),
                        ]
                    })
                    .collect(),
            ),
            "performance_schema.persisted_variables" => {
                require(
                    self.is_admin()
                        || self.server.permits(
                            "SELECT",
                            "performance_schema",
                            "persisted_variables",
                        ),
                    DENIED,
                )?;
                (
                    &["VARIABLE_NAME", "VARIABLE_VALUE"],
                    s.persisted
                        .iter()
                        .map(|(k, v)| {
                            vec![Text(k.clone()), Text(Self::variable_text(k, v.clone()))]
                        })
                        .collect(),
                )
            }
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
        let running = 1 + self
            .sessions
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|a| a.borrow().waiting.is_some())
            .count();
        let mut status = vec![
            ("Threads_connected".into(), connected.to_string()),
            ("Connections".into(), self.connections.to_string()),
            (
                "Questions".into(),
                session.map_or(self.questions, |a| a.questions).to_string(),
            ),
            ("Threads_running".into(), running.to_string()),
        ];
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
    pub fn login(&mut self, name: &str, salt: &[u8], response: &[u8]) -> Result<()> {
        use subtle::ConstantTimeEq;
        let s = self.server.state.borrow();
        let denied = "1045 28000 Access denied";
        let (k, u) = ["localhost", "127.0.0.1", "%"]
            .iter()
            .find_map(|h| s.users.get_key_value(&(name.into(), h.to_string())))
            .ok_or(denied)?;
        if let Some(hash) = u.verifier {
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
            require(response.is_empty(), denied)?
        }
        require(!u.locked, "3118 HY000 Account locked")?;
        if let Some(Num(max)) = s.vars.get("max_connections") {
            require(
                s.sessions.iter().filter(|x| x.strong_count() > 0).count() < *max as usize,
                "1040 08004 Too many connections",
            )?
        }

        if let Some(Num(limit)) = s.vars.get("max_user_connections") {
            if *limit > 0 && !u.permits("CONNECTION_ADMIN", "*", "*") {
                let count = s
                    .sessions
                    .iter()
                    .filter_map(Weak::upgrade)
                    .filter(|a| a.borrow().user == name)
                    .count();
                require(
                    count < *limit as usize,
                    "1203 42000 Too many user connections",
                )?;
            }
        }
        self.server.account = Some(k.clone());
        drop(s);
        self.inherit_variables();
        self.server.reset_roles();
        self.server.observe(self);
        Ok(())
    }
    pub fn set_replica_role(&self, read_only: bool) {
        let mut state = self.server.state.borrow_mut();
        for k in ["super_read_only", "read_only"] {
            state.boot.insert(k.into(), Num(read_only.into()));
            state.vars.insert(k.into(), Num(read_only.into()));
        }
    }
    pub fn set_hostname(&self, name: &str) {
        self.server
            .state
            .borrow_mut()
            .vars
            .insert("hostname".into(), Text(name.into()));
    }
    pub fn set_instance_id(&self, id: &str) {
        let mut s = self.server.state.borrow_mut();
        s.vars.insert("server_uuid".into(), Text(id.into()));
        s.vars.insert("gtid_mode".into(), Text("ON".into()));
    }
    pub fn replication_status(
        &self,
        source: Option<&str>,
        receiver: bool,
        running: bool,
        error: &str,
        executed: String,
        received: String,
    ) {
        let mut state = self.server.state.borrow_mut();
        state.replication = source.map(|id| (id.into(), receiver, running, error.into(), received));
        state.vars.insert("gtid_mode".into(), Text("ON".into()));
        state.vars.insert("gtid_executed".into(), Text(executed));
    }
    pub fn source_login(&self, name: &str, password: &str) -> Result<()> {
        use subtle::ConstantTimeEq;
        let s = self.server.state.borrow();
        let mut candidate = User::default();
        candidate.password(password);
        let valid = ["localhost", "127.0.0.1", "%"]
            .into_iter()
            .find_map(|h| s.users.get(&(name.into(), h.into())))
            .is_some_and(|user| {
                let matches = match (&user.verifier, &candidate.verifier) {
                    (None, None) => true,
                    (Some(a), Some(b)) => bool::from(a.ct_eq(b)),
                    _ => false,
                };
                !user.locked && matches && user.permits("REPLICATION SLAVE", "*", "*")
            });
        require(valid, "1045 28000 Replication source access denied")
    }
    pub fn account_revision(&self) -> u64 {
        self.server.state.borrow().generation
    }
    pub fn replicate_accounts(&self, source: &Self) {
        let mut s = self.server.state.borrow_mut();
        let from = source.server.state.borrow();
        s.users = from.users.clone();
        s.generation = from.generation
    }
}
// MySqlDialect consumes the opening quote in @'host' as an identifier byte.
// Separate the delimiter only outside SQL strings and quoted identifiers.
pub fn separate_host(sql: &str) -> String {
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

#[cfg(feature = "replication")]
#[derive(serde::Serialize, serde::Deserialize)]
struct Committed {
    schemas: rpds::RedBlackTreeSet<String>,
    tables: Tree<String, Table>,
    views: Tree<String, Box<Query>>,
    triggers: Tree<String, program::Trigger>,
    routines: Tree<String, (usize, Term)>,
    procedures: Tree<String, program::Program>,
    accounts: BTreeMap<Account, User>,
    generation: u64,
}
#[cfg(feature = "replication")]
impl Database {
    pub fn export_commit(&self) -> Result<Vec<u8>> {
        let db = self.fork();
        let s = db.server.state.borrow();
        let image = Committed {
            schemas: db.schemas,
            tables: db.tables,
            views: db.views,
            triggers: db.triggers,
            routines: db.routines,
            procedures: db.procedures,
            accounts: s.users.clone(),
            generation: s.generation,
        };
        rmp_serde::to_vec(&image).map_err(|_| "Cannot encode committed image".into())
    }
    pub fn import_commit(&mut self, data: &[u8], local_admin: &str) -> Result<()> {
        let mut image: Committed =
            rmp_serde::from_slice(data).map_err(|_| "Invalid committed image")?;
        let id = (local_admin.to_string(), "localhost".to_string());
        if let Some(admin) = self.server.state.borrow().users.get(&id) {
            image.accounts.insert(id, admin.clone());
        }
        let db = Self {
            schemas: image.schemas,
            tables: image.tables,
            views: image.views,
            triggers: image.triggers,
            routines: image.routines,
            procedures: image.procedures,
            ..Self::new()
        };
        {
            let mut s = db.server.state.borrow_mut();
            s.users = image.accounts;
            s.generation = image.generation;
        }
        self.apply_commit(&db)
    }
}
