use super::*;

#[derive(Clone)]
pub(in crate::program) struct Read {
    stacked: bool,
    index: Option<Index>,
    targets: Vec<(Target, String)>,
}

#[derive(Clone)]
enum Index {
    Literal(usize),
    Variable(Target),
}

#[derive(Clone)]
pub(super) enum Target {
    Local(usize),
    User(String),
}

impl Target {
    fn parse(names: &[String], token: &Token) -> Result<Self> {
        let name = ident(token)?;
        if name.starts_with('@')
            && !name.starts_with("@@")
            && name.len() > 1
            && !word(token).is_empty()
        {
            Ok(Self::User(name))
        } else {
            slot(names, token).map(Self::Local)
        }
    }
}

#[derive(Clone)]
pub(crate) struct Record {
    // None denotes a server-generated condition. SIGNAL defaults all ten
    // optional fields to empty strings, including the two origins.
    pub(super) fields: Option<std::collections::BTreeMap<String, String>>,
    pub errno: u16,
    pub state: String,
    pub message: String,
}

pub(super) fn metadata(key: &str) -> bool {
    matches!(
        key,
        "CLASS_ORIGIN"
            | "SUBCLASS_ORIGIN"
            | "CONSTRAINT_CATALOG"
            | "CONSTRAINT_SCHEMA"
            | "CONSTRAINT_NAME"
            | "CATALOG_NAME"
            | "SCHEMA_NAME"
            | "TABLE_NAME"
            | "COLUMN_NAME"
            | "CURSOR_NAME"
    )
}

impl Record {
    pub(crate) fn generated(errno: u16, state: &str, message: &str) -> Self {
        Self {
            errno,
            state: state.into(),
            message: message.into(),
            fields: None,
        }
    }
    fn field(&self, key: &str) -> String {
        match &self.fields {
            Some(fields) => fields.get(key).cloned().unwrap_or_default(),
            None if key == "CLASS_ORIGIN" || key == "SUBCLASS_ORIGIN" => "ISO 9075".into(),
            None => String::new(),
        }
    }
    pub(super) fn error(&self) -> String {
        format!("{} {} {}", self.errno, self.state, self.message)
    }
}

pub(super) fn warning_state(errno: u16) -> &'static str {
    match errno {
        1062 | 1048 => "23000",
        1264 => "22003",
        1265 => "01000",
        1292 => "22007",
        1329 => "02000",
        1758 => "35000",
        _ => "HY000",
    }
}

impl Read {
    pub(super) fn parse(tokens: &[Token], names: &[String]) -> Result<Self> {
        let (stacked, tokens) = match tokens {
            [area, rest @ ..] if word(area) == "STACKED" => (true, rest),
            [area, rest @ ..] if word(area) == "CURRENT" => (false, rest),
            _ => (false, tokens),
        };
        let [diag, rest @ ..] = tokens else {
            return Err(UNBALANCED.into());
        };
        require(word(diag) == "DIAGNOSTICS", UNBALANCED)?;
        let (index, targets) = match rest {
            [cond, n, targets @ ..] if word(cond) == "CONDITION" => {
                let index = match n {
                    Token::Number(value, _) => {
                        Index::Literal(value.parse().map_err(|_| UNBALANCED)?)
                    }
                    _ => Index::Variable(Target::parse(names, n)?),
                };
                (Some(index), targets)
            }
            _ => (None, rest),
        };
        let targets = targets
            .split(|t| *t == Token::Comma)
            .map(|item| {
                let [dest, Token::Eq, key] = item else {
                    return Err(UNBALANCED.into());
                };
                let key = word(key);
                require(
                    if index.is_some() {
                        metadata(&key)
                            || matches!(
                                key.as_str(),
                                "MYSQL_ERRNO" | "RETURNED_SQLSTATE" | "MESSAGE_TEXT"
                            )
                    } else {
                        matches!(key.as_str(), "NUMBER" | "ROW_COUNT")
                    },
                    UNBALANCED,
                )?;
                Ok((Target::parse(names, dest)?, key))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            stacked,
            index,
            targets,
        })
    }

