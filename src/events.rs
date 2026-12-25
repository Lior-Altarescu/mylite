// Event definitions are schema objects. The native server runs due events
// in separate sessions using the privileges of the recorded definer.
use super::*;
use Cell::*;
use program::Command;
use sqlparser::tokenizer::Token;
use syntax::{ident, word};
mod catalog;
mod compound;
mod schedule;
#[cfg(not(target_arch = "wasm32"))]
mod snapshot;
use schedule::TimeSpec;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod worker;
pub(crate) use catalog::COLUMNS;

const INVALID_PERIOD: &str = "1542 HY000 INTERVAL is either not positive or too big";
const BAD: &str = "1064 42000 Invalid event definition";
#[derive(Clone)]
enum Schedule<T = String> {
    Once(T),
    Every {
        amount: u32,
        unit: String,
        start: Option<T>,
        end: Option<T>,
    },
}
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
enum Executable {
    Sql(Statement),
    Block(program::Program),
}
impl Executable {
    fn parse(tokens: &[Token]) -> Result<Self> {
        if tokens.first().is_some_and(|t| word(t) == "BEGIN") {
            return program::Program::event_block(tokens).map(Self::Block);
        }
        let mut parser = Parser::new(&MySqlDialect {}).with_tokens(tokens.to_vec());
        let stmt = parser.parse_statement().map_err(|_| BAD)?;
        require(
            parser.peek_token().token == Token::EOF
                && matches!(
                    stmt,
                    Statement::Insert(_)
                        | Statement::Delete(_)
                        | Statement::Update { .. }
                        | Statement::Call(_)
                        | Statement::Query(_)
                )
                && !tokens.iter().any(|t| matches!(t, Token::Placeholder(_))),
            BAD,
        )?;
        Ok(Self::Sql(stmt))
    }
}
#[derive(Clone)]
struct Body {
    #[cfg(not(target_arch = "wasm32"))]
    executable: std::rc::Rc<Executable>,
    sql: String,
    definition: String,
}
#[derive(Clone)]
pub(crate) struct Event {
    schedule: Schedule,
    enabled: bool,
    preserve: bool,
    comment: String,
    body: Body,
    pub(crate) owner: admin::Account,
    created: String,
    altered: String,
    zone: String,
    mode: String,
    originator: i64,
    collation: &'static str,
    last: Option<String>,
}
#[derive(Clone, Default)]
pub(crate) struct Change {
    pub schema: Option<String>,
    pub definer: Option<admin::Account>,
    name: String,
    action: String,
    optional: bool,
    rename: Option<String>,
    schedule: Option<Schedule<TimeSpec>>,
    warnings: Vec<(u16, String)>,
    enabled: Option<bool>,
    preserve: Option<bool>,
    comment: Option<String>,
    body: Option<Body>,
}

