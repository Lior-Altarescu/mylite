// Bind GTID values as data. The owner of the binary log applies global
// GTID_PURGED, while GTID_NEXT belongs to this database session.
use super::*;

#[derive(Clone)]
pub(super) struct Setting {
    target: Target,
    #[cfg(not(target_arch = "wasm32"))]
    applied: bool,
    expression: Option<Expr>,
}

#[derive(Clone)]
enum Target {
    Purged,
    Next,
    Boolean {
        // The wire protocol uses the variable name for parameter metadata.
        #[cfg(not(target_arch = "wasm32"))]
        name: &'static str,
        bindings: Vec<(usize, &'static str, Binding)>,
    },
}

// MySQL retypes a SET parameter when an integer or real value is bound.
// Subsequent executions of this handle retain that coercion.
#[derive(Clone, Copy)]
enum Binding {
    Text,
    Integer,
    Real,
}
impl Binding {
    fn needs_reprepare(self, value: &Value) -> bool {
        match self {
            Self::Text => value.is_number() || value.is_boolean(),
            Self::Integer => {
                value.is_f64()
                    || value.as_str().is_some_and(|raw| {
                        let text = raw.trim();
                        text.parse::<u64>().is_err()
                            && text.parse::<f64>().is_ok_and(f64::is_finite)
                    })
            }
            Self::Real => false,
        }
    }

    fn token(&self, name: &str, value: &Value, warnings: &mut Vec<String>) -> Result<Token> {
        let wrong_type = || format!("1232 42000 Incorrect argument type to variable '{name}'");
        match self {
            Self::Real => Err(wrong_type()),
            Self::Text => Ok(match value {
                Value::Null => Token::make_keyword("NULL"),
                Value::String(s) => Token::SingleQuotedString(s.clone()),
                _ => return Err(wrong_type()),
            }),
            Self::Integer => {
                let number = match value {
                    Value::Null => "0".into(),
                    Value::Bool(b) => u8::from(*b).to_string(),
                    Value::String(raw) => {
                        let text = raw.trim();
                        let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
                        let len = digits.bytes().take_while(u8::is_ascii_digit).count();
                        if len == 0 || len < digits.len() {
                            warnings.push(format!("Truncated incorrect INTEGER value: '{raw}'"));
                        }
                        if len == 0 {
                            "0".into()
                        } else {
                            text[..text.len() - digits.len() + len]
                                .parse::<i128>()
                                .map_err(|_| format!("1231 42000 Invalid {name} value"))?
                                .to_string()
                        }
                    }
                    _ => value.to_string(),
                };
                Ok(Token::Number(number, false))
            }
        }
    }
}

impl Setting {
    pub fn parse(tokens: &[Token]) -> Result<Option<Self>> {
        if tokens.first().map(word).as_deref() != Some("SET") {
            return Ok(None);
        }
        if admin::checks::handles(tokens) {
            let mut bindings = vec![];
            #[cfg(not(target_arch = "wasm32"))]
            let mut first = None;
            let mut start = 1;
            for part in tokens[1..].split(|t| *t == Token::Comma) {
                let eq = part
                    .iter()
                    .position(|t| *t == Token::Eq)
                    .ok_or("1064 42000 Missing assignment")?;
                let key = admin::checks::target(&part[..eq]);
                #[cfg(not(target_arch = "wasm32"))]
                {
                    first = first.or(key);
                }
                if part.iter().any(|t| matches!(t, Token::Placeholder(_))) {
                    require(
                        matches!(&part[eq + 1..], [Token::Placeholder(_)]),
                        "1064 42000 Expected one boolean value",
                    )?;
                    bindings.push((
                        start + eq + 1,
                        key.ok_or("1295 HY000 Unsupported parameter target")?,
                        Binding::Text,
                    ));
                }
                start += part.len() + 1;
            }
            return Ok(Some(Self {
                target: Target::Boolean {
                    #[cfg(not(target_arch = "wasm32"))]
                    name: first.ok_or("1064 42000 Missing setting")?,
                    bindings,
                },
                expression: None,
                #[cfg(not(target_arch = "wasm32"))]
                applied: false,
            }));
        }
        let Some(eq) = tokens.iter().position(|t| *t == Token::Eq) else {
            return Ok(None);
        };
        let (global, name) = match &tokens[1..eq] {
            [name] => (false, word(name)),
            [scope, name] if matches!(word(scope).as_str(), "SESSION" | "LOCAL" | "GLOBAL") => {
                (word(scope) == "GLOBAL", word(name))
            }
            [scope, Token::Period, name]
                if matches!(word(scope).as_str(), "@@SESSION" | "@@LOCAL" | "@@GLOBAL") =>
            {
                (word(scope) == "@@GLOBAL", word(name))
            }
            _ => return Ok(None),
        };
        let target=match name.strip_prefix("@@").unwrap_or(&name) {
            "GTID_PURGED" if !global=>return Err("1229 HY000 Variable 'gtid_purged' is a GLOBAL variable and should be set with SET GLOBAL".into()),
            "GTID_NEXT" if global=>return Err("1228 HY000 Variable 'gtid_next' is a SESSION variable and can't be used with SET GLOBAL".into()),
            "SQL_LOG_BIN" if global=>return Err("1228 HY000 Variable 'sql_log_bin' is a SESSION variable and can't be used with SET GLOBAL".into()),
            key @ ("SQL_LOG_BIN" | "FOREIGN_KEY_CHECKS" | "UNIQUE_CHECKS")=>{
                let [value]=&tokens[eq+1..] else {return Err("1064 42000 Expected one boolean value".into())};
                let name = match key {"SQL_LOG_BIN"=>"sql_log_bin","UNIQUE_CHECKS"=>"unique_checks",_=>"foreign_key_checks"};
                let bindings = if matches!(value,Token::Placeholder(_)) {vec![(eq+1,name,Binding::Text)]} else {vec![]};
                Target::Boolean {
                    #[cfg(not(target_arch = "wasm32"))]
                    name,
                    bindings,
                }
            },
            "GTID_PURGED"=>Target::Purged,
            "GTID_NEXT"=>Target::Next,
            _=>return Ok(None),
        };
        let rhs = &tokens[eq + 1..];
        let expression = match rhs {
            _ if matches!(target, Target::Boolean { .. }) => None,
            [t] if word(t) == "DEFAULT" => None,
            [t] if matches!(target, Target::Next)
                && matches!(word(t).as_str(), "AUTOMATIC" | "ANONYMOUS") =>
            {
                Some(Expr::Value(Literal::SingleQuotedString(word(t))))
            }
            _ => {
                let mut parser = Parser::new(&MySqlDialect {}).with_tokens(rhs.to_vec());
                let expr = parser.parse_expr().map_err(|e| format!("1064 42000 {e}"))?;
                require(
                    parser.peek_token().token == Token::EOF,
                    "1064 42000 Expected one GTID value",
                )?;
                Some(expr)
            }
        };
        Ok(Some(Self {
            target,
            expression,
            #[cfg(not(target_arch = "wasm32"))]
            applied: false,
        }))
    }

