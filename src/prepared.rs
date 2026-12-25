use super::*;
mod bit_parameters;
mod gtid_setting;
use program::Command;
use sqlparser::tokenizer::{Token, Tokenizer};
use syntax::{ident, word};
const UNKNOWN: &str = "1243 HY000 Unknown prepared statement handler";
#[derive(Clone)]
pub(super) struct Plan {
    cmd: Command,
    setting: Option<Box<gtid_setting::Setting>>,
    count: u32,
    swap: bool,
    bit_markers: Vec<bit_parameters::Marker>,
}
#[derive(Clone, Default)]
pub(super) struct Cache {
    next: u32,
    plans: Tree<u32, Plan>,
    names: Tree<String, u32>,
    vars: Tree<String, Value>,
}
pub(super) fn user_name(e: &Expr) -> Option<String> {
    if let Expr::Identifier(id) = e {
        if id.quote_style.is_none() && id.value.starts_with('@') && !id.value.starts_with("@@") {
            return Some(id.value.to_ascii_lowercase());
        }
    }
    None
}
impl Cache {
    pub(super) fn user_value(&self, name: &str) -> Result<Cell> {
        let parameter = Expr::Value(Literal::Placeholder("?".into()));
        Term::bind(
            &parameter,
            &vec![],
            &mut std::slice::from_ref(self.vars.get(name).unwrap_or(&Value::Null)).iter(),
        )?
        .eval(&[])
    }
    pub(super) fn set_user_value(&mut self, name: String, v: Value) {
        self.vars.insert_mut(name, v);
    }
    pub(super) fn reset(&mut self) {
        *self = Self {
            next: self.next,
            ..Default::default()
        };
    }
}
#[derive(Clone)]
pub(super) enum Control {
    Prepare(String, String),
    PrepareVariable(String, String),
    Execute(String, Vec<String>),
    Free(String),
    Set(Vec<(String, Expr)>),
}
pub(super) fn parse(t: &[Token]) -> Result<Option<Control>> {
    let Some(first) = t.first() else {
        return Ok(None);
    };
    let cmd = match (word(first).as_str(), t) {
        (
            "PREPARE",
            [_, n, from, Token::SingleQuotedString(sql) | Token::DoubleQuotedString(sql)],
        ) if word(from) == "FROM" => Control::Prepare(ident(n)?, sql.clone()),
        ("PREPARE", [_, n, from, var])
            if word(from) == "FROM"
                && word(var).starts_with('@')
                && !word(var).starts_with("@@") =>
        {
            Control::PrepareVariable(ident(n)?, ident(var)?)
        }
        ("EXECUTE", [_, n, rest @ ..]) => {
            let mut vars = vec![];
            if !rest.is_empty() {
                require(word(&rest[0]) == "USING", "expected USING")?;
                for arg in rest[1..].split(|t| t == &Token::Comma) {
                    require(arg.len() == 1, "expected user variable")?;
                    let name = ident(&arg[0])?;
                    require(
                        name.starts_with('@') && !name.starts_with("@@"),
                        "expected user variable",
                    )?;
                    vars.push(name);
                }
            }
            Control::Execute(ident(n)?, vars)
        }
        ("DROP" | "DEALLOCATE", [_, prep, n]) if word(prep) == "PREPARE" => {
            Control::Free(ident(n)?)
        }
        ("SET", [_, n, Token::Eq, rest @ ..])
            if word(n).starts_with('@') && !word(n).starts_with("@@") =>
        {
            let mut parser = Parser::new(&MySqlDialect {}).with_tokens(rest.to_vec());
            let mut name = ident(n)?;
            let mut assignments = vec![];
            loop {
                let e = parser.parse_expr().map_err(|e| e.to_string())?;
                assignments.push((name.to_ascii_lowercase(), e));
                match parser.next_token().token {
                    Token::EOF => break,
                    Token::Comma => {
                        name = ident(&parser.next_token().token)?;
                        require(
                            name.starts_with('@')
                                && !name.starts_with("@@")
                                && parser.next_token().token == Token::Eq,
                            "expected user variable assignment",
                        )?;
                    }
                    _ => return Err("trailing SET tokens".into()),
                }
            }
            Control::Set(assignments)
        }
        _ => return Ok(None),
    };
    Ok(Some(cmd))
}
impl Database {
    fn named_arguments(&self, name: &str, vars: &[String]) -> Result<(u32, Vec<Value>)> {
        let id = *self.cache.names.get(name).ok_or(UNKNOWN)?;
        require(
            self.parameter_count(id)? as usize == vars.len(),
            "1210 HY000 Incorrect arguments to EXECUTE",
        )?;
        let args = vars
            .iter()
            .map(|k| self.cache.vars.get(k).cloned().unwrap_or(Value::Null))
            .collect();
        Ok((id, args))
    }