fn take<'a>(tokens: &mut &'a [Token]) -> Result<&'a Token> {
    let (first, rest) = tokens.split_first().ok_or(BAD)?;
    *tokens = rest;
    Ok(first)
}
fn consume(tokens: &mut &[Token], key: &str) -> bool {
    if tokens.first().is_some_and(|t| word(t) == key) {
        *tokens = &tokens[1..];
        true
    } else {
        false
    }
}
fn name(tokens: &mut &[Token]) -> Result<(Option<String>, String)> {
    let first = ident(take(tokens)?)?;
    if let [Token::Period, n, tail @ ..] = *tokens {
        *tokens = tail;
        Ok((Some(first), ident(n)?))
    } else {
        Ok((None, first))
    }
}
fn literal(tokens: &mut &[Token]) -> Result<String> {
    match take(tokens)? {
        Token::SingleQuotedString(s) | Token::DoubleQuotedString(s) => Ok(s.clone()),
        _ => Err(BAD.into()),
    }
}
fn schedule(
    tokens: &mut &[Token],
    warnings: &mut Vec<(u16, String)>,
) -> Result<Schedule<TimeSpec>> {
    if consume(tokens, "AT") {
        return Ok(Schedule::Once(TimeSpec::parse(tokens, warnings)?));
    }
    require(consume(tokens, "EVERY"), BAD)?;
    let (amount, unit) = schedule::quantity(tokens, true, warnings)?;
    // MySQL validates weeks as days and quarters as months, but keeps
    // the declared units for the catalog and for scheduling.
    let multiplier = match unit.as_str() {
        "WEEK" => 7,
        "QUARTER" => 3,
        _ => 1,
    };
    if multiplier > 1 && amount >= i64::from(u32::MAX) / multiplier {
        return Err(format!("1525 HY000 Incorrect INTERVAL value: '{amount}'"));
    }
    require(
        (1..=1_000_000_000 / multiplier).contains(&amount),
        INVALID_PERIOD,
    )?;
    let amount = amount as u32;
    let start = consume(tokens, "STARTS")
        .then(|| TimeSpec::parse(tokens, warnings))
        .transpose()?;
    let end = consume(tokens, "ENDS")
        .then(|| TimeSpec::parse(tokens, warnings))
        .transpose()?;
    Ok(Schedule::Every {
        amount,
        unit,
        start,
        end,
    })
}
pub(crate) fn parse(t: &[Token], sql: &str, offset: usize) -> Result<Option<Command>> {
    let [verb, mut_tail @ ..] = t else {
        return Ok(None);
    };
    let mut tail = mut_tail;
    let action = word(verb);
    if action == "SHOW" {
        if matches!(tail,[a,..] if word(a)=="EVENTS")
            || matches!(tail,[a,b,..] if word(a)=="CREATE" && word(b)=="EVENT")
        {
            return Ok(Some(Command::ShowEvents(tail.to_vec())));
        }
        return Ok(None);
    }
    if !matches!(action.as_str(), "CREATE" | "ALTER" | "DROP") {
        return Ok(None);
    }
    let mut definer = None;
    if matches!(tail,[d,Token::Eq,..] if word(d)=="DEFINER") && action != "DROP" {
        let (account, rest) = admin::account(&tail[2..])?;
        definer = Some(account);
        tail = rest;
    }
    if !consume(&mut tail, "EVENT") {
        return Ok(None);
    }
    let optional = action != "ALTER" && consume(&mut tail, "IF");
    if optional {
        if action == "CREATE" {
            require(consume(&mut tail, "NOT"), BAD)?
        }
        require(consume(&mut tail, "EXISTS"), BAD)?;
    }
    let (schema, name) = name(&mut tail)?;
    let mut change = Change {
        schema,
        name,
        action,
        optional,
        definer,
        ..Default::default()
    };
    if change.action == "DROP" {
        require(tail.is_empty(), BAD)?
    } else {
        require(!tail.is_empty(), BAD)?;
        if matches!(tail,[a,b,..] if word(a)=="ON" && word(b)=="SCHEDULE") {
            tail = &tail[2..];
            change.schedule = Some(schedule(&mut tail, &mut change.warnings)?);
        }
        if consume(&mut tail, "ON") {
            require(consume(&mut tail, "COMPLETION"), BAD)?;
            change.preserve = Some(!consume(&mut tail, "NOT"));
            require(consume(&mut tail, "PRESERVE"), BAD)?;
        }
        if change.action == "ALTER" && consume(&mut tail, "RENAME") {
            require(consume(&mut tail, "TO"), BAD)?;
            change.rename = Some(ident(take(&mut tail)?)?);
        }
        if consume(&mut tail, "ENABLE") {
            change.enabled = Some(true)
        } else if consume(&mut tail, "DISABLE") {
            change.enabled = Some(false)
        }
        if consume(&mut tail, "COMMENT") {
            change.comment = Some(literal(&mut tail)?)
        }
        if consume(&mut tail, "DO") {
            let executable = Executable::parse(tail)?;
            #[cfg(target_arch = "wasm32")]
            drop(executable);
            // Preserve whitespace and escaped literals, including when the
            // definition appears in a script containing other statements.
            let tokens = sqlparser::tokenizer::Tokenizer::new(&MySqlDialect {}, sql)
                .tokenize_with_location()
                .map_err(|_| BAD)?;
            let mut spans = tokens
                .iter()
                .filter(|t| !matches!(t.token, Token::Whitespace(_)))
                .skip(offset + t.len() - tail.len())
                .take(tail.len())
                .map(|t| t.span)
                .peekable();
            let start = spans.peek().ok_or(BAD)?.start;
            let end = spans.last().ok_or(BAD)?.end;
            let mut pos = (1, 1);
            let mut text = String::new();
            for ch in sql.chars() {
                if pos >= (end.line, end.column) {
                    break;
                }
                if pos >= (start.line, start.column) {
                    text.push(ch)
                }
                if ch == '\n' {
                    pos = (pos.0 + 1, 1)
                } else {
                    pos.1 += 1
                }
            }
            // Unlike SHOW CREATE, the UTF-8 catalog definition displays
            // decoded literal values. It must never be used for execution.
            let definition = sqlparser::tokenizer::Tokenizer::new(&MySqlDialect {}, &text)
                .tokenize()
                .map_err(|_| BAD)?
                .iter()
                .map(ToString::to_string)
                .collect();
            change.body = Some(Body {
                #[cfg(not(target_arch = "wasm32"))]
                executable: std::rc::Rc::new(executable),
                sql: text,
                definition,
            });
        } else {
            require(tail.is_empty(), BAD)?
        }
        require(
            change.action != "CREATE" || change.schedule.is_some() && change.body.is_some(),
            BAD,
        )?;
    }
    Ok(Some(Command::Program(
        program::Definition::Event(Box::new(change)),
        #[cfg(not(target_arch = "wasm32"))]
        None,
    )))
}

