use super::*;

const SYSTEM_READ_ONLY: &str = "1238 HY000 Variable 'system_time_zone' is a read only variable";

pub(crate) fn global_assignment(t: &[Token]) -> bool {
    kw(t, 0) == "SET"
        && matches!(
            kw(t, 1).as_str(),
            "GLOBAL" | "@@GLOBAL" | "PERSIST" | "PERSIST_ONLY"
        )
        && matches!(
            kw(t, if kw(t, 1) == "@@GLOBAL" { 3 } else { 2 }).as_str(),
            "TIME_ZONE" | "SYSTEM_TIME_ZONE"
        )
}

impl Database {
    // A session copies the global value on connect, reset or SET ... DEFAULT.
    // None means the UTC-backed SYSTEM zone, never a live link to the global.
    pub(crate) fn default_zone(&self) -> Option<String> {
        match self.server.variable("time_zone") {
            Some(Text(name)) if name != "SYSTEM" => Some(name),
            _ => None,
        }
    }

    pub(crate) fn zone_value(&self, expr: &Expr, args: &mut Args, scope: &str) -> Result<String> {
        let only = scope == "PERSIST_ONLY";
        if matches!(expr,Expr::Identifier(i) if i.quote_style.is_none() && i.value.eq_ignore_ascii_case("DEFAULT"))
        {
            return Ok(if scope == "SESSION" {
                self.default_zone().unwrap_or_else(|| "SYSTEM".into())
            } else {
                "SYSTEM".into()
            });
        }
        let cell = if let Some(name) = prepared::user_name(expr) {
            self.cache.user_value(&name)?
        } else if matches!(expr,Expr::Identifier(i) if i.quote_style.is_none() && i.value.starts_with("@@"))
            || matches!(expr,Expr::CompoundIdentifier(parts) if parts[0].value.starts_with("@@"))
        {
            self.checked_variable(&expr.to_string())?
        } else if let Expr::Identifier(i) = expr {
            Text(i.value.clone())
        } else {
            Term::bind(expr, &vec![], args)?.eval(&[])?
        };
        match cell.raw() {
            Text(zone) if only => Ok(zone),
            Text(zone) => temporal::session_zone(&zone),
            Null if only => Ok(String::new()),
            Null => {
                Err("1231 42000 Variable 'time_zone' can't be set to the value of 'NULL'".into())
            }
            _ => Err("1232 42000 Incorrect argument type to variable 'time_zone'".into()),
        }
    }

    pub(crate) fn set_global_zone(&mut self, t: &[Token], args: &[Value]) -> Result<Value> {
        let scope = kw(t, 1);
        let start = if scope == "@@GLOBAL" {
            require(t.get(2) == Some(&Token::Period), INVALID)?;
            3
        } else {
            2
        };
        require(kw(t, start) != "SYSTEM_TIME_ZONE", SYSTEM_READ_ONLY)?;
        self.check_persist_privileges(scope == "PERSIST_ONLY")?;
        require(t.get(start + 1) == Some(&Token::Eq), INVALID)?;
        let mut parser = Parser::new(&MySqlDialect {}).with_tokens(t[start + 2..].to_vec());
        let expr = parser.parse_expr().map_err(|_| INVALID)?;
        require(parser.peek_token().token == Token::EOF, INVALID)?;
        let mut values = args.iter();
        let zone = self.zone_value(&expr, &mut values, &scope)?;
        require(values.next().is_none(), "unexpected parameters")?;
        let mut state = self.server.state.borrow_mut();
        if matches!(scope.as_str(), "PERSIST" | "PERSIST_ONLY") {
            state.persist(|records| {
                records.insert("time_zone".into(), zone.clone());
            })?;
        }
        if scope != "PERSIST_ONLY" {
            state.set_runtime("time_zone".into(), Text(zone));
        }
        self.warnings.clear();
        self.has_error = false;
        Ok(json!({"affectedRows":0}))
    }
}