    pub(super) fn trigger(tokens: &[Token], names: &[String]) -> Result<Self> {
        let read = Self::parse(tokens, names)?;
        require(
            !matches!(read.index, Some(Index::Variable(Target::User(_))))
                && !read
                    .targets
                    .iter()
                    .any(|(t, _)| matches!(t, Target::User(_))),
            "1235 42000 Trigger diagnostics require local variables",
        )?;
        Ok(read)
    }

    pub(super) fn values(
        &self,
        active: &[HandlerFrame],
        current: &[Record],
        rows: i64,
        frame: &[Cell],
        db: Option<&Database>,
    ) -> Result<Option<Vec<(Target, Cell)>>> {
        let records = if self.stacked {
            &active
                .last()
                .ok_or("3004 0Z002 GET STACKED DIAGNOSTICS when handler not active")?
                .records[..]
        } else {
            current
        };
        let record = if let Some(index) = &self.index {
            let n = match index {
                Index::Literal(n) => *n,
                Index::Variable(Target::User(name)) => {
                    functions::string(&db.ok_or(UNBALANCED)?.cache.user_value(name)?)
                        .parse::<usize>()
                        .unwrap_or(0)
                }
                Index::Variable(Target::Local(i)) => {
                    functions::string(&frame[*i]).parse::<usize>().unwrap_or(0)
                }
            };
            let Some(record) = n.checked_sub(1).and_then(|i| records.get(i)) else {
                return Ok(None);
            };
            Some(record)
        } else {
            None
        };
        Ok(Some(
            self.targets
                .iter()
                .map(|(dest, key)| {
                    let value = match key.as_str() {
                        "NUMBER" => Cell::Num(records.len() as i64),
                        "ROW_COUNT" => Cell::Num(rows),
                        "MYSQL_ERRNO" => Cell::Num(record.unwrap().errno.into()),
                        "RETURNED_SQLSTATE" => Cell::Text(record.unwrap().state.clone()),
                        "MESSAGE_TEXT" => Cell::Text(record.unwrap().message.clone()),
                        _ => Cell::Text(record.unwrap().field(key)),
                    };
                    (dest.clone(), value)
                })
                .collect(),
        ))
    }
}

impl Database {
    pub(crate) fn session_signal(&mut self, tokens: &[Token]) -> Result<Value> {
        self.warnings.clear();
        self.has_error = false;
        if word(&tokens[0]) == "RESIGNAL" {
            return Err("1645 0K000 RESIGNAL when handler not active".into());
        }
        match Conditions::default().signal(&tokens[1..])? {
            Step::Signal(r) => {
                let result = if r.state.starts_with("01") {
                    self.warnings.push((r.errno, r.message.clone()));
                    Ok(json!({"affectedRows":0}))
                } else {
                    Err(r.error())
                };
                self.diag_record = Some(*r);
                result
            }
            Step::InvalidSignal(msg) => Err(msg),
            _ => unreachable!(),
        }
    }

    pub(crate) fn get_diagnostics(&mut self, tokens: &[Token]) -> Result<Value> {
        let read = Read::parse(tokens, &[])?;
        let records: Vec<_> = self
            .warnings
            .iter()
            .map(|(code, msg)| {
                self.diag_record
                    .as_ref()
                    .filter(|r| r.errno == *code && r.message == *msg)
                    .cloned()
                    .unwrap_or_else(|| Record::generated(*code, warning_state(*code), msg))
            })
            .collect();
        let values = read.values(&[], &records, self.diag_row_count, &[], Some(self))?;
        let invalid = values.is_none();
        if let Some(values) = values {
            for (target, value) in values {
                let Target::User(name) = target else {
                    unreachable!()
                };
                self.cache.set_user_value(name, internal_value(&value));
            }
        } else {
            self.warnings
                .push((1758, "Invalid condition number".into()));
            self.diag_row_count = -1;
        }
        let mut result = json!({"affectedRows":0});
        if self.wire_columns {
            result["diagnostic_warnings"] = json!(u16::from(invalid));
        }
        Ok(result)
    }
}