    fn value(&self, args: &[Value]) -> Result<String> {
        let Some(expr) = &self.expression else {
            require(
                !matches!(self.target, Target::Purged),
                "1230 42000 Variable 'gtid_purged' doesn't have a default value",
            )?;
            return Ok("AUTOMATIC".into());
        };
        let mut values = args.iter();
        let term = Term::bind(expr, &vec![], &mut values)?;
        require(
            values.next().is_none(),
            "1210 HY000 Incorrect arguments to EXECUTE",
        )?;
        let name = if matches!(self.target, Target::Purged) {
            "gtid_purged"
        } else {
            "gtid_next"
        };
        match term.eval(&[])? {
            Cell::Text(v) => Ok(v),
            Cell::Null => Err(format!(
                "1231 42000 Variable '{name}' can't be set to the value of 'NULL'"
            )),
            _ => Err(format!(
                "1232 42000 Incorrect argument type to variable '{name}'"
            )),
        }
    }

    pub fn session_command(
        &mut self,
        original: &Command,
        args: &[Value],
        warnings: &mut Vec<String>,
    ) -> Result<Command> {
        if let Target::Boolean { bindings, .. } = &mut self.target {
            let Command::Admin(template) = original else {
                return Err(UNKNOWN.into());
            };
            require(
                bindings.len() == args.len(),
                "1210 HY000 Incorrect arguments to EXECUTE",
            )?;
            // Retyping one marker rebuilds the whole statement. For example,
            // (false, "ON") followed by ("ON", false) must read the first
            // marker as text again, without a truncation warning.
            if bindings
                .iter()
                .zip(args)
                .any(|((_, _, b), v)| b.needs_reprepare(v))
            {
                for ((_, _, b), v) in bindings.iter_mut().zip(args) {
                    *b = if v.is_f64() || (v.is_string() && b.needs_reprepare(v)) {
                        Binding::Real
                    } else if v.is_boolean() || v.is_number() {
                        Binding::Integer
                    } else {
                        Binding::Text
                    };
                }
            }
            let mut tokens = template.clone();
            for ((i, name, binding), arg) in bindings.iter_mut().zip(args) {
                tokens[*i] = binding.token(name, arg, warnings)?;
            }
            return Ok(Command::Admin(tokens));
        }
        require(
            !matches!(self.target, Target::Purged),
            "1295 HY000 GTID_PURGED requires the native binary log",
        )?;
        Ok(Command::Admin(vec![
            Token::make_keyword("SET"),
            Token::make_keyword("GTID_NEXT"),
            Token::Eq,
            Token::SingleQuotedString(self.value(args)?),
        ]))
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Database {
    pub fn prepared_log_variable(&self, id: u32) -> Option<&'static str> {
        let setting = self.cache.plans.get(&id)?.setting.as_ref()?;
        Some(match setting.target {
            Target::Purged => "gtid_purged",
            Target::Next => "gtid_next",
            Target::Boolean { name, .. } => name,
        })
    }

    pub fn purge_applied(&self, id: u32) -> bool {
        self.cache
            .plans
            .get(&id)
            .and_then(|p| p.setting.as_ref())
            .is_some_and(|s| s.applied)
    }
    pub fn mark_purge_applied(&mut self, id: u32) {
        if let Some(setting) = self
            .cache
            .plans
            .get_mut(&id)
            .and_then(|p| p.setting.as_mut())
        {
            setting.applied = true;
        }
    }
    pub fn prepared_gtid_purge(&self, id: u32, args: &[Value]) -> Result<String> {
        self.cache
            .plans
            .get(&id)
            .and_then(|p| p.setting.as_ref())
            .filter(|s| matches!(s.target, Target::Purged))
            .ok_or(UNKNOWN)?
            .value(args)
    }
}
