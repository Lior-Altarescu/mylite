mod admin;
pub use admin::separate_host;
mod collation;
mod coercion;
mod diagnostics;
mod document;
mod expr;
mod functions;
mod gtid;
pub mod interrupt;
pub use gtid::PENDING as GTID_WAIT_PENDING;
pub const LOCK_WAIT_PENDING: &str = "Internal advisory lock wait pending";
mod numbers;
mod multi;
mod online;
mod prepared;
pub use prepared::WireType;
mod program;
mod query;
mod schema;
mod session;
mod sets;
mod syntax;
mod table;
mod temporal;
mod transaction;
use expr::*;
use rpds::RedBlackTreeMap as Tree;
use serde_json::{json, Value};
use sqlparser::{
    ast::{Value as Literal, *},
    dialect::MySqlDialect,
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
    server: admin::Server,
    blocker: Option<u32>,
    sleep_interrupted: bool,
    wait_elapsed: Option<std::time::Duration>,
    session_settings: std::collections::BTreeMap<String, Cell>,
    advisory: std::cell::OnceCell<session::Advisory>,
    wire_columns: bool,
    manual_commit: bool,
    found_rows: bool,
    cache: prepared::Cache,
    shared: Option<session::Session>,
    touched: Vec<(String, u64)>,
    triggers: Tree<String, program::Trigger>,
    firing: rpds::RedBlackTreeSet<String>,
    routines: Tree<String, (usize, Term)>,
    procedures: Tree<String, program::Program>,
    views: Tree<String, Box<Query>>,
    tables: Tree<String, Table>,
    transaction: Option<transaction::Transaction>,
    temporary: rpds::RedBlackTreeSet<String>,
    selected: Option<String>,
    schemas: rpds::RedBlackTreeSet<String>,
    catalog: Option<String>,
    session_id: u32,
    outer_rows: Vec<(std::rc::Rc<Scope>, std::rc::Rc<Row>)>,
    last_insert_id: u64,
    assigned_id: std::rc::Rc<std::cell::Cell<Option<u64>>>,
    row_count: i64,
    connection_collation: Option<&'static str>,
    zone: Option<String>,
    read_committed: bool,
    next_read_committed: Option<bool>,
    mode: Option<String>,
    warnings: Vec<(u16, String)>,
    // Query clones share this statement's first GROUP_CONCAT truncation.
    concat_cut: Option<std::rc::Rc<std::cell::Cell<Option<usize>>>>,
    has_error: bool,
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
    fn query(&mut self, sql: &str, args: &[Value], arrays: bool) -> Result<Value> {
        let mut stmts = syntax::parse(sql)?;
        require(stmts.len() == 1, "expected one statement")?;
        let stmt = stmts.pop().unwrap();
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
        if let Some(result) = self.control(&stmt, args) {
            return result;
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
        // Subquery clones share this statement's setter. Nested trigger
        // statements get an independent slot and restore the caller's slot.
        draft.assigned_id = Default::default();
        let mut result = draft.apply(stmt, &mut params, arrays, options)?;
        if let Some(id) = draft.assigned_id.get() {
            draft.last_insert_id = id;
            if result.get("affectedRows").is_some() {
                result["insertId"] = json!(id);
            }
        }
        draft.assigned_id = self.assigned_id.clone();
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
    fn edit(&mut self, n: String, f: impl FnOnce(&mut Table) -> Result<Value>) -> Result<Value> {
        let mut t = self.table(&n)?.clone();
        let result = f(&mut t)?;
        self.tables.insert_mut(n, t);
        Ok(result)
    }
    fn modify(
        &mut self,
        t: TableWithJoins,
        set: Option<Vec<Assignment>>,
        filter: Option<Expr>,
        bounds: syntax::WriteBounds,
        args: &mut Args,
    ) -> Result<Value> {
        require(
            t.joins.is_empty() || (bounds.limit.is_none() && bounds.order.is_empty()),
            "1221 HY000 Incorrect usage of UPDATE or DELETE with ORDER BY or LIMIT",
        )?;
        if !t.joins.is_empty() {
            return self.joined_write(t, set, &[], filter, args);
        }
        let (target, alias) = self.resolve_table(&t.relation)?;
        let mut n = target.clone();
        let mut filter = filter;
        if let Some(view) = self.views.get(&n) {
            let (base, condition) = writable_view(view, schema::parts(&n).0)?;
            n = self.table_key(&base)?;
            if let Some(test) = condition {
                filter = Some(if let Some(e) = filter {
                    Expr::BinaryOp {
                        left: Box::new(e),
                        op: BinaryOperator::And,
                        right: Box::new(test),
                    }
                } else {
                    test
                });
            }
        }
        // Keep the statement's original persistent roots for correlated reads.
        // A direct read of the write target is not permitted by MySQL.
        let check_source = |name: &ObjectName| {
            if self.table_key(name).is_ok_and(|key| key == n || key == target) {
                std::ops::ControlFlow::Break(())
            } else {
                std::ops::ControlFlow::Continue(())
            }
        };
        require(
            visit_relations(&set, check_source).is_continue()
                && visit_relations(&filter, check_source).is_continue(),
            "1093 HY000 Cannot specify target table for update in FROM clause",
        )?;
        let owner = if matches!(t.relation, TableFactor::Table { alias: Some(_), .. }) {
            alias
        } else {
            target
        };
        let read = self.clone();
        self.write_rows(
            n,
            if set.is_some() { "UPDATE" } else { "DELETE" },
            |table, ids, before, d| table.modify(
                &read, &table.scope(&owner), set, filter, bounds, args, ids, before, d,
            ),
        )
    }
    fn apply(
        &mut self,
        stmt: Statement,
        args: &mut Args,
        arrays: bool,
        options: syntax::Options,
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
                require(
                    charset_name.eq_ignore_ascii_case("utf8mb4"),
                    "unsupported connection character set",
                )?;
                self.connection_collation = collation_name
                    .as_deref()
                    .map(collation::resolve)
                    .transpose()?;
                Ok(json!({"affectedRows":0}))
            }
            Statement::SetNamesDefault {} => {
                self.connection_collation = None;
                Ok(json!({"affectedRows":0}))
            }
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
            } if n.to_string().eq_ignore_ascii_case("time_zone") => {
                let [Expr::Value(Literal::SingleQuotedString(zone))] = value.as_slice() else {
                    return Err("expected time zone".into());
                };
                require(
                    temporal::offset(zone).is_some(),
                    "1298 HY000 Unknown time zone",
                )?;
                self.zone = Some(zone.clone());
                Ok(json!({"affectedRows":0}))
            }
            Statement::SetVariable {
                variables: OneOrManyWithParens::One(n),
                value,
                ..
            } if n.to_string().eq_ignore_ascii_case("transaction_isolation") => {
                require(self.transaction.is_none(), "1568 25001 active transaction")?;
                self.read_committed = match value.as_slice() {
                    [Expr::Value(Literal::SingleQuotedString(s))]
                        if s.eq_ignore_ascii_case("READ-COMMITTED") =>
                    {
                        true
                    }
                    [Expr::Value(Literal::SingleQuotedString(s))]
                        if s.eq_ignore_ascii_case("REPEATABLE-READ") =>
                    {
                        false
                    }
                    _ => return Err("unsupported isolation level".into()),
                };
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
            } => self.create_schema(&db_name, if_not_exists),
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
                let n = &table_name(&obj_name)?.value;
                let ddl = self.table(&self.table_key(&obj_name)?)?.definition_sql();
                let row = if arrays {
                    json!([n, ddl])
                } else {
                    json!({"Table":n,"Create Table":ddl})
                };
                Ok(json!({"rows":[row]}))
            }
            Statement::ShowTables {
                full,
                show_options,
                extended: false,
                history: false,
                terse: false,
                external: false,
            } => {
                require(
                    show_options.to_string().trim().is_empty(),
                    "unsupported SHOW TABLES options",
                )?;
                let rows: Vec<_> = self
                    .permanent()
                    .filter(|(key, _)| schema::parts(key).0 == self.schema())
                    .map(|(key, _)| (schema::parts(key).1, "BASE TABLE"))
                    .chain(
                        self.views
                            .iter()
                            .filter(|(name, _)| self.schema() == schema::parts(name).0)
                            .map(|(name, _)| (schema::parts(name).1, "VIEW")),
                    )
                    .collect::<std::collections::BTreeMap<_, _>>()
                    .into_iter()
                    .map(|(name, kind)| match (arrays, full) {
                        (true, true) => json!([name, kind]),
                        (true, false) => json!([name]),
                        (false, true) => {
                            json!({(format!("Tables_in_{}",self.schema())):name,"Table_type":kind})
                        }
                        (false, false) => json!({(format!("Tables_in_{}",self.schema())):name}),
                    })
                    .collect();
                Ok(json!({"rows":rows}))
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
                    !self.tables.contains_key(&n) && (or_replace || !self.views.contains_key(&n)),
                    "1050 42S01 table exists",
                )?;
                self.views.remove_mut(&n);
                self.select_rows(&query, &mut [].iter(), false)?;
                self.views.insert_mut(n, query);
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
                let copy = self.table(&n)?.empty_copy(name.clone(), false, false)?;
                self.tables.insert_mut(n, copy);
                Ok(json!({"affectedRows":0}))
            }
            Statement::CreateTable(mut c) => {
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
                    let t = self.table(&n)?.renamed(table_name.clone())?;
                    self.tables.remove_mut(&n);
                    self.tables.insert_mut(target.clone(), t);
                    if schema::parts(&n).0 == schema::parts(&target).0 {
                        self.rename_references(&n, Some(crate::table_name(table_name)?), None)?;
                    }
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
                let renames: Vec<_> = operations.iter().filter_map(|op| match op {
                    AlterTableOperation::RenameColumn { old_column_name, new_column_name } => {
                        Some((old_column_name.clone(), new_column_name.clone()))
                    }
                    _ => None,
                }).collect();
                let table = self.table(&n)?.alter(operations, options)?;
                self.tables.insert_mut(n.clone(), table);
                for (old, new) in &renames {
                    self.rename_references(&n, None, Some((old, new)))?;
                }
                Ok(json!({"affectedRows":0}))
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
                self.edit(self.table_key(&i.table_name)?, |t| {
                    let s = t.scope("");
                    let fields = i
                        .columns
                        .iter()
                        .map(|e| col(&s, &e.expr))
                        .collect::<Result<_>>()?;
                    if options.spatial {
                        t.spatial(name, fields)?;
                    } else {
                        t.add_index(name, fields, i.unique)?;
                    }
                    Ok(json!({"affectedRows":0}))
                })
            }
            Statement::Insert(mut i) => {
                if let Some(view) = self.views.get(&self.table_key(&i.table_name)?) {
                    i.table_name =
                        writable_view(view, schema::parts(&self.table_key(&i.table_name)?).0)?.0;
                }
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
                let read = self.clone();
                self.write_rows(
                    self.table_key(&i.table_name)?,
                    "INSERT",
                    |t, ids, before, d| t.insert(&read, i, source, args, ids, before, d),
                )
            }
            Statement::Update {
                table,
                assignments,
                selection,
                from: None,
                returning: None,
                or: None,
            } => self.modify(table, Some(assignments), selection, options.bounds, args),
            Statement::Delete(d) => {
                let FromTable::WithFromKeyword(mut tables) = d.from else {
                    return Err("expected DELETE FROM".into());
                };
                require(
                    tables.len() == 1
                        && d.using.is_none()
                        && d.order_by.is_empty()
                        && d.limit.is_none()
                        && d.returning.is_none(),
                    "unsupported DELETE clause",
                )?;
                let from = tables.pop().unwrap();
                if !d.tables.is_empty() {
                    require(options.bounds.order.is_empty() && options.bounds.limit.is_none(),
                        "1221 HY000 Incorrect usage of DELETE with ORDER BY or LIMIT")?;
                    return self.joined_write(from, None, &d.tables, d.selection, args);
                }
                require(from.joins.is_empty(), "1064 42000 Expected DELETE target")?;
                self.modify(from, None, d.selection, options.bounds, args)
            }
            Statement::Call(f) => self.call_procedure(f, args, arrays),
            Statement::Query(q) => {
                let mut result = self.select(&q, args, arrays)?;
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
            visible.shared = None;
            return visible.fork();
        }

        Self {
            server: self.server.fork(),
            triggers: self.triggers.clone(),
            routines: self.routines.clone(),
            procedures: self.procedures.clone(),
            views: self.views.clone(),
            tables: self.tables.clone(),
            temporary: self.temporary.clone(),
            selected: self.selected.clone(),
            schemas: self.schemas.clone(),
            catalog: self.catalog.clone(),
            connection_collation: self.connection_collation,
            manual_commit: self.manual_commit,
            zone: self.zone.clone(),
            read_committed: self.read_committed,
            mode: self.mode.clone(),
            socket: self.socket.clone(),
            relaxed: self.relaxed,
            version: self.version,
            ..Self::new()
        }
    }
    pub fn session(&mut self) -> std::result::Result<Self, String> {
        self.connect()
    }
    pub fn reset(&mut self) {
        self.last_insert_id = 0;
        self.row_count = 0;
        self.server.reset_roles();
        self.server.unlock_tables();
        if let Some(locks) = self.advisory.get_mut() {
            locks.reset()
        }
        self.manual_commit = false;
        self.inherit_variables();
        self.cache.reset();
        self.abort();
        self.refresh();
        self.connection_collation = None;
        self.zone = None;
        self.read_committed = false;
        self.next_read_committed = None;
        self.relaxed = false;
        self.mode = None;
        self.warnings.clear();
        self.has_error = false;
        for name in self.temporary.iter() {
            self.tables.remove_mut(name);
        }
        self.temporary = Default::default();
        self.selected = None;
        self.catalog = None;
        self.blocker = None;
        self.server.observe(self);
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

fn writable_view(q: &Query, db: &str) -> Result<(ObjectName, Option<Expr>)> {
    let SetExpr::Select(s) = &*q.body else {
        return Err("1288 HY000 view is not updatable".into());
    };
    require(
        s.from.len() == 1
            && s.from[0].joins.is_empty()
            && s.distinct.is_none()
            && matches!(s.projection.as_slice(), [SelectItem::Wildcard(_)])
            && matches!(&s.group_by,GroupByExpr::Expressions(e,_) if e.is_empty())
            && q.limit.is_none()
            && q.with.is_none()
            && s.having.is_none(),
        "1288 HY000 view is not updatable",
    )?;
    relation(&s.from[0].relation)?;
    let TableFactor::Table { name, .. } = &s.from[0].relation else {
        return Err("1288 HY000 view is not updatable".into());
    };
    let mut base = name.clone();
    if base.0.len() == 1 {
        base.0.insert(0, Ident::new(db));
    }
    Ok((base, s.selection.clone()))
}

#[cfg(not(target_arch = "wasm32"))]
impl Database {
    pub fn session_identifier(&self) -> u32 {
        self.session_id
    }
    pub fn blocking_session(&self) -> Option<u32> {
        self.blocker
    }
    pub fn reset_connection(&mut self) {
        // COM_RESET_CONNECTION retains the current database and login.
        let selected = self.selected.take();
        let catalog = self.catalog.take();
        self.reset();
        self.selected = selected;
        self.catalog = catalog;
        self.server.observe(self);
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
