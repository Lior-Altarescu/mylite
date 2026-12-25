use super::*;
mod characteristics;
use characteristics::Characteristics;
mod dates;
mod decimal;
mod integer;
mod types;
pub(crate) use types::Signature;
use types::VariableType;
mod procedure;
pub(crate) use procedure::{Record, RowProgram};
use sqlparser::tokenizer::Token;
use syntax::{ident, word};

#[derive(Clone)]
pub(crate) enum Command {
    Admin(Vec<Token>),
    Diagnostic(Vec<Token>),
    ShowEvents(Vec<Token>),
    Warnings(diagnostics::Report),
    Control(prepared::Control),
    Sql(Statement, syntax::Options),
    Program(
        Definition,
        #[cfg(not(target_arch = "wasm32"))] Option<String>,
    ),
}

#[derive(Clone)]
pub(crate) enum Definition {
    Event(Box<events::Change>),
    Define(String, Program),
    Function(String, Signature, Term, Security),
    DropFunction(String, bool),
    Alter {
        schema: Option<String>,
        name: String,
        kind: &'static str,
        options: Characteristics,
    },
    Trigger(String, Trigger, Option<(String, bool)>),
    Remove(String, bool, bool),
}
#[derive(Clone)]
pub(crate) struct Security {
    pub definer: Option<admin::Account>,
    pub invoker: bool,
    pub deterministic: bool,
    pub access: &'static str,
    pub comment: String,
    pub mode: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    pub source: Option<std::rc::Rc<str>>,
}
impl Security {
    fn parse(body: &[Token], definer: Option<admin::Account>) -> Result<(Self, &[Token])> {
        let (options, body) = Characteristics::parse(body, false)?;
        let mut security = Self {
            definer,
            invoker: false,
            mode: None,
            #[cfg(not(target_arch = "wasm32"))]
            source: None,
            deterministic: false,
            access: "CONTAINS SQL",
            comment: String::new(),
        };
        options.apply(&mut security);
        Ok((security, body))
    }

    pub(crate) fn context(
        &self,
        server: &admin::Server,
        kind: &str,
        key: &str,
    ) -> Result<admin::Server> {
        server.require_execute(kind, key)?;
        if self.invoker {
            return Ok(server.clone());
        }
        let effective = server.definer_context(self.definer.as_ref().unwrap())?;
        effective.require_execute(kind, key)?;
        Ok(effective)
    }
}
#[derive(Default)]
struct CallProgress {
    #[cfg(not(target_arch = "wasm32"))]
    capture_commits: bool,
    sets: Vec<Value>,
    wrote: bool,
    #[cfg(not(target_arch = "wasm32"))]
    commits: Vec<Database>,
}

