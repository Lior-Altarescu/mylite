use super::*;
use program::Command;
use sqlparser::tokenizer::{Token, Tokenizer};
use syntax::{ident, word};
const UNKNOWN: &str = "1243 HY000 Unknown prepared statement handler";
#[derive(Clone)]
pub(super) struct Plan {
    cmd: Command,
    count: u32,
    swap: bool,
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
    Execute(String, Vec<String>),
    Free(String),
    Set(String, Expr),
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
        ("EXECUTE", [_, n, rest @ ..]) => {
            let mut vars = vec![];
            if !rest.is_empty() {
                require(word(&rest[0]) == "USING", "expected USING")?;
                for arg in rest[1..].split(|t| t == &Token::Comma) {
                    require(arg.len() == 1, "expected user variable")?;
                    let name = ident(&arg[0])?;
                    require(name.starts_with('@'), "expected user variable")?;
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
            let e = parser.parse_expr().map_err(|e| e.to_string())?;
            require(
                parser.peek_token().token == Token::EOF,
                "trailing SET tokens",
            )?;
            Control::Set(ident(n)?, e)
        }
        _ => return Ok(None),
    };
    Ok(Some(cmd))
}
impl Database {
    pub(super) fn prepared_control(
        &mut self,
        c: Control,
        args: &[Value],
        arrays: bool,
    ) -> Result<Value> {
        match c {
            Control::Set(name, e) => {
                let mut values = args.iter();
                let v = Term::bind(&e, &vec![], &mut values)?.eval(&[])?;
                require(values.next().is_none(), "unused parameter")?;
                self.cache.vars.insert_mut(name, v.json());
            }
            Control::Prepare(name, sql) => {
                if let Some(&id) = self.cache.names.get(&name) {
                    self.release(id)?;
                    self.cache.names.remove_mut(&name);
                }
                let id = self.prepare(&sql)?;
                self.cache.names.insert_mut(name, id);
            }
            Control::Execute(name, vars) => {
                let id = *self.cache.names.get(&name).ok_or(UNKNOWN)?;
                let values = vars
                    .iter()
                    .map(|k| self.cache.vars.get(k).cloned().unwrap_or(Value::Null))
                    .collect::<Vec<_>>();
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
        let cmd = plan.cmd.clone();
        if plan.swap {
            let mut a = args.to_vec();
            a.swap(args.len() - 1, args.len() - 2);
            return self.command(cmd, &a, arrays);
        }
        self.command(cmd, args, arrays)
    }
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl Database {
    pub fn prepare(&mut self, sql: &str) -> std::result::Result<u32, String> {
        let mut commands = syntax::parse(sql)?;
        require(commands.len() == 1, "1064 42000 expected one statement")?;
        let cmd = commands.remove(0);
        require(
            matches!(cmd, Command::Sql(..)),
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
                cmd,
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
    pub fn prepared_columns(&self, id: u32) -> Vec<(String, u8)> {
        let Some(Plan {
            cmd: Command::Sql(Statement::Query(q), _),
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
        s.projection
            .iter()
            .map(|item| match item {
                SelectItem::ExprWithAlias { alias, expr } => Some((alias.value.clone(), ty(expr))),
                SelectItem::UnnamedExpr(e @ Expr::Identifier(i)) => Some((i.value.clone(), ty(e))),
                SelectItem::UnnamedExpr(e) => Some((e.to_string(), ty(e))),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default()
    }
}
