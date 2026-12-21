use super::*;

// Compile local references once. Every invocation gets a fresh frame of cells.
#[derive(Clone)]
pub(super) enum Step {
    Assign(usize, Term),
    Handler(String, bool, Action),
    Signal(String),
    Open(String, Box<Query>, Vec<usize>),
    Fetch(String, Vec<usize>),
    Close(String),
    Unless(Term, usize),
    Jump(usize),
    Sql(Box<Statement>, Vec<usize>, Vec<usize>),
}

// Branch destinations are resolved when the matching block closes.
enum Block {
    If {
        test: Option<usize>,
        exits: Vec<usize>,
    },
    While(usize),
}
fn target(steps: &mut [Step], i: usize, to: usize) {
    match &mut steps[i] {
        Step::Jump(dest) | Step::Unless(_, dest) => *dest = to,
        _ => unreachable!("branch patch must refer to a jump"),
    }
}
const UNBALANCED: &str = "1064 42000 Unbalanced procedure block";
fn slot(names: &[String], token: &Token) -> Result<usize> {
    let name = ident(token)?;
    names
        .iter()
        .position(|n| *n == name)
        .ok_or_else(|| format!("1327 42000 Undeclared variable: {name}"))
}
fn expression(tokens: &[Token], names: &[String]) -> Result<Term> {
    let mut parser = Parser::new(&MySqlDialect {}).with_tokens(tokens.to_vec());
    let expr = parser.parse_expr().map_err(|e| e.to_string())?;
    require(
        parser.peek_token().token == Token::EOF,
        "1064 42000 Invalid procedure expression",
    )?;
    let scope = names
        .iter()
        .map(|name| (String::new(), name.clone()))
        .collect();
    Term::bind(&expr, &scope, &mut [].iter())
}
fn bind_locals(tokens: &mut [Token], names: &[String]) -> Vec<usize> {
    let mut bindings = vec![];
    for i in 0..tokens.len() {
        if i > 0 && tokens[i - 1] == Token::Period {
            continue;
        }
        if let Some(j) = names
            .iter()
            .position(|n| word(&tokens[i]).eq_ignore_ascii_case(n))
        {
            bindings.push(j);
            tokens[i] = Token::Placeholder("?".into());
        }
    }
    bindings
}
#[derive(Clone)]
pub(super) enum Action {
    Set(usize, Term),
    Errno(usize),
    Resignal,
}
pub(super) fn compile(body: &[Token], mut names: Vec<String>, modes: Vec<Mode>) -> Result<Program> {
    let mut steps = vec![];
    let mut declaring = true;
    let mut cursors = std::collections::BTreeMap::new();
    let mut blocks = Vec::new();
    let mut body = body;
    if let [start, inner @ .., end] = body {
        if word(start) == "BEGIN" && word(end) == "END" {
            body = inner;
        }
    }
    require(
        !body.iter().any(|t| matches!(t, Token::Placeholder(_))),
        "routine placeholders unsupported",
    )?;
    for part in body
        .split(|t| *t == Token::SemiColon)
        .filter(|p| !p.is_empty())
    {
        let mut part = part;
        // THEN, ELSE and DO introduce a statement without a semicolon.
        while let Some(first) = part.first() {
            let keyword = word(first);
            match keyword.as_str() {
                "ELSE" | "ELSEIF" => {
                    let Some(Block::If { test, exits }) = blocks.last_mut() else {
                        return Err(UNBALANCED.into());
                    };
                    let previous = test.take().ok_or(UNBALANCED)?;
                    exits.push(steps.len());
                    steps.push(Step::Jump(0));
                    let next = steps.len();
                    target(&mut steps, previous, next);
                    if keyword == "ELSE" {
                        part = &part[1..];
                        continue;
                    }
                    let end = part
                        .iter()
                        .position(|t| word(t) == "THEN")
                        .ok_or(UNBALANCED)?;
                    *test = Some(next);
                    steps.push(Step::Unless(expression(&part[1..end], &names)?, 0));
                    part = &part[end + 1..];
                }
                "IF" | "WHILE" => {
                    declaring = false;
                    let delimiter = if keyword == "IF" { "THEN" } else { "DO" };
                    let end = part
                        .iter()
                        .position(|t| word(t) == delimiter)
                        .ok_or(UNBALANCED)?;
                    let index = steps.len();
                    steps.push(Step::Unless(expression(&part[1..end], &names)?, 0));
                    blocks.push(if keyword == "IF" {
                        Block::If {
                            test: Some(index),
                            exits: vec![],
                        }
                    } else {
                        Block::While(index)
                    });
                    part = &part[end + 1..];
                }
                "END" => {
                    require(part.len() == 2, UNBALANCED)?;
                    match (blocks.pop(), word(&part[1]).as_str()) {
                        (Some(Block::If { test, exits }), "IF") => {
                            let dest = steps.len();
                            for i in exits.into_iter().chain(test) {
                                target(&mut steps, i, dest);
                            }
                        }
                        (Some(Block::While(i)), "WHILE") => {
                            steps.push(Step::Jump(i));
                            let dest = steps.len();
                            target(&mut steps, i, dest);
                        }
                        _ => return Err(UNBALANCED.into()),
                    }
                    part = &[];
                }
                _ => break,
            }
        }
        if part.is_empty() {
            continue;
        }
        if let [cmd, name, ty, rest @ ..] = part {
            if word(cmd) == "DECLARE" {
                if declaring && word(ty) == "CURSOR" {
                    let [f, query @ ..] = rest else {
                        return Err(UNBALANCED.into());
                    };
                    require(word(f) == "FOR", UNBALANCED)?;
                    let mut tokens = query.to_vec();
                    let bindings = bind_locals(&mut tokens, &names);
                    let mut parser = Parser::new(&MySqlDialect {}).with_tokens(tokens);
                    let q = parser.parse_query().map_err(|e| e.to_string())?;
                    require(parser.peek_token().token == Token::EOF, UNBALANCED)?;
                    require(
                        cursors.insert(ident(name)?, (q, bindings)).is_none(),
                        "1333 42000 Duplicate cursor",
                    )?;
                    continue;
                }
                if declaring && word(ty) == "HANDLER" {
                    let [f, c, action @ ..] = rest else {
                        return Err(UNBALANCED.into());
                    };
                    require(
                        word(f) == "FOR" && matches!(word(name).as_str(), "EXIT" | "CONTINUE"),
                        UNBALANCED,
                    )?;
                    let (cond, action) = match (word(c).as_str(), action) {
                        ("NOT", [found, a @ ..]) if word(found) == "FOUND" => ("02".into(), a),
                        ("SQLEXCEPTION", a) => ("exception".into(), a),
                        ("SQLSTATE", [Token::SingleQuotedString(state), a @ ..]) => {
                            (state.clone(), a)
                        }
                        _ if matches!(c, Token::Number(..)) => (c.to_string(), action),
                        _ => return Err(UNBALANCED.into()),
                    };
                    let assign = match action {
                        [set, t, Token::Eq, e @ ..] if word(set) == "SET" => {
                            Action::Set(slot(&names, t)?, expression(e, &names)?)
                        }
                        [get, diag, cond, num, t, Token::Eq, item]
                            if word(get) == "GET"
                                && word(diag) == "DIAGNOSTICS"
                                && word(cond) == "CONDITION"
                                && num.to_string() == "1"
                                && word(item) == "MYSQL_ERRNO" =>
                        {
                            Action::Errno(slot(&names, t)?)
                        }
                        [r] if word(r) == "RESIGNAL" => Action::Resignal,
                        _ => return Err(UNBALANCED.into()),
                    };
                    steps.push(Step::Handler(cond, word(name) == "EXIT", assign));
                    continue;
                }
                require(
                    declaring && matches!(word(ty).as_str(), "INT" | "INTEGER" | "BIGINT"),
                    "1064 42000 Expected integer declaration",
                )?;
                let name = ident(name)?;
                require(!names.contains(&name), "1331 42000 Duplicate variable")?;
                let value = match rest {
                    [] => Term::Const(Cell::Null),
                    [d, e @ ..] if word(d) == "DEFAULT" => expression(e, &names)?,
                    _ => return Err("1064 42000 Expected DEFAULT".into()),
                };
                steps.push(Step::Assign(names.len(), value));
                names.push(name);
                continue;
            }
        }
        declaring = false;
        match part {
            [cmd, state, Token::SingleQuotedString(code), rest @ ..]
                if word(cmd) == "SIGNAL" && word(state) == "SQLSTATE" =>
            {
                require(
                    code.len() == 5
                        && code.bytes().all(|c| c.is_ascii_alphanumeric())
                        && !code.starts_with("00"),
                    "1407 42000 Bad SQLSTATE",
                )?;
                let msg = match rest {
                    [] => "Unhandled user-defined exception",
                    [set, m, Token::Eq, Token::SingleQuotedString(text)]
                        if word(set) == "SET" && word(m) == "MESSAGE_TEXT" =>
                    {
                        text
                    }
                    _ => return Err(UNBALANCED.into()),
                };
                require(!code.starts_with("01"), "unsupported warning signal")?;
                let errno = if code.starts_with("02") { 1643 } else { 1644 };
                steps.push(Step::Signal(format!("{errno} {code} {msg}")));
                continue;
            }
            [cmd, n, rest @ ..] if matches!(word(cmd).as_str(), "OPEN" | "FETCH" | "CLOSE") => {
                let name = ident(n)?;
                let (q, bindings) = cursors.get(&name).ok_or("1324 42000 Undefined cursor")?;
                steps.push(match (word(cmd).as_str(), rest) {
                    ("OPEN", []) => Step::Open(name, q.clone(), bindings.clone()),
                    ("CLOSE", []) => Step::Close(name),
                    ("FETCH", [into, list @ ..]) if word(into) == "INTO" => Step::Fetch(
                        name,
                        list.split(|t| *t == Token::Comma)
                            .map(|part| {
                                require(part.len() == 1, UNBALANCED)?;
                                slot(&names, &part[0])
                            })
                            .collect::<Result<_>>()?,
                    ),
                    _ => return Err(UNBALANCED.into()),
                });
                continue;
            }
            _ => {}
        }
        if let [cmd, name, Token::Eq, expr @ ..] = part {
            if word(cmd) == "SET" {
                steps.push(Step::Assign(slot(&names, name)?, expression(expr, &names)?));
                continue;
            }
        }
        let mut tokens = part.to_vec();
        let mut targets = vec![];
        if word(&tokens[0]) == "SELECT" {
            if let Some(i) = tokens.iter().position(|t| word(t) == "INTO") {
                let end = tokens
                    .iter()
                    .enumerate()
                    .skip(i + 1)
                    .find(|(_, t)| word(t) == "FROM")
                    .map_or(tokens.len(), |(k, _)| k);
                for name in tokens[i + 1..end].split(|t| *t == Token::Comma) {
                    require(name.len() == 1, "1064 42000 Expected variable")?;
                    targets.push(slot(&names, &name[0])?);
                }
                tokens.drain(i..end);
            }
        }
        let bindings = bind_locals(&mut tokens, &names);
        let mut parsed = Parser::new(&MySqlDialect {})
            .with_tokens(tokens)
            .parse_statements()
            .map_err(|e| e.to_string())?;
        require(
            parsed.len() == 1
                && matches!(
                    parsed[0],
                    Statement::Update { .. }
                        | Statement::Insert(_)
                        | Statement::Delete(_)
                        | Statement::Query(_)
                ),
            "expected routine statement",
        )?;
        steps.push(Step::Sql(
            Box::new(parsed.pop().unwrap()),
            bindings,
            targets,
        ));
    }
    require(blocks.is_empty(), UNBALANCED)?;
    require(!steps.is_empty(), "empty routine")?;
    Ok(Program {
        steps,
        modes,
        slots: names.len(),
    })
}