fn unknown(name: &str) -> String {
    format!("1539 HY000 Unknown event '{name}'")
}
impl Database {
    pub(crate) fn change_event(&mut self, c: Change) -> Result<Value> {
        let db = c.schema.as_deref().unwrap_or(self.schema()).to_owned();
        require(!db.is_empty(), "1046 3D000 No database selected")?;
        require(
            db == schema::DEFAULT || self.schemas.contains(&db),
            "1049 42000 Unknown database",
        )?;
        let key = schema::key(&db, &c.name);
        let old = self.events.get(&key);
        let ok = json!({"affectedRows":0});
        if let Some(e) = old {
            self.server.check_protected_definer(Some(&e.owner))?;
            if c.action == "CREATE" {
                let msg = format!("Event '{}' already exists", c.name);
                if !c.optional {
                    return Err(format!("1537 HY000 {msg}"));
                }
                self.warnings.push((1537, msg));
                return Ok(ok);
            }
        } else if c.action != "CREATE" {
            if !c.optional {
                return Err(unknown(&c.name));
            }
            self.warnings
                .push((1305, format!("Event {} does not exist", c.name)));
            return Ok(ok);
        }
        if c.action == "DROP" {
            self.events.remove_mut(&key);
            return Ok(ok);
        }
        let dest = schema::key(&db, c.rename.as_ref().unwrap_or(&c.name));
        if dest != key && self.events.contains_key(&dest) {
            return Err(format!(
                "1537 HY000 Event '{}' already exists",
                schema::parts(&dest).1
            ));
        }
        let Text(now) = temporal::current_value("NOW", 0) else {
            unreachable!()
        };
        self.warnings.extend(c.warnings);
        let rescheduled = c.schedule.is_some();
        let mut schedule = c
            .schedule
            .map(|s| s.resolve(&now))
            .transpose()?
            .or_else(|| old.map(|e| e.schedule.clone()))
            .ok_or(BAD)?;
        let preserve = c
            .preserve
            .unwrap_or_else(|| old.is_some_and(|e| e.preserve));
        let mut enabled = c.enabled.unwrap_or_else(|| old.is_none_or(|e| e.enabled));
        let expired = match &mut schedule {
            Schedule::Every { start, end, .. } => {
                let first = start.get_or_insert_with(|| now.clone());
                require(
                    end.as_ref()
                        .is_none_or(|last| last.as_str() > first.as_str()),
                    "1543 HY000 ENDS is either invalid or before STARTS",
                )?;
                end.as_ref().is_some_and(|last| last < &now)
            }
            Schedule::Once(at) => *at < now,
        };
        // ALTER without ON SCHEDULE leaves an existing past schedule alone.
        if rescheduled && expired {
            if !preserve {
                require(
                    c.action == "CREATE",
                    "1589 HY000 Event execution time is in the past and ON COMPLETION NOT PRESERVE is set. The event was not changed. Specify a time in the future.",
                )?;
                self.warnings.push((1588,"Event execution time is in the past and ON COMPLETION NOT PRESERVE is set. The event was dropped immediately after creation.".into()));
                return Ok(ok);
            }
            enabled = false;
            if c.enabled != Some(false) {
                self.warnings.push((
                    1544,
                    "Event execution time is in the past. Event has been disabled".into(),
                ));
            }
        }
        let event = Event {
            schedule,
            preserve,
            enabled,
            owner: c.definer.unwrap_or_else(|| self.server.principal()),
            body: c.body.or_else(|| old.map(|e| e.body.clone())).ok_or(BAD)?,
            comment: c
                .comment
                .or_else(|| old.map(|e| e.comment.clone()))
                .unwrap_or_default(),
            created: old.map_or_else(|| now.clone(), |e| e.created.clone()),
            altered: now,
            mode: self
                .mode
                .as_deref()
                .unwrap_or(diagnostics::DEFAULT_MODE)
                .into(),
            zone: self.zone.as_deref().unwrap_or("SYSTEM").into(),
            originator: match self.server.variable("server_id") {
                Some(Num(id)) => id,
                _ => 1,
            },
            collation: self.connection_collation.unwrap_or(collation::DEFAULT),
            last: old.and_then(|e| e.last.clone()),
        };
        if key != dest {
            self.events.remove_mut(&key);
        }
        self.events.insert_mut(dest, event);
        Ok(ok)
    }
}
