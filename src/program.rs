use super::*;
mod procedure;
use sqlparser::tokenizer::Token;
use syntax::{ident, word};

#[derive(Clone)]
pub(crate) enum Command {
    Admin(Vec<Token>),
    Warnings(diagnostics::Report),
    Control(prepared::Control),
    Sql(Statement, syntax::Options),
    Define(String, Program),
    Function(String, usize, Term),
    DropFunction(String, bool),
    Trigger(String, Trigger),
    Remove(String, bool, bool),
}
#[derive(Clone)]
#[cfg_attr(feature = "replication", derive(serde::Serialize, serde::Deserialize))]
pub(crate) struct Program {
    steps: Vec<procedure::Step>,
    modes: Vec<Mode>,
    slots: usize,
}
#[derive(Clone, Copy, PartialEq)]
#[cfg_attr(feature = "replication", derive(serde::Serialize, serde::Deserialize))]
enum Mode {
    In,
    Out,
    InOut,
}
pub(crate) fn parse(tokens: &[Token]) -> Result<Option<Command>> {
    let [action, kind, rest @ ..] = tokens else {
        return Ok(None);
    };
    let trigger = word(kind) == "TRIGGER";
    let function = word(kind) == "FUNCTION";
    if !function && !trigger && word(kind) != "PROCEDURE" {
        return Ok(None);
    }
    if word(action) == "DROP" {
        let (n, optional) = match rest {
            [n] => (n, false),
            [i, e, n] if word(i) == "IF" && word(e) == "EXISTS" => (n, true),
            _ => return Err("invalid DROP".into()),
        };
        if function {
            return Ok(Some(Command::DropFunction(ident(n)?, optional)));
        }
        return Ok(Some(Command::Remove(ident(n)?, optional, trigger)));
    }
    if word(action) != "CREATE" {
        return Ok(None);
    }
    let [n, tail @ ..] = rest else {
        return Err("expected routine name".into());
    };
    let mut params = vec![];
    let mut modes = vec![];
    if trigger {
        return trigger_definition(n, tail).map(Some);
    }
    require(
        tail.first() == Some(&Token::LParen),
        "expected parameter list",
    )?;
    let end = syntax::closing(tail, 0)?;
    if end > 1 {
        for p in tail[1..end].split(|t| *t == Token::Comma) {
            let (mode, p) = match p {
                [m, tail @ ..] if word(m) == "IN" => (Mode::In, tail),
                [m, tail @ ..] if !function && word(m) == "OUT" => (Mode::Out, tail),
                [m, tail @ ..] if !function && word(m) == "INOUT" => (Mode::InOut, tail),
                _ => (Mode::In, p),
            };
            modes.push(mode);
            let [name, ty] = p else {
                return Err("expected IN name INT".into());
            };
            require(
                matches!(word(ty).as_str(), "INT" | "INTEGER" | "BIGINT"),
                "expected integer parameter",
            )?;
            let name = ident(name)?;
            require(!params.contains(&name), "duplicate parameter")?;
            params.push(name);
        }
    }
    let body = &tail[end + 1..];
    if function {
        let [returns, ty, rest @ ..] = body else {
            return Err("expected RETURNS INT".into());
        };
        require(
            word(returns) == "RETURNS" && word(ty) == "INT",
            "expected RETURNS INT",
        )?;
        let rest = if rest.first().is_some_and(|t| word(t) == "DETERMINISTIC") {
            &rest[1..]
        } else {
            rest
        };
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
        return Ok(Some(Command::Function(
            ident(n)?,
            params.len(),
            Term::bind(&e, &scope, &mut [].iter())?,
        )));
    }
    Ok(Some(Command::Define(
        ident(n)?,
        procedure::compile(body, params, modes)?,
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
        self.transaction = None;
        match c {
            Command::Function(name, n, t) => {
                require(!self.schema().is_empty(), "1046 3D000 No database selected")?;
                let name = schema::key(self.schema(), &name);
                require(
                    !self.routines.contains_key(&name),
                    "1304 42000 FUNCTION already exists",
                )?;
                self.routines.insert_mut(name, (n, t));
            }
            Command::DropFunction(name, optional) => {
                require(!self.schema().is_empty(), "1046 3D000 No database selected")?;
                let name = schema::key(self.schema(), &name);
                require(
                    optional || self.routines.contains_key(&name),
                    "1305 42000 FUNCTION does not exist",
                )?;
                self.routines.remove_mut(&name);
            }
            Command::Trigger(name, t) => {
                require(!self.schema().is_empty(), "1046 3D000 No database selected")?;
                let name = schema::key(self.schema(), &name);
                let mut t = t;
                t.table = schema::key(self.schema(), &t.table);
                require(
                    !self.triggers.contains_key(&name),
                    "1359 HY000 trigger already exists",
                )?;
                t.bind(self.table(&t.table)?)?;
                t.assignments(self.table(&t.table)?)?;
                self.triggers.insert_mut(name, t);
            }
            Command::Remove(name, optional, true) => {
                require(!self.schema().is_empty(), "1046 3D000 No database selected")?;
                let name = schema::key(self.schema(), &name);
                require(
                    optional || self.triggers.contains_key(&name),
                    "1360 HY000 trigger does not exist",
                )?;
                self.triggers.remove_mut(&name);
            }
            Command::Define(name, p) => {
                require(!self.schema().is_empty(), "1046 3D000 No database selected")?;
                let name = schema::key(self.schema(), &name);
                require(
                    !self.procedures.contains_key(&name),
                    "1304 42000 PROCEDURE already exists",
                )?;
                self.procedures.insert_mut(name, p);
            }
            Command::Remove(name, optional, false) => {
                require(!self.schema().is_empty(), "1046 3D000 No database selected")?;
                let name = schema::key(self.schema(), &name);
                require(
                    optional || self.procedures.contains_key(&name),
                    "1305 42000 PROCEDURE does not exist",
                )?;
                self.procedures.remove_mut(&name);
            }
            _ => return Err("unsupported program".into()),
        }
        Ok(json!({"affectedRows":0}))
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
        let FunctionArguments::List(list) = f.args else {
            return Err("expected CALL arguments".into());
        };
        require(
            list.args.len() == p.modes.len(),
            "1318 42000 incorrect number of arguments",
        )?;
        let mut values = vec![];
        let mut outputs = vec![];
        for (i, arg) in list.args.into_iter().enumerate() {
            let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = arg else {
                return Err("expected input value".into());
            };
            let var = prepared::user_name(&e);
            if p.modes[i] != Mode::In {
                let dest = var
                    .as_ref()
                    .ok_or("1414 42000 OUT or INOUT argument is not a variable")?;
                outputs.push((i, dest.clone()));
            }
            let v = if p.modes[i] == Mode::Out {
                Cell::Null
            } else if let Some(key) = var {
                self.cache.user_value(&key)?
            } else {
                Term::bind(&e, &vec![], args)?.eval(&[])?
            };
            require(
                matches!(v, Cell::Num(_) | Cell::Null),
                "expected integer input",
            )?;
            values.push(v);
        }
        let previous = self.selected.replace(schema::parts(&name).0.to_owned());
        let result = p.run(self, &mut values, arrays);
        self.selected = previous;
        let result = result?;
        for (i, name) in outputs {
            self.cache.set_user_value(name, internal_value(&values[i]));
        }
        Ok(result)
    }
}

#[derive(Clone)]
#[cfg_attr(feature = "replication", derive(serde::Serialize, serde::Deserialize))]
pub(crate) struct Trigger {
    pub table: String,
    pub event: String,
    body: Option<Box<Statement>>,
    bounds: syntax::WriteBounds,
    pub before: Vec<(String, Expr)>,
    fields: Vec<(bool, String)>,
}
fn trigger_definition(name: &Token, tokens: &[Token]) -> Result<Command> {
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
    if word(timing) == "BEFORE" {
        let [set, assignments @ ..] = tail else {
            return Err("expected SET NEW.column".into());
        };
        require(event != "DELETE" && word(set) == "SET", "invalid trigger assignment")?;
        let mut before = vec![];
        let mut tokens = assignments.to_vec();
        for i in 1..tokens.len() {
            if tokens[i] == Token::Period && matches!(word(&tokens[i - 1]).as_str(), "NEW" | "OLD") {
                tokens[i - 1] = Token::make_keyword(&word(&tokens[i - 1]));
            }
        }
        let mut parser = Parser::new(&MySqlDialect {}).with_tokens(tokens);
        loop {
            require(
                word(&parser.next_token().token) == "NEW" && parser.consume_token(&Token::Period),
                "expected NEW.column",
            )?;
            let target = ident(&parser.next_token().token)?;
            require(parser.consume_token(&Token::Eq), "expected assignment")?;
            let expr = parser.parse_expr().map_err(|e| e.to_string())?;
            before.push((target, expr));
            if !parser.consume_token(&Token::Comma) {
                break;
            }
        }
        require(parser.peek_token().token == Token::EOF, "trailing trigger tokens")?;
        return Ok(Command::Trigger(
            ident(name)?,
            Trigger {
                table: table.value.clone(),
                event,
                body: None,
                bounds: Default::default(),
                before,
                fields: vec![],
            },
        ));
    }
    let mut fields = vec![];
    let mut body = vec![];
    let mut rest = tail;
    while !rest.is_empty() {
        if let [owner, Token::Period, col, more @ ..] = rest {
            let source = word(owner);
            if source == "OLD" || source == "NEW" {
                require(
                    !(source == "OLD" && event == "INSERT" || source == "NEW" && event == "DELETE"),
                    "invalid trigger reference",
                )?;
                fields.push((source == "OLD", ident(col)?));
                body.push(Token::Placeholder("?".into()));
                rest = more;
                continue;
            }
        }
        require(
            !matches!(rest[0], Token::Placeholder(_)),
            "unexpected trigger placeholder",
        )?;
        body.push(rest[0].clone());
        rest = &rest[1..];
    }
    let (stmt, bounds) = syntax::statement_tokens(body)?;
    require(
        matches!(stmt, Statement::Insert(_) | Statement::Update { .. } | Statement::Delete(_)),
        "expected one trigger write",
    )?;
    Ok(Command::Trigger(
        ident(name)?,
        Trigger {
            table: table.value.clone(),
            event,
            body: Some(Box::new(stmt)),
            bounds,
            before: vec![],
            fields,
        },
    ))
}
impl Trigger {
    fn assignments(&self, t: &Table) -> Result<Vec<(usize, Term)>> {
        let new = t.scope("NEW");
        let mut scope = new.clone();
        if self.event == "UPDATE" {
            scope.extend(t.scope("OLD"));
        }
        self.before.iter().map(|(name, e)| {
            let i = col(&new, &Expr::Identifier(Ident::new(name)))?;
            Ok((i, Term::bind(e, &scope, &mut [].iter())?))
        }).collect()
    }

    fn bind(&self, t: &Table) -> Result<Vec<(bool, usize)>> {
        let scope = t.scope("");
        self.fields
            .iter()
            .map(|(old, name)| Ok((*old, col(&scope, &Expr::Identifier(Ident::new(name)))?)))
            .collect()
    }
}
impl Database {
    pub(crate) fn write_rows(
        &mut self,
        n: String,
        event: &str,
        f: impl FnOnce(
            &mut Table,
            &mut Vec<u64>,
            &[(usize, Term)],
            &mut diagnostics::Diagnostics,
        ) -> Result<Value>,
    ) -> Result<Value> {
        require(
            !self.firing.contains(&n),
            "1442 HY000 trigger cannot modify invoking table",
        )?;
        let mut ids = vec![];
        let mut d = diagnostics::Diagnostics {
            relaxed: self.relaxed,
            found_rows: self.found_rows,
            preserve_zero: self
                .mode
                .as_ref()
                .is_some_and(|m| m.split(',').any(|x| x == "NO_AUTO_VALUE_ON_ZERO")),
            ..Default::default()
        };
        if !self
            .triggers
            .iter()
            .any(|(_, tr)| tr.table == n && tr.event == event)
        {
            let result = self.edit(n.clone(), |t| f(t, &mut ids, &[], &mut d))?;
            if let Some(id) = d.generated_id {
                self.last_insert_id = id as u64;
                self.assigned_id.set(None);
            }
            self.warnings = d.messages;
            if self.shared.is_some() {
                self.touched
                    .extend(ids.into_iter().map(|id| (n.clone(), id)));
            }
            return Ok(result);
        }
        let old = self.table(&n)?.clone();
        let mut before = vec![];
        for (_, tr) in self
            .triggers
            .iter()
            .filter(|(_, t)| t.table == n && t.event == event)
        {
            before.extend(tr.assignments(&old)?);
        }
        let result = self.edit(n.clone(), |t| f(t, &mut ids, &before, &mut d))?;
        self.warnings = d.messages;
        if self.shared.is_some() {
            self.touched.extend(ids.iter().map(|id| (n.clone(), *id)));
        }
        let new = self.table(&n)?.clone();
        let triggers = self.triggers.clone();
        let insert_id = if let Some(id) = d.generated_id {
            self.assigned_id.set(None);
            id as u64
        } else {
            self.last_insert_id
        };
        self.firing.insert_mut(n.clone());
        for (_, trigger) in triggers
            .iter()
            .filter(|(_, t)| t.table == n && t.event == event)
        {
            let Some(body) = &trigger.body else { continue };
            let fields = trigger.bind(&new)?;
            for id in &ids {
                let values = fields
                    .iter()
                    .map(|&(before, i)| {
                        let t = if before { &old } else { &new };
                        t.rows
                            .get(id)
                            .map(|r| internal_value(&r[i]))
                            .ok_or_else(|| "missing trigger row".to_string())
                    })
                    .collect::<Result<Vec<_>>>()?;
                let previous = self.selected.replace(schema::parts(&n).0.to_owned());
                let options = syntax::Options { bounds: trigger.bounds.clone(), ..Default::default() };
                let fired = self.statement((*body.clone(), options), &values, false);
                self.selected = previous;
                fired?;
            }
        }
        self.last_insert_id = insert_id;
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