impl Program {
    pub(super) fn run(
        &self,
        db: &mut Database,
        frame: &mut Vec<Cell>,
        arrays: bool,
    ) -> Result<Value> {
        frame.resize(self.slots, Cell::Null);
        let mut result = json!({"affectedRows":0});
        let mut pc = 0;
        let mut remaining = 100_000;
        let mut cursors = std::collections::BTreeMap::new();
        let mut handlers = vec![];
        while let Some(step) = self.steps.get(pc) {
            require(remaining > 0, "1317 70100 Procedure step limit exceeded")?;
            remaining -= 1;
            pc += 1;
            let outcome = (|| -> Result<()> {
                match step {
                    Step::Handler(cond, exit, action) => handlers.push((cond, *exit, action)),
                    Step::Signal(e) => return Err(e.clone()),
                    Step::Open(name, q, bindings) => {
                        require(
                            !cursors.contains_key(name),
                            "1325 24000 Cursor is already open",
                        )?;
                        let params: Vec<_> = bindings
                            .iter()
                            .map(|&i| internal_value(&frame[i]))
                            .collect();
                        let (_, rows) = db.select_rows(q, &mut params.iter(), true)?;
                        cursors.insert(name.clone(), rows.into_iter());
                    }
                    Step::Fetch(name, targets) => {
                        let rows = cursors
                            .get_mut(name)
                            .ok_or("1326 24000 Cursor is not open")?;
                        let row = rows.next().ok_or("1329 02000 No data")?;
                        require(
                            row.len() == targets.len(),
                            "1328 HY000 Incorrect number of FETCH variables",
                        )?;
                        for (&i, v) in targets.iter().zip(row) {
                            frame[i] = integer(v)?;
                        }
                    }
                    Step::Close(name) => require(
                        cursors.remove(name).is_some(),
                        "1326 24000 Cursor is not open",
                    )?,
                    Step::Jump(to) => pc = *to,
                    Step::Unless(condition, to) => {
                        if !condition.matches(frame)? {
                            pc = *to
                        }
                    }
                    Step::Assign(i, e) => {
                        frame[*i] = integer(e.eval(frame)?)?;
                    }
                    Step::Sql(stmt, bindings, targets) => {
                        let params: Vec<_> = bindings
                            .iter()
                            .map(|&i| internal_value(&frame[i]))
                            .collect();
                        if targets.is_empty() {
                            result =
                                db.statement((*stmt.clone(), Default::default()), &params, arrays)?;
                        } else {
                            let Statement::Query(q) = stmt.as_ref() else {
                                return Err("expected SELECT".into());
                            };
                            let (fields, mut rows) = db.select_rows(q, &mut params.iter(), true)?;
                            require(
                                fields.len() == targets.len(),
                                "1222 21000 Different number of columns",
                            )?;
                            require(
                                rows.len() <= 1,
                                "1172 42000 Result consisted of more than one row",
                            )?;
                            if let Some(row) = rows.pop() {
                                for (&i, v) in targets.iter().zip(row) {
                                    frame[i] = integer(v)?;
                                }
                                result = json!({"affectedRows":1});
                            } else {
                                return Err("1329 02000 No data".into());
                            }
                        }
                    }
                }
                Ok(())
            })();
            if let Err(e) = outcome {
                let mut parts = e.split_whitespace();
                let errno = parts.next().unwrap_or("");
                let state = parts.next().unwrap_or("");
                let handler = handlers
                    .iter()
                    .find(|(c, _, _)| *c == errno)
                    .or_else(|| handlers.iter().find(|(c, _, _)| *c == state))
                    .or_else(|| {
                        handlers.iter().find(|(c, _, _)| {
                            state.len() == 5
                                && if state.starts_with("02") {
                                    *c == "02"
                                } else {
                                    *c == "exception"
                                }
                        })
                    });
                result = json!({"affectedRows":0});
                match handler {
                    Some((_, exit, action)) => {
                        match action {
                            Action::Set(i, expr) => frame[*i] = integer(expr.eval(frame)?)?,
                            Action::Errno(i) => {
                                frame[*i] = Cell::Num(errno.parse().map_err(|_| e.clone())?)
                            }
                            Action::Resignal => return Err(e),
                        }
                        if *exit {
                            break;
                        }
                    }
                    None if errno == "1329" => db.warnings.push((
                        1329,
                        "No data - zero rows fetched, selected, or processed".into(),
                    )),
                    _ => return Err(e),
                }
            }
        }
        Ok(result)
    }
}
fn integer(v: Cell) -> Result<Cell> {
    if v == Cell::Null {
        Ok(v)
    } else {
        v.integer(i64::MIN as i128, i64::MAX as i128)
    }
}
