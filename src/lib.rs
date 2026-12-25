#[cfg(not(target_arch = "wasm32"))]
pub use table::{changes::RowChanges, wire::LocalLoad};
mod admin;
#[cfg(not(target_arch = "wasm32"))]
pub use admin::storage::ClusterStore;
#[cfg(not(target_arch = "wasm32"))]
pub use admin::{PeerCertificate, ReplicationStatus, SourceOptions};
mod binary;
#[cfg(not(target_arch = "wasm32"))]
pub use binary::{unpack_bytes, wire_string};
mod collation;
mod diagnostics;
mod document;
mod events;
mod expr;
mod functions;
mod gtid;
#[cfg(not(target_arch = "wasm32"))]
mod history;
#[cfg(not(target_arch = "wasm32"))]
pub use gtid::{parse as parse_gtid_set, subtract_gtid_sets};
pub use gtid::{CLAIM_PENDING as GTID_CLAIM_PENDING, PENDING as GTID_WAIT_PENDING};
#[cfg(not(target_arch = "wasm32"))]
pub use history::{GroupBlocks, History};
mod numbers;
mod online;
mod prepared;
mod program;
mod query;
mod schema;
mod session;
#[cfg(not(target_arch = "wasm32"))]
pub use session::{LogEncoder, LoggedQuery, PreparedLog};
mod sets;
mod syntax;
mod mysql_dialect;
use mysql_dialect::MySqlDialect;
pub use syntax::split_batch;
mod table;
mod temporal;
mod transaction;
use expr::*;
use rpds::RedBlackTreeMap as Tree;
use serde_json::{json, Value};
use sqlparser::{
    ast::{Value as Literal, *},
    parser::Parser,
};
use table::Table;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