#[derive(Clone)]
pub(crate) struct Program {
    pub security: Security,
    steps: Vec<procedure::Step>,
    parameters: Vec<Parameter>,
    slots: Vec<VariableType>,
}
impl Program {
    pub(crate) fn event_block(tokens: &[Token]) -> Result<Self> {
        let [begin, inner @ .., end] = tokens else {
            return Err("1064 42000 Incomplete event block".into());
        };
        require(
            word(begin) == "BEGIN"
                && word(end) == "END"
                && (inner.is_empty() || inner.last() == Some(&Token::SemiColon)),
            "1064 42000 Expected a semicolon before END",
        )?;
        // The scheduler has already established the event definer context.
        // This anonymous program has neither parameters nor an EXECUTE grant.
        let (security, _) = Security::parse(&[], None)?;
        if inner.is_empty() {
            return Ok(Self {
                security,
                steps: vec![],
                parameters: vec![],
                slots: vec![],
            });
        }
        procedure::compile(tokens, vec![], vec![], security)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn run_event(&self, db: &mut Database) -> Result<()> {
        functions::uuid::set_server(db.server.variable("server_id"));
        collation::begin_statement(db.connection_collation);
        numbers::begin_statement(db.mode.as_deref());
        temporal::begin_statement(db.zone.as_deref(), db.mode.as_deref(), db.week_format, db.version);
        let mut progress = CallProgress {
            capture_commits: true,
            ..Default::default()
        };
        let result = self.run(db, &mut vec![], false, &mut progress);
        db.collect_commits(progress.commits);
        result.map(|_| ())
    }
}

#[derive(Clone)]
struct Parameter {
    mode: Mode,
    name: String,
    ty: VariableType,
}
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    In,
    Out,
    InOut,
}
pub(crate) fn parse(tokens: &[Token]) -> Result<Option<Definition>> {
    let [action, kind, rest @ ..] = tokens else {
        return Ok(None);
    };
    let (kind, rest, definer) = if word(action) == "CREATE" && word(kind) == "DEFINER" {
        let [Token::Eq, tail @ ..] = rest else {
            return Err("expected DEFINER = account".into());
        };
        let (account, tail) = admin::account(tail)?;
        let [kind, rest @ ..] = tail else {
            return Err("expected object definition".into());
        };
        require(
            matches!(word(kind).as_str(), "TRIGGER" | "PROCEDURE" | "FUNCTION"),
            "unsupported DEFINER clause",
        )?;
        (kind, rest, Some(account))
    } else {
        (kind, rest, None)
    };
    let trigger = word(kind) == "TRIGGER";
    let function = word(kind) == "FUNCTION";
    if !function && !trigger && word(kind) != "PROCEDURE" {
        return Ok(None);
    }
    if word(action) == "ALTER" && !trigger {
        let (schema, name, tail) = match rest {
            [db, Token::Period, n, tail @ ..] => (Some(ident(db)?), ident(n)?, tail),
            [n, tail @ ..] => (None, ident(n)?, tail),
            _ => return Err("1064 42000 Expected a routine name".into()),
        };
        let (options, _) = Characteristics::parse(tail, true)?;
        return Ok(Some(Definition::Alter {
            schema,
            name,
            kind: if function { "FUNCTION" } else { "PROCEDURE" },
            options,
        }));
    }
    if word(action) == "DROP" {
        let (n, optional) = match rest {
            [n] => (n, false),
            [i, e, n] if word(i) == "IF" && word(e) == "EXISTS" => (n, true),
            _ => return Err("invalid DROP".into()),
        };
        if function {
            return Ok(Some(Definition::DropFunction(ident(n)?, optional)));
        }
        return Ok(Some(Definition::Remove(ident(n)?, optional, trigger)));
    }
    if word(action) != "CREATE" {
        return Ok(None);
    }
    let [n, tail @ ..] = rest else {
        return Err("expected routine name".into());
    };
    let mut params = vec![];
    let mut parameters = vec![];
    if trigger {
        return trigger_definition(n, tail, definer).map(Some);
    }
    require(
        tail.first() == Some(&Token::LParen),
        "expected parameter list",
    )?;
    let end = syntax::closing(tail, 0)?;
    // Let the type parser consume nested commas in DECIMAL(p,s).
    let mut remaining = &tail[1..end];
    while !remaining.is_empty() {
        let p = remaining;
        let (mode, p) = match p {
            [m, tail @ ..] if word(m) == "IN" => (Mode::In, tail),
            [m, tail @ ..] if !function && word(m) == "OUT" => (Mode::Out, tail),
            [m, tail @ ..] if !function && word(m) == "INOUT" => (Mode::InOut, tail),
            _ => (Mode::In, p),
        };
        let [name, ty, rest @ ..] = p else {
            return Err("expected parameter name and type".into());
        };
        let (ty, rest) = VariableType::parse(ty, rest)?;
        remaining = match rest {
            [] => &[],
            [Token::Comma, rest @ ..] if !rest.is_empty() => rest,
            _ => return Err("unexpected parameter option".into()),
        };
        let Token::Word(label) = name else {
            return Err("expected parameter name".into());
        };
        parameters.push(Parameter {
            mode,
            name: label.value.clone(),
            ty,
        });
        let name = ident(name)?;
        require(!params.contains(&name), "duplicate parameter")?;
        params.push(name);
    }
    let body = &tail[end + 1..];
    if function {
        let [returns, ty, rest @ ..] = body else {
            return Err("expected RETURNS and a type".into());
        };
        require(word(returns) == "RETURNS", "expected RETURNS")?;
        let (output, rest) = VariableType::parse(ty, rest)?;
        let (security, rest) = Security::parse(rest, definer)?;
        require(
            rest.first().is_some_and(|t| word(t) == "RETURN"),
            "expected RETURN",
        )?;
        let mut parser = Parser::new(&MySqlDialect {}).with_tokens(rest[1..].to_vec());
        let e = parser.parse_expr().map_err(|e| e.to_string())?;
        require(
            parser.peek_token().token == Token::EOF,
            "trailing function tokens",
        )?;
        let scope = params.iter().map(|p| (String::new(), p.clone())).collect();
        return Ok(Some(Definition::Function(
            ident(n)?,
            Signature {
                inputs: parameters.iter().map(|p| p.ty).collect(),
                output,
            },
            Term::bind(&e, &scope, &mut [].iter())?,
            security,
        )));
    }
    let (security, body) = Security::parse(body, definer)?;
    Ok(Some(Definition::Define(
        ident(n)?,
        procedure::compile(body, params, parameters, security)?,
    )))
}
impl Database {
    pub(crate) fn local_command(
        &mut self,
        c: Command,
        args: &[Value],
        arrays: bool,
    ) -> Result<Value> {
        if let Command::Sql(s, o) = c {
            return self.statement((s, o), args, arrays);
        }
        require(
            args.is_empty() && self.catalog.is_none(),
            "invalid routine context",
        )?;
        let Command::Program(definition, ..) = c else {
            return Err("unsupported program".into());
        };
        self.transaction = None;
        self.require_writable_ddl()?;
        match definition {
            Definition::Event(change) => return self.change_event(*change),
            Definition::Function(name, n, t, mut security) => {
                security.mode = self.mode.clone();
                security
                    .definer
                    .get_or_insert_with(|| self.server.principal());
                require(!self.schema().is_empty(), "1046 3D000 No database selected")?;
                let name = schema::key(self.schema(), &name);
                require(
                    !self.routines.contains_key(&name),
                    "1304 42000 FUNCTION already exists",
                )?;
                self.routines.insert_mut(name, (n, t, security));
            }
            Definition::Alter {
                schema,
                name,
                kind,
                options,
            } => {
                let db = schema.as_deref().unwrap_or_else(|| self.schema());
                require(!db.is_empty(), "1046 3D000 No database selected")?;
                let key = schema::key(db, &name);
                let security = if kind == "FUNCTION" {
                    self.routines.get_mut(&key).map(|(_, _, s)| s)
                } else {
                    self.procedures.get_mut(&key).map(|p| &mut p.security)
                }
                .ok_or_else(|| format!("1305 42000 {kind} does not exist"))?;
                self.server
                    .check_protected_definer(security.definer.as_ref())?;
                options.apply(security);
            }
            Definition::DropFunction(name, optional) => {
                require(!self.schema().is_empty(), "1046 3D000 No database selected")?;
                let name = schema::key(self.schema(), &name);
                require(
                    optional || self.routines.contains_key(&name),
                    "1305 42000 FUNCTION does not exist",
                )?;
                if let Some((_, _, security)) = self.routines.get(&name) {
                    self.server
                        .check_protected_definer(security.definer.as_ref())?;
                }
                self.routines.remove_mut(&name);
            }
            Definition::Trigger(name, t, placement) => {
                require(!self.schema().is_empty(), "1046 3D000 No database selected")?;
                let name = schema::key(self.schema(), &name);
                let mut t = t;
                t.mode = self.mode.clone();
                t.definer.get_or_insert_with(|| self.server.principal());
                t.table = schema::key(self.schema(), &t.table);
                require(
                    !self.triggers.contains_key(&name),
                    "1359 HY000 trigger already exists",
                )?;
                let table = self.table(&t.table)?;
                RowProgram::compile(&t, table, &self.server)?;
                let group = self.triggers.clone();
                let peers = || group.iter().filter(|(_, other)| t.same_group(other));
                let order = if let Some((anchor, follows)) = placement {
                    let reference = peers()
                        .find(|(key, _)| schema::parts(key).1.eq_ignore_ascii_case(&anchor))
                        .ok_or_else(|| format!("3011 HY000 Referenced trigger '{anchor}' for the given action time and event type does not exist."))?;
                    reference.1.order + usize::from(follows)
                } else {
                    peers().count() + 1
                };
                for (key, other) in peers().filter(|(_, other)| other.order >= order) {
                    let mut next = other.clone();
                    next.order += 1;
                    self.triggers.insert_mut(key.clone(), next);
                }
                t.order = order;
                self.triggers.insert_mut(name, t);
            }
            Definition::Remove(name, optional, true) => {
                require(!self.schema().is_empty(), "1046 3D000 No database selected")?;
                let name = schema::key(self.schema(), &name);
                require(
                    optional || self.triggers.contains_key(&name),
                    "1360 HY000 trigger does not exist",
                )?;
                let group = self.triggers.clone();
                if let Some(removed) = group.get(&name) {
                    require(
                        self.server.can_trigger(&removed.table),
                        "1142 42000 TRIGGER command denied for table",
                    )?;
                    for (key, other) in group
                        .iter()
                        .filter(|(_, t)| removed.same_group(t) && t.order > removed.order)
                    {
                        let mut next = other.clone();
                        next.order -= 1;
                        self.triggers.insert_mut(key.clone(), next);
                    }
                    self.triggers.remove_mut(&name);
                }
            }
            Definition::Define(name, mut p) => {
                p.security.mode = self.mode.clone();
                p.security
                    .definer
                    .get_or_insert_with(|| self.server.principal());
                require(!self.schema().is_empty(), "1046 3D000 No database selected")?;
                let name = schema::key(self.schema(), &name);
                require(
                    !self.procedures.contains_key(&name),
                    "1304 42000 PROCEDURE already exists",
                )?;
                self.procedures.insert_mut(name, p);
            }
            Definition::Remove(name, optional, false) => {
                require(!self.schema().is_empty(), "1046 3D000 No database selected")?;
                let name = schema::key(self.schema(), &name);
                require(
                    optional || self.procedures.contains_key(&name),
                    "1305 42000 PROCEDURE does not exist",
                )?;
                if let Some(p) = self.procedures.get(&name) {
                    self.server
                        .check_protected_definer(p.security.definer.as_ref())?;
                }
                self.procedures.remove_mut(&name);
            }
        }
        Ok(json!({"affectedRows":0}))
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn collect_commits(&mut self, mut images: Vec<Database>) {
        // The dispatcher records the last image even when a later step fails.
        images.pop();
        self.call_commits = images;
    }

    pub(crate) fn call_procedure(
        &mut self,
        f: Function,
        args: &mut Args,
        arrays: bool,
    ) -> Result<Value> {
        let mut routine = f.name.clone();
        let local = table_name(&routine)?.value.to_ascii_lowercase();
        routine.0.last_mut().unwrap().value = local;
        let name = self.table_key(&routine)?;
        let p = self
            .procedures
            .get(&name)
            .cloned()
            .ok_or("1305 42000 PROCEDURE does not exist")?;
        let effective = p.security.context(&self.server, "PROCEDURE", &name)?;
        let FunctionArguments::List(list) = f.args else {
            return Err("expected CALL arguments".into());
        };
        require(
            list.args.len() == p.parameters.len(),
            "1318 42000 incorrect number of arguments",
        )?;
        let mut values = vec![];
        let mut outputs = vec![];
        let mut bound_outputs = vec![];
        for (i, arg) in list.args.into_iter().enumerate() {
            let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = arg else {
                return Err("expected input value".into());
            };
            let var = prepared::user_name(&e);
            let mode = p.parameters[i].mode;
            if mode != Mode::In {
                if let Some(dest) = &var {
                    outputs.push((i, dest.clone()));
                } else if self.wire_columns
                    && matches!(&e, Expr::Value(Literal::Placeholder(s)) if s == "?")
                {
                    bound_outputs.push(i);
                    // OUT consumes a binding but ignores its input value.
                    if mode == Mode::Out {
                        args.next().ok_or("missing OUT parameter")?;
                    }
                } else {
                    return Err("1414 42000 OUT or INOUT argument is not a variable".into());
                }
            }
            let v = if mode == Mode::Out {
                Cell::Null
            } else if let Some(key) = var {
                self.cache.user_value(&key)?
            } else {
                Term::bind(&e, &vec![], args)?.eval(&[])?
            };
            values.push(
                p.parameters[i]
                    .ty
                    .convert(v, true, self.relaxed, &mut self.warnings)?,
            );
        }
        require(args.next().is_none(), "unused parameters")?;
        let previous = self.selected.replace(schema::parts(&name).0.to_owned());
        let caller = std::mem::replace(&mut self.server, effective);
        let mut progress = CallProgress {
            #[cfg(not(target_arch = "wasm32"))]
            capture_commits: self.wire_columns,
            ..Default::default()
        };
        // MySQL converts arguments before entering the stored SQL mode.
        let mode = std::mem::replace(&mut self.mode, p.security.mode.clone());
        let relaxed = self.relaxed;
        self.relaxed = self.mode.as_ref().is_some_and(|m| !m.contains("STRICT_"));
        numbers::begin_statement(self.mode.as_deref());
        temporal::begin_statement(self.zone.as_deref(), self.mode.as_deref(), self.week_format, self.version);
        // The caller owns argument conversion warnings. Body handlers only
        // see conditions raised by statements inside this invocation.
        let mut arguments = std::mem::take(&mut self.warnings);
        let result = p.run(self, &mut values, arrays, &mut progress);
        arguments.append(&mut self.warnings);
        self.warnings = arguments;
        self.mode = mode;
        self.relaxed = relaxed;
        numbers::begin_statement(self.mode.as_deref());
        temporal::begin_statement(self.zone.as_deref(), self.mode.as_deref(), self.week_format, self.version);
        self.server = caller;
        self.selected = previous;
        #[cfg(not(target_arch = "wasm32"))]
        self.collect_commits(progress.commits);
        if let Err(error) = result {
            // A whole-request lock retry must never replay earlier writes.
            if progress.wrote {
                self.blockers.clear();
            }
            #[cfg(not(target_arch = "wasm32"))]
            if self.wire_columns {
                self.failed_call_results = progress.sets;
            }
            return Err(error);
        }
        let mut result = result?;
        if !progress.sets.is_empty() {
            result["procedure_results"] = Value::Array(progress.sets);
        }
        if !bound_outputs.is_empty() {
            let (db, routine) = schema::parts(&name);
            let mut fields = Vec::new();
            let mut columns = Vec::new();
            let mut row = Vec::new();
            for i in bound_outputs {
                let parameter = &p.parameters[i];
                columns.push(&parameter.name);
                let mut field = parameter.ty.metadata(self.version, 63, true);
                field["db"] = json!(db);
                field["table"] = json!(routine);
                field["orgTable"] = json!(routine);
                field["orgName"] = json!(parameter.name);
                fields.push(field);
                row.push(internal_value(&values[i]));
            }
            result["procedure_out"] = json!({"fields":fields, "columns":columns, "rows":[row]});
        }
        for (i, name) in outputs {
            self.cache.set_user_value(name, internal_value(&values[i]));
        }
        Ok(result)
    }
}

#[derive(Clone)]
pub(crate) struct Trigger {
    pub table: String,
    pub event: String,
    pub order: usize,
    pub definer: Option<admin::Account>,
    pub before: bool,
    pub mode: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    pub source: Option<std::rc::Rc<str>>,
    body: Vec<Token>,
}
fn trigger_definition(
    name: &Token,
    tokens: &[Token],
    definer: Option<admin::Account>,
) -> Result<Definition> {
    let [timing, event, on, Token::Word(table), each_for, each, row, tail @ ..] = tokens else {
        return Err("invalid trigger".into());
    };
    let event = word(event);
    require(
        matches!(word(timing).as_str(), "AFTER" | "BEFORE")
            && matches!(event.as_str(), "UPDATE" | "INSERT" | "DELETE")
            && word(on) == "ON"
            && word(each_for) == "FOR"
            && word(each) == "EACH"
            && word(row) == "ROW",
        "expected AFTER trigger FOR EACH ROW",
    )?;
    let (tail, placement) = match tail {
        [position, anchor, body @ ..]
            if matches!(word(position).as_str(), "FOLLOWS" | "PRECEDES") =>
        {
            (body, Some((ident(anchor)?, word(position) == "FOLLOWS")))
        }
        _ => (tail, None),
    };
    let before = word(timing) == "BEFORE";
    let body = if tail.first().is_some_and(|t| word(t) == "BEGIN") {
        let [_, body @ .., Token::SemiColon, end] = tail else {
            return Err("expected trigger statement followed by ; END".into());
        };
        require(word(end) == "END", "expected END")?;
        body
    } else {
        tail
    };
    for pair in body.windows(2) {
        if pair[1] == Token::Period {
            let name = word(&pair[0]);
            require(
                !(name == "OLD" && event == "INSERT" || name == "NEW" && event == "DELETE"),
                "1363 HY000 Row is not available for this trigger event",
            )?;
        }
    }
    Ok(Definition::Trigger(
        ident(name)?,
        Trigger {
            table: table.value.clone(),
            event,
            before,
            definer,
            order: 0,
            mode: None,
            #[cfg(not(target_arch = "wasm32"))]
            source: None,
            body: body.to_vec(),
        },
        placement,
    ))
}

fn validate_trigger_step(tail: &[Token], before: bool) -> Result<()> {
    let first = tail.first().ok_or("empty trigger statement")?;
    match word(first).as_str() {
        "SELECT" => {
            return Err("1415 0A000 Not allowed to return a result set from a trigger".into())
        }
        "COMMIT" | "ROLLBACK" | "START" => {
            return Err("1422 HY000 Commit is not allowed in trigger".into())
        }
        _ => {}
    }
    if word(first) == "SET" && tail.get(2) == Some(&Token::Period) {
        let target = word(&tail[1]);
        require(
            target != "OLD" && (before || target != "NEW"),
            "1362 HY000 Updating this row is not allowed in trigger",
        )?;
    }
    Ok(())
}
fn trigger_write(tail: &[Token], scope: &Scope) -> Result<procedure::Step> {
    use std::ops::ControlFlow;
    require(
        !tail.iter().any(|t| matches!(t, Token::Placeholder(_))),
        "unexpected trigger placeholder",
    )?;
    let mut stmts = Parser::new(&MySqlDialect {})
        .with_tokens(tail.to_vec())
        .parse_statements()
        .map_err(|e| e.to_string())?;
    require(
        matches!(
            stmts.as_slice(),
            [Statement::Insert(_) | Statement::Update { .. } | Statement::Delete(_)]
        ),
        "expected one trigger write",
    )?;
    let mut stmt = stmts.remove(0);
    let mut fields = vec![];
    // Replace expression references only. A local can have the same name as
    // a destination column in an INSERT column list or an UPDATE target.
    if let ControlFlow::Break(error) = visit_expressions_mut(&mut stmt, |expr| {
        match expr {
            Expr::CompoundIdentifier(ids)
                if ids.len() == 2
                    && (ids[0].value.eq_ignore_ascii_case("NEW")
                        || ids[0].value.eq_ignore_ascii_case("OLD")) =>
            {
                ids[0].value.make_ascii_uppercase();
            }
            Expr::Identifier(id)
                if scope.iter().any(|(owner, name)| {
                    owner.is_empty() && name.eq_ignore_ascii_case(&id.value)
                }) => {}
            _ => return ControlFlow::Continue(()),
        }
        match col(scope, expr) {
            Ok(i) => fields.push(i),
            Err(error) => return ControlFlow::Break(error),
        }
        *expr = Expr::Value(Literal::Placeholder("?".to_owned()));
        ControlFlow::Continue(())
    }) {
        return Err(error);
    }
    Ok(procedure::Step::Sql(Box::new(stmt), fields, vec![]))
}
impl Trigger {
    fn same_group(&self, other: &Self) -> bool {
        self.table == other.table && self.event == other.event && self.before == other.before
    }
}
impl Database {
    pub(crate) fn write_rows(
        &mut self,
        n: String,
        event: &str,
        f: impl FnOnce(
            &mut Table,
            &mut table::Writes,
            &[RowProgram],
            &mut diagnostics::Diagnostics,
            &Database,
        ) -> Result<Value>,
    ) -> Result<Value> {
        require(
            !self.firing.contains(&n),
            "1442 HY000 trigger cannot modify invoking table",
        )?;
        let mut writes = table::Writes::default();
        #[cfg(not(target_arch = "wasm32"))]
        if self.capture_rows() && !self.temporary.contains(&n) {
            writes.images = Some(Vec::new());
        }
        let mut d = diagnostics::Diagnostics {
            relaxed: self.relaxed,
            found_rows: self.found_rows,
            preserve_zero: self
                .mode
                .as_ref()
                .is_some_and(|m| m.split(',').any(|x| x == "NO_AUTO_VALUE_ON_ZERO")),
            ..Default::default()
        };
        let triggers = self.triggers.clone();
        let mut matching: Vec<_> = triggers
            .iter()
            .map(|(_, t)| t)
            .filter(|t| t.table == n && t.event == event)
            .collect();
        matching.sort_by_key(|t| t.order);
        let old = (!matching.is_empty())
            .then(|| self.table(&n).cloned())
            .transpose()?;
        let mut before = vec![];
        let mut after = vec![];
        if let Some(old) = &old {
            for tr in matching {
                let program = RowProgram::compile(tr, old, &self.server)?;
                if tr.before {
                    before.push(program);
                } else {
                    after.push(program);
                }
            }
        }
        let result = self.edit(n.clone(), |t, db| f(t, &mut writes, &before, &mut d, db))?;
        self.warnings = d.messages;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(images) = writes.images.filter(|v| !v.is_empty()) {
            let flags = self.check_flags();
            self.row_log
                .append(&n, self.tables.get(&n).unwrap(), flags, images);
        }
        let ids = writes.ids;
        if self.shared.is_some() {
            self.touched.extend(ids.iter().map(|id| (n.clone(), *id)));
        }
        let Some(old) = old else { return Ok(result) };
        if after.is_empty() {
            return Ok(result);
        }
        let new = self.table(&n)?.clone();
        self.firing.insert_mut(n.clone());
        for id in &ids {
            // Match the binding scope: INSERT has NEW, DELETE has OLD and
            // UPDATE has NEW followed by OLD. Nested writes never alter these.
            let mut frame = if event == "DELETE" { &old } else { &new }
                .rows
                .get(id)
                .ok_or("missing trigger row")?
                .clone();
            if event == "UPDATE" {
                frame.extend_from_slice(old.rows.get(id).ok_or("missing trigger row")?);
            }
            for program in &after {
                program.fire(&mut frame, self, schema::parts(&n).0)?;
            }
        }
        self.firing.remove_mut(&n);
        Ok(result)
    }
}

// Internal parameters never cross the JavaScript numeric boundary.
fn internal_value(cell: &Cell) -> Value {
    match cell {
        Cell::Num(n) => json!(n),
        _ => cell.json(),
    }
}