    // Resolve SQL-level EXECUTE using the same connection-local names and
    // variables as embedded execution. Only the wire owner can seed the log.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn wire_query(
        &mut self,
        sql: &str,
        seed: impl FnOnce(&mut Self, u32, &[Value]) -> Result<Value>,
    ) -> Result<Value> {
        let stmt = self.single_command(sql)?;
        if let Command::Control(Control::Execute(name, vars)) = &stmt {
            let (id, args) = self.named_arguments(name, vars)?;
            if self.prepared_log_variable(id) == Some("gtid_purged") {
                self.check_sql_prepare_state()?;
                return seed(self, id, &args);
            }
        }
        self.command(stmt, &[], false)
    }

    fn prepare_named(&mut self, name: String, sql: Option<String>) -> Result<()> {
        if let Some(&id) = self.cache.names.get(&name) {
            self.release(id)?;
            self.cache.names.remove_mut(&name);
        }
        let id = self.prepare(&sql.ok_or("1064 42000 Expected SQL text in user variable")?)?;
        self.cache.names.insert_mut(name, id);
        Ok(())
    }

    pub(super) fn prepared_control(
        &mut self,
        c: Control,
        args: &[Value],
        arrays: bool,
    ) -> Result<Value> {
        match c {
            Control::Set(assignments) => {
                let mut values = args.iter();
                let mut cache = self.cache.clone();
                for (name, e) in assignments {
                    let v = if let Some(source) = user_name(&e) {
                        cache.user_value(&source)?
                    } else if matches!(&e, Expr::Identifier(i) if i.quote_style.is_none() && i.value.starts_with("@@"))
                        || matches!(&e, Expr::CompoundIdentifier(ids) if ids[0].quote_style.is_none() && ids[0].value.starts_with("@@"))
                    {
                        self.checked_variable(&e.to_string())?
                    } else {
                        Term::bind(&e, &vec![], &mut values)?.eval(&[])?
                    };
                    cache.vars.insert_mut(name, v.json());
                }
                require(values.next().is_none(), "unused parameter")?;
                self.cache.vars = cache.vars;
            }
            Control::Prepare(name, sql) => self.prepare_named(name, Some(sql))?,
            Control::PrepareVariable(name, var) => {
                let sql = self
                    .cache
                    .vars
                    .get(&var)
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                self.prepare_named(name, sql)?;
            }
            Control::Execute(name, vars) => {
                let (id, values) = self.named_arguments(&name, &vars)?;
                return self.execute_prepared(id, &values, arrays);
            }
            Control::Free(name) => {
                let id = *self.cache.names.get(&name).ok_or(UNKNOWN)?;
                self.release(id)?;
                self.cache.names.remove_mut(&name);
            }
        }
        Ok(json!({"affectedRows":0}))
    }
    pub fn execute_prepared(&mut self, id: u32, args: &[Value], arrays: bool) -> Result<Value> {
        let plan = self.cache.plans.get(&id).ok_or(UNKNOWN)?;
        require(
            plan.count as usize == args.len(),
            "1210 HY000 Incorrect arguments to EXECUTE",
        )?;
        if plan.setting.is_some() {
            let plan = self.cache.plans.get_mut(&id).ok_or(UNKNOWN)?;
            let setting = plan.setting.as_mut().ok_or(UNKNOWN)?;
            let mut warnings = vec![];
            let command = setting.session_command(&plan.cmd, args, &mut warnings)?;
            let result = self.command_with_protocol(command, &[], arrays, true)?;
            if !warnings.is_empty() {
                self.warnings
                    .extend(warnings.into_iter().map(|message| (1292, message)));
                self.refresh_thread_diagnostics();
            }
            return Ok(result);
        }
        let cmd = plan.cmd.clone();
        if plan.swap || !plan.bit_markers.is_empty() {
            let mut a = args.to_vec();
            if plan.swap {
                a.swap(args.len() - 1, args.len() - 2);
            }
            let plan = self.cache.plans.get_mut(&id).ok_or(UNKNOWN)?;
            let (converted, mut warnings) = diagnostics::collect_expression_warnings(|| {
                bit_parameters::convert(&mut plan.bit_markers, &mut a)
            });
            converted?;
            let result = self.command_with_protocol(cmd, &a, arrays, true)?;
            if !warnings.is_empty() {
                warnings.append(&mut self.warnings);
                self.warnings = warnings;
                self.refresh_thread_diagnostics();
            }
            return Ok(result);
        }
        self.command_with_protocol(cmd, args, arrays, true)
    }
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl Database {
    pub fn prepare(&mut self, sql: &str) -> std::result::Result<u32, String> {
        let mut commands = syntax::parse(sql)?;
        require(commands.len() == 1, "1064 42000 expected one statement")?;
        #[cfg(not(target_arch = "wasm32"))]
        self.capture_ddl(sql, &mut commands[0]);
        let cmd = commands.remove(0);
        let setting = match &cmd {
            Command::Admin(tokens) => gtid_setting::Setting::parse(tokens)?.map(Box::new),
            _ => None,
        };
        require(
            matches!(cmd, Command::Sql(..))
                || setting.is_some()
                || matches!(&cmd,Command::Admin(t) if admin::zones::global_assignment(t)),
            "1295 HY000 unsupported prepared command",
        )?;
        let tokens = Tokenizer::new(&MySqlDialect {}, sql)
            .tokenize()
            .map_err(|e| e.to_string())?;
        let count = tokens
            .iter()
            .filter(|t| matches!(t,Token::Placeholder(p)if p=="?"))
            .count();
        require(count <= 65535, "1390 HY000 too many placeholders")?;
        let swap = count >= 2 && syntax::comma_bounds(sql)?;
        let id = self
            .cache
            .next
            .checked_add(1)
            .ok_or("prepared handle overflow")?;
        self.cache.next = id;
        self.cache.plans.insert_mut(
            id,
            Plan {
                bit_markers: if count > 0 {
                    bit_parameters::find(&cmd)
                } else {
                    vec![]
                },
                cmd,
                setting,
                count: count as u32,
                swap,
            },
        );
        Ok(id)
    }
    pub fn parameter_count(&self, id: u32) -> std::result::Result<u32, String> {
        self.cache
            .plans
            .get(&id)
            .map(|p| p.count)
            .ok_or(UNKNOWN.into())
    }
    pub fn release(&mut self, id: u32) -> std::result::Result<(), String> {
        require(self.cache.plans.remove_mut(&id), UNKNOWN)
    }
    #[cfg(target_arch = "wasm32")]
    pub fn bound(
        &mut self,
        id: u32,
        params: &str,
        arrays: bool,
    ) -> std::result::Result<String, String> {
        let args: Vec<Value> = serde_json::from_str(params).map_err(|e| e.to_string())?;
        self.execute_prepared(id, &args, arrays)
            .map(|v| v.to_string())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Database {
    pub fn session_user_variable(&self, key: &str) -> Option<&Value> {
        self.cache.vars.get(&key.to_ascii_lowercase())
    }

    pub fn prepared_fields(&self, id: u32) -> Option<Vec<Value>> {
        let Plan {
            cmd: Command::Sql(Statement::Query(q), options),
            ..
        } = self.cache.plans.get(&id)?
        else {
            return None;
        };
        // A wildcard may expand to several columns. Label the expressions
        // on a metadata-only copy before the field resolver expands it.
        if !options.labels.is_empty() && matches!(&*q.body, SetExpr::Select(s)
            if s.projection.iter().any(|item| matches!(item,
                SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..)))) {
            let mut metadata = q.clone();
            let SetExpr::Select(s) = &mut *metadata.body else { return None };
            for (index, label) in &options.labels {
                let item = s.projection.get_mut(*index)?;
                let SelectItem::UnnamedExpr(expr) = item else { return None };
                *item = SelectItem::ExprWithAlias { expr: expr.clone(), alias: Ident::new(label) };
            }
            return self.wire_fields(&metadata);
        }
        let mut fields = self.wire_fields(q)?;
        for (index, label) in &options.labels {
            let field = fields.get_mut(*index)?;
            field["name"] = json!(label);
            if matches!(q.body.as_ref(), SetExpr::SetOperation { .. }) {
                field["orgName"] = json!(label);
            }
        }
        Some(fields)
    }
    pub fn prepared_columns(&self, id: u32) -> Vec<(String, u8)> {
        let Some(Plan {
            cmd: Command::Sql(Statement::Query(q), options),
            ..
        }) = self.cache.plans.get(&id)
        else {
            return vec![];
        };
        let SetExpr::Select(s) = &*q.body else {
            return vec![];
        };
        let table = match s.from.as_slice() {
            [source] if source.joins.is_empty() => self
                .resolve_table(&source.relation)
                .ok()
                .and_then(|(name, _)| self.tables.get(&name)),
            _ => None,
        };
        let ty = |e: &Expr| match e {
            Expr::Identifier(i) => table.and_then(|t| t.temporal_type(&i.value)).unwrap_or(253),
            _ => 253,
        };
        let mut columns = s.projection
            .iter()
            .map(|item| match item {
                SelectItem::ExprWithAlias { alias, expr } => Some((alias.value.clone(), ty(expr))),
                SelectItem::UnnamedExpr(e @ Expr::Identifier(i)) => Some((i.value.clone(), ty(e))),
                SelectItem::UnnamedExpr(e) => Some((e.to_string(), ty(e))),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default();
        for (index, label) in &options.labels {
            if let Some((name, _)) = columns.get_mut(*index) {
                name.clone_from(label);
            }
        }
        columns
    }
}