#[derive(Clone, Copy, Default)]
enum Version {
    V84,
    V97,
    V267,
    #[default]
    V2610,
}
impl Version {
    fn release(self) -> &'static str {
        match self {
            Self::V84 => "8.4.10",
            Self::V97 => "9.7.4",
            Self::V267 => "26.7.0",
            Self::V2610 => "26.10.0",
        }
    }
}
type Result<T> = std::result::Result<T, String>;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
#[derive(Default, Clone)]
pub struct Database {
    #[cfg(not(target_arch = "wasm32"))]
    table_store: Option<std::rc::Rc<table::snapshot::TableStore>>,
    #[cfg(not(target_arch = "wasm32"))]
    import_origin: Option<(String, u64)>,
    server: admin::Server,
    blockers: Vec<u32>,
    wait_elapsed: Option<std::time::Duration>,
    lock_timeout: Option<u32>,
    explicit: Option<gtid::Explicit>,
    log_bin_disabled: bool,
    foreign_checks_disabled: bool,
    unique_checks_disabled: bool,
    gtid_tag: Option<String>,
    week_format: u8,
    max_execution_time: u32,
    locked_tables: std::collections::BTreeMap<String, String>,
    advisory: std::cell::OnceCell<session::Advisory>,
    wire_columns: bool,
    wire_multi_results: bool,
    #[cfg(not(target_arch = "wasm32"))]
    call_commits: Vec<Database>,
    #[cfg(not(target_arch = "wasm32"))]
    failed_call_results: Vec<Value>,
    manual_commit: bool,
    found_rows: bool,
    cache: prepared::Cache,
    shared: Option<session::Session>,
    touched: Vec<(String, u64)>,
    // Persistent transaction journal, shared by statement drafts and savepoints.
    #[cfg(not(target_arch = "wasm32"))]
    row_log: table::changes::RowLog,
    events: Tree<String, events::Event>,
    triggers: Tree<String, program::Trigger>,
    firing: rpds::RedBlackTreeSet<String>,
    routines: Tree<String, (program::Signature, Term, program::Security)>,
    procedures: Tree<String, program::Program>,
    views: Tree<String, admin::views::View>,
    tables: Tree<String, Table>,
    transaction: Option<transaction::Transaction>,
    temporary: rpds::RedBlackTreeSet<String>,
    selected: Option<String>,
    schemas: rpds::RedBlackTreeSet<String>,
    schema_defaults: Tree<String, (String, String)>,
    catalog: Option<String>,
    session_id: u32,
    connection_collation: Option<&'static str>,
    raw_results: bool,
    zone: Option<String>,
    isolation: Option<TransactionIsolationLevel>,
    transaction_read_only: bool,
    next_isolation: Option<TransactionIsolationLevel>,
    next_read_only: Option<bool>,
    mode: Option<String>,
    warnings: Vec<(u16, String)>,
    function_warnings: std::cell::RefCell<Vec<(u16, String)>>,
    has_error: bool,
    diag_row_count: i64,
    diag_record: Option<program::Record>,
    socket: Option<String>,
    relaxed: bool,
    version: Version,
}
fn require(ok: bool, msg: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(msg.into())
    }
}
fn single(n: &ObjectName) -> Result<&Ident> {
    require(n.0.len() == 1, "expected unqualified name")?;
    Ok(&n.0[0])
}
fn plain(q: &Query) -> Result<()> {
    require(
        q.with.is_none()
            && (matches!(&*q.body, SetExpr::Select(_))
                || (q.limit.is_none() && q.offset.is_none()))
            && q.fetch.is_none()
            && q.locks.is_empty()
            && q.limit_by.is_empty()
            && q.for_clause.is_none(),
        "unsupported query clause",
    )
}
fn table_name(n: &ObjectName) -> Result<&Ident> {
    match n.0.as_slice() {
        [_, name] => Ok(name),
        _ => single(n),
    }
}
fn relation(f: &TableFactor) -> Result<(String, String)> {
    let TableFactor::Table {
        name,
        alias,
        args: None,
        with_hints,
        version: None,
        partitions,
        ..
    } = f
    else {
        return Err("expected plain table".into());
    };
    require(
        with_hints.is_empty()
            && partitions.is_empty()
            && alias.as_ref().is_none_or(|a| a.columns.is_empty()),
        "unsupported table options",
    )?;
    let n = table_name(name)?.value.clone();
    Ok((
        n.clone(),
        alias.as_ref().map_or(n, |a| a.name.value.clone()),
    ))
}
impl Database {
    pub fn autocommit(&self) -> bool {
        !self.manual_commit
    }
    pub fn configure_client(&mut self, found_rows: bool, charset: u8) {
        self.found_rows = found_rows;
        self.connection_collation = match charset {
            45 => Some("utf8mb4_general_ci"),
            46 => Some("utf8mb4_bin"),
            224 => Some("utf8mb4_unicode_ci"),
            _ => None,
        };
    }
    pub fn set_socket(&mut self, path: String) {
        self.socket = Some(path);
    }
    pub fn execute(&mut self, sql: &str, args: &[Value]) -> Result<Value> {
        self.query(sql, args, false)
    }
    fn single_command(&self, sql: &str) -> Result<program::Command> {
        let mut stmts = syntax::parse(sql)?;
        require(stmts.len() == 1, "expected one statement")?;
        #[cfg(not(target_arch = "wasm32"))]
        self.capture_ddl(sql, &mut stmts[0]);
        Ok(stmts.pop().unwrap())
    }
    fn query(&mut self, sql: &str, args: &[Value], arrays: bool) -> Result<Value> {
        let stmt = self.single_command(sql)?;
        // sqlparser normalizes LIMIT offset,count to LIMIT count OFFSET offset.
        // Keep the two positional bindings in the order written by the caller.
        if args.len() >= 2
            && sql.to_ascii_uppercase().contains("LIMIT")
            && syntax::comma_bounds(sql)?
        {
            let mut bound = args.to_vec();
            bound.swap(args.len() - 2, args.len() - 1);
            return self.command(stmt, &bound, arrays);
        }
        self.command(stmt, args, arrays)
    }
    pub fn exec(&mut self, sql: &str, arrays: bool) -> Result<Vec<Value>> {
        let statements = syntax::parse(sql)?;
        statements
            .into_iter()
            .map(|stmt| self.command(stmt, &[], arrays))
            .collect()
    }
    fn statement(
        &mut self,
        (stmt, mut options): (Statement, syntax::Options),
        args: &[Value],
        arrays: bool,
    ) -> Result<Value> {
        if let Some(result) = self.control(&stmt, args, options.consistent_snapshot) {
            return result;
        }
        // Routine and trigger bodies also enter here without session dispatch.
        if matches!(
            stmt,
            Statement::Insert(_) | Statement::Update { .. } | Statement::Delete(_)
        ) {
            self.require_writable_transaction()?;
        }
        // MySQL commits pending work before non-temporary DDL, even if execution fails.
        if matches!(&stmt,Statement::CreateTable(c) if !c.temporary)
            || matches!(
                &stmt,
                Statement::CreateDatabase { .. }
                    | Statement::Truncate { .. }
                    | Statement::CreateView { .. }
                    | Statement::CreateIndex(_)
                    | Statement::AlterTable { .. }
                    | Statement::Drop {
                        temporary: false,
                        ..
                    }
            )
        {
            require(args.is_empty(), "unexpected DDL parameters")?;
            self.transaction = None;
            self.require_writable_ddl()?;
        }
        if let Statement::Call(f) = stmt {
            return self.call_procedure(f, &mut args.iter(), arrays);
        }
        let mut params = args.iter();
        // The draft owns only persistent roots until a write. Publish after all validation.
        let mut draft = self.clone();
        let mutations = matches!(stmt, Statement::Update { .. } | Statement::Delete(_))
            || matches!(&stmt,Statement::Insert(i) if i.on.is_some()||i.replace_into);
        let validate = !matches!(
            stmt,
            Statement::Query(_) | Statement::Use(_) | Statement::ShowCreate { .. }
        );
        options.relaxed = self.relaxed;
        let result = draft.apply(stmt, &mut params, arrays, options)?;
        require(params.next().is_none(), "unused parameters")?;
        if validate {
            draft.references(self, mutations)?;
        }
        *self = draft;
        Ok(result)
    }
    fn table(&self, n: &str) -> Result<&Table> {
        self.tables.get(n).ok_or_else(|| {
            format!(
                "1146 42S02 Table '{}.{}' doesn't exist",
                schema::parts(n).0,
                schema::parts(n).1
            )
        })
    }
    fn edit(
        &mut self,
        n: String,
        f: impl FnOnce(&mut Table, &Self) -> Result<Value>,
    ) -> Result<Value> {
        let mut t = self.table(&n)?.clone();
        let result = f(&mut t, self)?;
        self.tables.insert_mut(n, t);
        Ok(result)
    }
    fn modify(
        &mut self,
        t: TableWithJoins,
        set: Option<Vec<Assignment>>,
        filter: Option<Expr>,
        args: &mut Args,
    ) -> Result<Value> {
        require(t.joins.is_empty(), "multi-table write unsupported")?;
        let (mut n, alias) = self.resolve_table(&t.relation)?;
        let event = if set.is_some() { "UPDATE" } else { "DELETE" };
        let view = if self.views.contains_key(&n) {
            let (base, write) = self.view_target(
                &n,
                admin::views::Mutation::Modify {
                    assignments: set.as_deref(),
                    filter: filter.as_ref(),
                },
            )?;
            n = self.table_key(&base)?;
            Some(write)
        } else {
            None
        };
        self.write_rows(n, event, |t, ids, before, d, _| {
            let scope = view
                .as_ref()
                .map_or_else(|| t.scope(&alias), |v| v.scope(&alias));
            ids.view = view;
            t.modify(&scope, set, filter, args, ids, before, d)
        })
    }
    fn apply(
        &mut self,
        stmt: Statement,
        args: &mut Args,
        arrays: bool,
        mut options: syntax::Options,
    ) -> Result<Value> {
        if self.catalog.is_some()
            && !matches!(stmt, Statement::Use(_))
            && !matches!(&stmt, Statement::Query(_))
        {
            return Err("system catalog tables unsupported".into());
        }
        match stmt {
            Statement::SetNames {
                charset_name,
                collation_name,
            } => {
                if !charset_name.eq_ignore_ascii_case("utf8mb4") {
                    if !charset_name.eq_ignore_ascii_case("utf8")
                        && !include_str!("table/catalog/character_sets.tsv")
                            .lines()
                            .skip(1)
                            .any(|line| {
                                line.split('\t')
                                    .next()
                                    .unwrap()
                                    .eq_ignore_ascii_case(&charset_name)
                            })
                    {
                        return Err(format!(
                            "1115 42000 Unknown character set: '{charset_name}'"
                        ));
                    }
                    return Err("unsupported connection character set".into());
                }
                if let Some(mode) = &collation_name {
                    collation::validate_mode(&mode.to_ascii_lowercase(), "utf8mb4")?;
                }
                self.connection_collation = collation_name
                    .as_deref()
                    .map(collation::resolve)
                    .transpose()?;
                self.raw_results = false;
                Ok(json!({"affectedRows":0}))
            }
            Statement::SetNamesDefault {} => {
                self.raw_results = false;
                self.connection_collation = None;
                Ok(json!({"affectedRows":0}))
            }
            Statement::LockTables { tables } => self.lock_tables(&tables),
            Statement::UnlockTables => {
                self.release_table_locks();
                self.locked_tables.clear();
                Ok(json!({"affectedRows":0}))
            }
            Statement::Analyze { table_name, .. } => self.analyze_table(&table_name, arrays),
            Statement::ShowVariable { variable } => {
                let [kind, from, name] = variable.as_slice() else {
                    return Err("unsupported SHOW".into());
                };
                require(
                    matches!(
                        kind.value.to_ascii_uppercase().as_str(),
                        "INDEX" | "INDEXES" | "KEYS"
                    ) && matches!(from.value.to_ascii_uppercase().as_str(), "FROM" | "IN"),
                    "unsupported SHOW",
                )?;
                Ok(self
                    .table(&self.table_key(&ObjectName(vec![name.clone()]))?)?
                    .show_indexes(&name.value, arrays))
            }
            Statement::ExplainTable { table_name, .. } => Ok(self
                .table(&self.table_key(&table_name)?)?
                .describe(arrays, false)),
            Statement::ShowColumns {
                full,
                extended: false,
                show_options: o,
            } if o.filter_position.is_none() && o.limit.is_none() => {
                let name = o
                    .show_in
                    .and_then(|i| i.parent_name)
                    .ok_or("expected table")?;
                Ok(self.table(&self.table_key(&name)?)?.describe(arrays, full))
            }
            Statement::ShowVariables {
                filter: Some(ShowStatementFilter::Like(key)),
                ..
            } if !key.contains('%') => Ok(self.show_variable(&key, arrays)),
            Statement::SetVariable {
                variables: OneOrManyWithParens::One(n),
                value,
                ..
            } if matches!(
                n.to_string().to_ascii_lowercase().as_str(),
                "character_set_results"
                    | "@@character_set_results"
                    | "@@session.character_set_results"
                    | "@@local.character_set_results"
            ) =>
            {
                let [expr] = value.as_slice() else {
                    return Err("expected one character set".into());
                };
                let cell = if let Expr::Identifier(i) = expr {
                    Cell::Text(i.value.clone())
                } else {
                    Term::bind(expr, &vec![], args)?.eval(&[])?.raw()
                };
                self.raw_results = match cell {
                    Cell::Null => true,
                    Cell::Text(name)
                        if name.eq_ignore_ascii_case("utf8mb4")
                            || name.eq_ignore_ascii_case("DEFAULT") =>
                    {
                        false
                    }
                    _ => return Err("unsupported result character set".into()),
                };
                Ok(json!({"affectedRows":0}))
            }
            Statement::SetVariable {
                variables: OneOrManyWithParens::One(n),
                ..
            } if matches!(
                n.to_string().to_ascii_lowercase().as_str(),
                "system_time_zone"
                    | "@@system_time_zone"
                    | "@@session.system_time_zone"
                    | "@@local.system_time_zone"
            ) =>
            {
                return Err("1238 HY000 Variable 'system_time_zone' is a read only variable".into())
            }
            Statement::SetVariable {
                variables: OneOrManyWithParens::One(n),
                value,
                ..
            } if matches!(
                n.to_string().to_ascii_lowercase().as_str(),
                "time_zone" | "@@time_zone" | "@@session.time_zone" | "@@local.time_zone"
            ) =>
            {
                let [expr] = value.as_slice() else {
                    return Err("expected time zone".into());
                };
                let zone = self.zone_value(expr, args, "SESSION")?;
                self.zone = (zone != "SYSTEM").then_some(zone);
                Ok(json!({"affectedRows":0}))
            }
            Statement::SetVariable {
                variables: OneOrManyWithParens::One(n),
                value,
                ..
            } if matches!(
                n.to_string().to_ascii_lowercase().as_str(),
                "transaction_isolation"
                    | "@@transaction_isolation"
                    | "@@session.transaction_isolation"
                    | "transaction_read_only"
                    | "@@transaction_read_only"
                    | "@@session.transaction_read_only"
            ) =>
            {
                require(value.len() == 1, "1064 42000 Expected one value")?;
                let key = n.to_string().to_ascii_lowercase();
                let name = key.rsplit('.').next().unwrap().trim_start_matches('@');
                let raw = value[0].to_string();
                let v = raw.trim_matches(['\'', '"']);
                let invalid =
                    || format!("1231 42000 Variable '{name}' can't be set to the value of '{v}'");
                if name == "transaction_isolation" {
                    self.isolation = match v.to_ascii_uppercase().as_str() {
                        "READ-COMMITTED" => Some(TransactionIsolationLevel::ReadCommitted),
                        "READ-UNCOMMITTED" => Some(TransactionIsolationLevel::ReadUncommitted),
                        "SERIALIZABLE" => Some(TransactionIsolationLevel::Serializable),
                        "REPEATABLE-READ" | "DEFAULT" => None,
                        _ => return Err(invalid()),
                    };
                    self.next_isolation = None;
                } else {
                    self.transaction_read_only = match v.to_ascii_uppercase().as_str() {
                        "ON" | "TRUE" | "1" => true,
                        "OFF" | "FALSE" | "0" | "DEFAULT" => false,
                        _ => return Err(invalid()),
                    };
                    self.next_read_only = None;
                }
                Ok(json!({"affectedRows":0}))
            }
            Statement::SetVariable {
                variables: OneOrManyWithParens::One(n),
                value,
                ..
            } if n.to_string().eq_ignore_ascii_case("sql_mode") => {
                self.set_mode(&value)?;
                Ok(json!({"affectedRows":0}))
            }
            Statement::Use(Use::Object(n)) => {
                self.use_schema(&single(&n)?.value)?;
                Ok(json!({"affectedRows":0}))
            }
            Statement::CreateDatabase {
                db_name,
                if_not_exists,
                ..
            } => self.define_schema(&db_name, if_not_exists, &options),
            Statement::Drop {
                object_type: ObjectType::Database,
                names,
                if_exists,
                ..
            } => {
                require(names.len() == 1, "expected one schema")?;
                self.drop_schema(&names[0], if_exists)
            }
            Statement::ShowDatabases { show_options, .. }
                if show_options.to_string().trim().is_empty() =>
            {
                let rows: Vec<_> = std::iter::once(schema::DEFAULT)
                    .chain(self.schemas.iter().map(String::as_str))
                    .map(|n| {
                        if arrays {
                            json!([n])
                        } else {
                            json!({"Database":n})
                        }
                    })
                    .collect();
                Ok(json!({"rows":rows,"columns":["Database"]}))
            }
            Statement::ShowCreate {
                obj_type: ShowCreateObject::Table,
                obj_name,
            } => {
                if options.schema_show {
                    let name = single(&obj_name)?.value.clone();
                    let (charset, collate) = self.schema_defaults(&name);
                    let ddl = format!(
                        "CREATE DATABASE `{}` /*!40100 DEFAULT CHARACTER SET {} COLLATE {} */",
                        name.replace('`', "``"),
                        charset,
                        collate
                    );
                    let row = if arrays {
                        json!([name, ddl])
                    } else {
                        json!({"Database":name,"Create Database":ddl})
                    };
                    require(
                        name == schema::DEFAULT || self.schemas.contains(&name),
                        "1049 42000 Unknown database",
                    )?;
                    return Ok(json!({"rows":[row],"columns":["Database","Create Database"]}));
                }
                let n = &table_name(&obj_name)?.value;
                let ddl = self.table(&self.table_key(&obj_name)?)?.show_create_sql();
                let row = if arrays {
                    json!([n, ddl])
                } else {
                    json!({"Table":n,"Create Table":ddl})
                };
                Ok(json!({"rows":[row],"columns":["Table","Create Table"]}))
            }
            Statement::ShowTables {
                full,
                mut show_options,
                extended: false,
                history: false,
                terse: false,
                external: false,
            } => {
                let scope = show_options.show_in.take();
                let database = if let Some(scope) = &scope {
                    require(scope.parent_type.is_none(), "unsupported SHOW TABLES scope")?;
                    let name =
                        &single(scope.parent_name.as_ref().ok_or("expected database")?)?.value;
                    require(
                        name == schema::DEFAULT || self.schemas.contains(name),
                        "1049 42000 Unknown database",
                    )?;
                    name.as_str()
                } else {
                    self.schema()
                };
                require(
                    show_options.to_string().trim().is_empty(),
                    "unsupported SHOW TABLES options",
                )?;
                let rows: Vec<_> = self
                    .permanent()
                    .filter(|(key, _)| schema::parts(key).0 == database)
                    .map(|(key, _)| (schema::parts(key).1, "BASE TABLE"))
                    .chain(
                        self.views
                            .iter()
                            .filter(|(name, _)| database == schema::parts(name).0)
                            .map(|(name, _)| (schema::parts(name).1, "VIEW")),
                    )
                    .collect::<std::collections::BTreeMap<_, _>>()
                    .into_iter()
                    .map(|(name, kind)| {
                        if full {
                            vec![json!(name), json!(kind)]
                        } else {
                            vec![json!(name)]
                        }
                    })
                    .collect();
                let label = format!("Tables_in_{database}");
                let mut names = vec![label.as_str()];
                if full {
                    names.push("Table_type");
                }
                Ok(self.report(&names, rows, arrays))
            }
            Statement::CreateView {
                name,
                query,
                or_replace,
                materialized: false,
                temporary: false,
                columns,
                ..
            } => {
                let n = self.table_key(&name)?;
                require(columns.is_empty(), "explicit view columns unsupported")?;
                require(
                    !options.alter_view || !self.tables.contains_key(&n),
                    "1347 HY000 Target is not a view",
                )?;
                require(
                    !self.tables.contains_key(&n) && (or_replace || !self.views.contains_key(&n)),
                    "1050 42S01 table exists",
                )?;
                if options.alter_view {
                    let previous = self.views.get(&n).ok_or("1146 42S02 View does not exist")?;
                    self.server.authorize_definer(Some(&previous.definer))?;
                    options
                        .view_definer
                        .get_or_insert_with(|| previous.definer.clone());
                    options.view_invoker.get_or_insert(previous.invoker);
                }
                self.views.remove_mut(&n);
                let mut source = self.clone();
                source.selected = Some(schema::parts(&n).0.into());
                source.check_view_sources(&query, true)?;
                source.select_rows(&query, &mut [].iter(), false)?;
                if options.view_check != admin::views::CheckOption::None
                    && !self.updatable_view(&query, schema::parts(&n).0)
                {
                    let (db, name) = schema::parts(&n);
                    return Err(format!(
                        "1368 HY000 CHECK OPTION on non-updatable view '{db}.{name}'"
                    ));
                }
                self.views.insert_mut(
                    n,
                    admin::views::View {
                        query,
                        definer: options
                            .view_definer
                            .unwrap_or_else(|| self.server.principal()),
                        invoker: options.view_invoker.unwrap_or(false),
                        check: options.view_check,
                    },
                );
                Ok(json!({"affectedRows":0}))
            }
            Statement::Drop {
                object_type: ObjectType::View,
                names,
                if_exists,
                ..
            } => {
                for obj in names {
                    let n = &self.table_key(&obj)?;
                    require(
                        if_exists || self.views.contains_key(n),
                        "1051 42S02 unknown view",
                    )?;
                    if let Some(view) = self.views.get(n) {
                        self.server.check_protected_definer(Some(&view.definer))?;
                    }
                    self.views.remove_mut(n);
                }
                Ok(json!({"affectedRows":0}))
            }
            Statement::Truncate {
                table_names,
                partitions: None,
                ..
            } => {
                require(table_names.len() == 1, "expected single truncate target")?;
                let name = &table_names[0].name;
                let n = self.table_key(name)?;
                self.check_truncate_references(&n)?;
                let copy = self.table(&n)?.empty_copy(name.clone(), false, false)?;
                self.tables.insert_mut(n, copy);
                Ok(json!({"affectedRows":0}))
            }
            Statement::CreateTable(mut c) => {
                let schema_name = if c.name.0.len() == 2 {
                    c.name.0[0].value.as_str()
                } else {
                    self.schema()
                };
                // An explicit table charset has its own default collation.
                if c.default_charset.is_none() && c.collation.is_none() {
                    if let Some((charset, collate)) = self.schema_defaults.get(schema_name) {
                        c.default_charset = Some(charset.clone());
                        c.collation = Some(collate.clone());
                    }
                }
                // MySQL 8.4 parses inline REFERENCES without installing a constraint.
                if matches!(self.version, Version::V84) {
                    for column in &mut c.columns {
                        column
                            .options
                            .retain(|opt| !matches!(opt.option, ColumnOption::ForeignKey { .. }));
                    }
                }
                require(
                    !self.views.contains_key(&self.table_key(&c.name)?),
                    "1050 42S01 view exists",
                )?;

                let n = self.table_key(&c.name)?;
                if self.tables.contains_key(&n) {
                    require(c.if_not_exists, "1050 42S01 table exists")?;
                } else {
                    if c.temporary {
                        require(
                            self.transaction.is_none(),
                            "temporary DDL during transaction unsupported",
                        )?;
                        self.temporary.insert_mut(n.clone());
                    }
                    let t = if let Some(source) = &c.like {
                        self.table(&self.table_key(source)?)?.empty_copy(
                            c.name.clone(),
                            true,
                            c.temporary,
                        )?
                    } else {
                        Table::create(c, options)?
                    };
                    self.validate_constraint_names(&n, &t)?;
                    self.tables.insert_mut(n, t);
                }
                Ok(json!({"affectedRows":0}))
            }
            Statement::AlterTable {
                name, operations, ..
            } => {
                let n = self.table_key(&name)?;
                if let [AlterTableOperation::RenameTable { table_name }] = operations.as_slice() {
                    let target = self.table_key(table_name)?;
                    require(
                        !self.tables.contains_key(&target) && !self.views.contains_key(&target),
                        "1050 42S01 table exists",
                    )?;
                    require(
                        schema::parts(&n).0 == schema::parts(&target).0
                            || !self.triggers.iter().any(|(_, t)| t.table == n),
                        "1435 HY000 Trigger in wrong schema",
                    )?;
                    let t = self.table(&n)?.renamed(table_name.clone())?;
                    self.tables.remove_mut(&n);
                    self.validate_constraint_names(&target, &t)?;
                    self.tables.insert_mut(target.clone(), t);
                    self.rename_references(&n, &target, &[])?;
                    if self.temporary.contains(&n) {
                        self.temporary.remove_mut(&n);
                        self.temporary.insert_mut(target.clone());
                    }
                    for (key, tr) in self.triggers.clone().iter() {
                        if tr.table == n {
                            let mut next = tr.clone();
                            next.table = target.clone();
                            self.triggers.insert_mut(key.clone(), next);
                        }
                    }
                    return Ok(json!({"affectedRows":0}));
                }
                let renamed = operations
                    .iter()
                    .filter_map(|op| match op {
                        AlterTableOperation::RenameColumn {
                            old_column_name: from,
                            new_column_name: to,
                        }
                        | AlterTableOperation::ChangeColumn {
                            old_name: from,
                            new_name: to,
                            ..
                        } if from != to => Some((from.clone(), to.clone())),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                let current = self.table(&n)?;
                let mut table =
                    current.alter(operations, &mut options, !self.foreign_checks_disabled)?;
                self.validate_constraint_names(&n, &table)?;
                let copied = if options.copy_algorithm {
                    table.rows.size()
                } else {
                    0
                };
                self.warnings =
                    table.update_index_statistics(current, &options, schema::parts(&n).1);
                self.tables.insert_mut(n.clone(), table);
                self.rename_references(&n, &n, &renamed)?;
                Ok(json!({"affectedRows":copied}))
            }
            Statement::Drop {
                object_type: ObjectType::Table,
                names,
                if_exists,
                temporary,
                ..
            } => {
                for obj in names {
                    let n = &self.table_key(&obj)?;
                    if !self.tables.contains_key(n) || temporary && !self.temporary.contains(n) {
                        require(if_exists, "unknown table")?;
                        continue;
                    }
                    require(
                        !temporary || self.transaction.is_none(),
                        "temporary DDL during transaction unsupported",
                    )?;
                    for (key, t) in self.triggers.clone().iter() {
                        if t.table == *n {
                            self.triggers.remove_mut(key);
                        }
                    }
                    self.tables.remove_mut(n);
                    self.temporary.remove_mut(n);
                }
                Ok(json!({"affectedRows":0}))
            }
            Statement::CreateIndex(i) => {
                require(
                    i.predicate.is_none()
                        && i.include.is_empty()
                        && i.using.is_none()
                        && !i.if_not_exists
                        && i.with.is_empty(),
                    "unsupported index options",
                )?;
                let name = single(i.name.as_ref().ok_or("index needs a name")?)?
                    .value
                    .clone();
                self.edit(self.table_key(&i.table_name)?, |t, _| {
                    let s = t.scope("");
                    let fields = i
                        .columns
                        .iter()
                        .map(|e| col(&s, &e.expr))
                        .collect::<Result<_>>()?;
                    let key = name.to_ascii_lowercase();
                    if options.spatial {
                        t.spatial(name, fields)?;
                    } else {
                        t.add_index(name, fields, i.unique)?;
                        t.prune_foreign_indexes();
                    }
                    if options.hidden_indexes.contains(&key) {
                        t.hide_index(&key)?;
                    }
                    Ok(json!({"affectedRows":0}))
                })
            }
            Statement::Insert(mut i) => {
                let key = self.table_key(&i.table_name)?;
                let view = if self.views.contains_key(&key) {
                    let (base, write) = self.view_target(
                        &key,
                        admin::views::Mutation::Insert {
                            columns: &i.columns,
                            replace: i.replace_into,
                            duplicate: i.on.is_some(),
                        },
                    )?;
                    i.table_name = base;
                    Some(write)
                } else {
                    None
                };
                if i.replace_into || i.on.is_some() {
                    let target = &self.table_key(&i.table_name)?;
                    require(
                        !self.triggers.iter().any(|(_, t)| &t.table == target),
                        "conflict writes on tables with triggers are unsupported",
                    )?;
                }
                // Materialize before editing the destination, including self-inserts.
                let source = match i.source.as_deref() {
                    Some(q) if !matches!(*q.body, SetExpr::Values(_)) => {
                        Some(self.select_rows(q, args, true)?)
                    }
                    _ => None,
                };
                self.write_rows(
                    self.table_key(&i.table_name)?,
                    "INSERT",
                    |t, ids, before, d, db| {
                        ids.view = view;
                        #[cfg(not(target_arch = "wasm32"))]
                        {
                            ids.load_warnings = options.load_warnings;
                        }
                        t.insert(i, source, args, ids, before, d, db)
                    },
                )
            }
            Statement::Update {
                table,
                assignments,
                selection,
                from: None,
                returning: None,
                or: None,
            } => self.modify(table, Some(assignments), selection, args),
            Statement::Delete(d) => {
                let FromTable::WithFromKeyword(mut tables) = d.from else {
                    return Err("expected DELETE FROM".into());
                };
                require(
                    tables.len() == 1
                        && d.tables.is_empty()
                        && d.using.is_none()
                        && d.order_by.is_empty()
                        && d.limit.is_none()
                        && d.returning.is_none(),
                    "unsupported DELETE clause",
                )?;
                self.modify(tables.pop().unwrap(), None, d.selection, args)
            }
            Statement::Query(q) => {
                let mut result = self.select(&q, args, arrays, &options.labels)?;
                if self.wire_columns && !options.binary_fields.is_empty() {
                    result["binary_fields"] = json!(options.binary_fields);
                }
                Ok(result)
            }
            _ => Err("unsupported statement".into()),
        }
    }
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl Database {
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new() -> Self {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(1);
        Self {
            session_id: NEXT.fetch_add(1, Ordering::Relaxed),
            ..Self::default()
        }
    }
    pub fn for_version(version: &str) -> std::result::Result<Self, String> {
        let version = match version {
            "8.4" => Version::V84,
            "9.7" => Version::V97,
            "26.7" => Version::V267,
            "26.10" => Version::V2610,
            _ => return Err("expected MySQL 8.4, 9.7, 26.7 or 26.10".into()),
        };
        Ok(Self {
            version,
            ..Self::new()
        })
    }
    pub fn fork(&self) -> Self {
        if self.shared.is_some() && self.transaction.is_none() {
            let mut visible = self.clone();
            visible.refresh();
            #[cfg(not(target_arch = "wasm32"))]
            visible.copy_committed_log();
            visible.shared = None;
            return visible.fork();
        }

        Self {
            server: self.server.fork(),
            #[cfg(not(target_arch = "wasm32"))]
            row_log: self.row_log.clone(),
            events: self.events.clone(),
            triggers: self.triggers.clone(),
            routines: self.routines.clone(),
            procedures: self.procedures.clone(),
            views: self.views.clone(),
            tables: self.tables.clone(),
            temporary: self.temporary.clone(),
            selected: self.selected.clone(),
            schemas: self.schemas.clone(),
            schema_defaults: self.schema_defaults.clone(),
            catalog: self.catalog.clone(),
            connection_collation: self.connection_collation,
            raw_results: self.raw_results,
            manual_commit: self.manual_commit,
            zone: self.zone.clone(),
            isolation: self.isolation,
            transaction_read_only: self.transaction_read_only,
            mode: self.mode.clone(),
            socket: self.socket.clone(),
            relaxed: self.relaxed,
            foreign_checks_disabled: self.foreign_checks_disabled,
            unique_checks_disabled: self.unique_checks_disabled,
            version: self.version,
            ..Self::new()
        }
    }
    pub fn session(&mut self) -> std::result::Result<Self, String> {
        self.connect()
    }
    /// COM_RESET_CONNECTION preserves the database selected by the client.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn reset_connection(&mut self) {
        let selected = self.selected.take();
        let catalog = self.catalog.take();
        self.reset();
        self.selected = selected;
        self.catalog = catalog;
        self.server.select_scope_schema(
            self.catalog
                .as_deref()
                .or(self.selected.as_deref())
                .unwrap_or(schema::DEFAULT),
        );
    }
    pub fn reset(&mut self) {
        self.server.reset_roles();
        if let Some(locks) = self.advisory.get_mut() {
            locks.reset()
        }
        self.manual_commit = false;
        self.lock_timeout = None;
        self.explicit = None;
        self.log_bin_disabled = false;
        self.foreign_checks_disabled = self.default_checks_disabled("foreign_key_checks");
        self.unique_checks_disabled = self.default_checks_disabled("unique_checks");
        self.gtid_tag = None;
        self.week_format = self.default_week_format();
        self.max_execution_time = self.default_execution_time();
        self.release_table_locks();
        self.locked_tables.clear();
        self.cache.reset();
        self.abort();
        self.refresh();
        self.raw_results = false;
        self.connection_collation = None;
        self.zone = self.default_zone();
        self.isolation = None;
        self.transaction_read_only = false;
        self.next_read_only = None;
        self.next_isolation = None;
        self.relaxed = false;
        self.mode = None;
        self.warnings.clear();
        self.has_error = false;
        self.diag_row_count = 0;
        self.diag_record = None;
        for name in self.temporary.iter() {
            self.tables.remove_mut(name);
        }
        self.temporary = Default::default();
        self.selected = None;
        self.catalog = None;
        self.refresh_thread_settings();
        self.refresh_thread_diagnostics();
    }
    #[cfg(target_arch = "wasm32")]
    pub fn batch(&mut self, sql: &str, arrays: bool) -> std::result::Result<String, String> {
        self.exec(sql, arrays)
            .map(|sets| Value::Array(sets).to_string())
    }
    #[cfg(target_arch = "wasm32")]
    pub fn run(
        &mut self,
        sql: &str,
        args: &str,
        arrays: bool,
    ) -> std::result::Result<String, String> {
        let args: Vec<Value> = serde_json::from_str(args).map_err(|e| e.to_string())?;
        self.query(sql, &args, arrays).map(|v| v.to_string())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Database {
    pub fn session_identifier(&self) -> u32 {
        self.session_id
    }
    pub fn blocking_session(&self) -> Option<u32> {
        // Performance Schema lists all holders. The wait graph follows the
        // most recent conflicting holder until that holder releases its lock.
        self.blockers.last().copied()
    }
    pub fn take_call_commits(&mut self) -> Vec<Database> {
        std::mem::take(&mut self.call_commits)
    }
    pub fn take_failed_call_results(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.failed_call_results)
    }
    pub fn set_multi_results(&mut self, enabled: bool) {
        self.wire_multi_results = enabled;
    }
    pub fn enable_wire_columns(&mut self) {
        self.wire_columns = true;
    }
    pub fn in_transaction(&self) -> bool {
        self.transaction.is_some()
    }
    pub fn release_name(&self) -> &'static str {
        self.version.release()
    }
}
