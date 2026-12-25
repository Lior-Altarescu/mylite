use super::*;

// Compile local references once. Every invocation gets a fresh frame of cells.
#[derive(Clone)]
pub(super) enum Step {
    Assign(usize, Term),
    Handler {
        conditions: Vec<Condition>,
        exit: bool,
        after: usize,
        scope: std::ops::Range<usize>,
    },
    Cursor {
        name: String,
        query: Box<Query>,
        bindings: Vec<usize>,
        end: usize,
    },
    HandlerReturn,
    Resignal,
    Diagnostics(area::Read),
    Signal(Box<Record>),
    InvalidSignal(String),
    Open(usize),
    Fetch(usize, Vec<usize>),
    Close(usize),
    Unless(Term, usize),
    Jump(usize),
    Sql(Box<Statement>, Vec<usize>, Vec<usize>),
}

#[derive(Clone, PartialEq)]
pub(super) enum Condition {
    Errno(u32),
    State(String),
    NotFound,
    Warning,
    Exception,
}
impl Condition {
    fn priority(&self, errno: u16, state: &str, warning: bool) -> Option<u8> {
        match self {
            Self::Errno(n) if u32::from(errno) == *n => Some(3),
            Self::State(code) if code == state => Some(2),
            Self::Warning if warning || state.starts_with("01") => Some(1),
            Self::NotFound if state.starts_with("02") => Some(1),
            Self::Exception
                if !warning
                    && state.len() == 5
                    && !["00", "01", "02"].iter().any(|p| state.starts_with(p)) =>
            {
                Some(1)
            }
            _ => None,
        }
    }
}

// Branch destinations are resolved when the matching block closes.
enum Block {
    Handler(usize),
    If {
        test: Option<usize>,
        exits: Vec<usize>,
    },
    Compound {
        label: Option<String>,
        base: usize,
        start: usize,
        hidden: Vec<(usize, String)>,
        exits: Vec<usize>,
    },
    Loop {
        kind: String,
        label: Option<String>,
        start: usize,
        exits: Vec<usize>,
    },
}
// Slot numbers are embedded in expressions. Hide a binding without moving
// its slot, then restore it when the compiler leaves the inner block.
trait Local {
    fn local(&mut self) -> Option<&mut String>;
}
impl Local for String {
    fn local(&mut self) -> Option<&mut String> {
        Some(self)
    }
}
impl Local for (String, String) {
    fn local(&mut self) -> Option<&mut String> {
        self.0.is_empty().then_some(&mut self.1)
    }
}
fn declare<T: Local>(locals: &mut [T], blocks: &mut [Block], name: &str) -> Result<()> {
    for (i, field) in locals.iter_mut().enumerate() {
        let Some(old) = field.local() else { continue };
        if old == name {
            if let Some(Block::Compound { base, hidden, .. }) = blocks.last_mut() {
                if i < *base {
                    hidden.push((i, std::mem::replace(old, "\0".into())));
                    return Ok(());
                }
            }
            return Err("1331 42000 Duplicate variable".into());
        }
    }
    Ok(())
}
fn check_label(label: Option<String>, suffix: &[Token]) -> Result<()> {
    if !suffix.is_empty() {
        require(suffix.len() == 1 && label.is_some(), UNBALANCED)?;
        require(
            Some(ident(&suffix[0])?) == label,
            "1310 42000 End-label without match",
        )?;
    }
    Ok(())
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
// A handler may itself raise a condition. Keep the original diagnostics
// and return address until control leaves the handler body.
struct HandlerFrame {
    body: std::ops::Range<usize>,
    scope_start: usize,
    resume: usize,
    records: Vec<area::Record>,
    error: Option<String>,
    warnings: Vec<(u16, String)>,
}

mod area;
mod handlers;
pub(crate) use area::Record;
mod conditions;
use conditions::Conditions;

// Both procedures and row triggers resolve forward branches at bind time.
// A loop keeps its entry for ITERATE and forward branches for LEAVE.
fn control<'a, T: Local>(
    part: &'a [Token],
    steps: &mut Vec<Step>,
    blocks: &mut Vec<Block>,
    declaring: &mut bool,
    locals: &mut Vec<T>,
    bind: impl Fn(&[Token], &Vec<T>) -> Result<Term>,
) -> Result<&'a [Token]> {
    let mut part = part;
    // THEN, ELSE and DO introduce a statement without a semicolon.
    while let Some(first) = part.first() {
        let label = if part.get(1) == Some(&Token::Colon) {
            let name = ident(first)?;
            require(
                part.get(2).is_some_and(|t| {
                    matches!(word(t).as_str(), "LOOP" | "WHILE" | "REPEAT" | "BEGIN")
                }),
                UNBALANCED,
            )?;
            require(
                !blocks
                    .iter().rev().take_while(|b| !matches!(b,Block::Handler(_)))
                    .any(|b| matches!(b, Block::Loop {label:Some(other), ..} | Block::Compound {label:Some(other), ..} if other == &name)),
                "1309 42000 Redefining label",
            )?;
            part = &part[2..];
            Some(name)
        } else {
            None
        };
        let keyword = word(&part[0]);
        match keyword.as_str() {
            "BEGIN" => {
                *declaring = true;
                blocks.push(Block::Compound {
                    label,
                    base: locals.len(),
                    start: steps.len(),
                    hidden: vec![],
                    exits: vec![],
                });
                part = &part[1..];
            }
            "ELSE" | "ELSEIF" => {
                let Some(Block::If { test, exits }) = blocks.last_mut() else {
                    return Err(UNBALANCED.into());
                };
                let previous = test.take().ok_or(UNBALANCED)?;
                exits.push(steps.len());
                steps.push(Step::Jump(0));
                let next = steps.len();
                target(steps, previous, next);
                if keyword == "ELSE" {
                    part = &part[1..];
                    continue;
                }
                let end = part
                    .iter()
                    .position(|t| word(t) == "THEN")
                    .ok_or(UNBALANCED)?;
                *test = Some(next);
                steps.push(Step::Unless(bind(&part[1..end], locals)?, 0));
                part = &part[end + 1..];
            }
            "IF" | "WHILE" | "LOOP" | "REPEAT" => {
                *declaring = false;
                let start = steps.len();
                if matches!(keyword.as_str(), "IF" | "WHILE") {
                    let delimiter = if keyword == "IF" { "THEN" } else { "DO" };
                    let end = part
                        .iter()
                        .position(|t| word(t) == delimiter)
                        .ok_or(UNBALANCED)?;
                    steps.push(Step::Unless(bind(&part[1..end], locals)?, 0));
                    part = &part[end + 1..];
                } else {
                    part = &part[1..];
                }
                blocks.push(if keyword == "IF" {
                    Block::If {
                        test: Some(start),
                        exits: vec![],
                    }
                } else {
                    let exits = if keyword == "WHILE" {
                        vec![start]
                    } else {
                        vec![]
                    };
                    Block::Loop {
                        kind: keyword,
                        label,
                        start,
                        exits,
                    }
                });
            }
            "LEAVE" | "ITERATE" => {
                require(part.len() == 2, UNBALANCED)?;
                let name = ident(&part[1])?;
                let (start, exits) = blocks
                    .iter_mut()
                    .rev()
                    .take_while(|b| !matches!(b, Block::Handler(_)))
                    .find_map(|block| match block {
                        Block::Loop {
                            label: Some(label),
                            start,
                            exits,
                            ..
                        } if *label == name => Some((*start, exits)),
                        Block::Compound {
                            label: Some(label),
                            exits,
                            ..
                        } if *label == name && keyword == "LEAVE" => Some((0, exits)),
                        _ => None,
                    })
                    .ok_or_else(|| {
                        format!("1308 42000 {keyword} with no matching label: {name}")
                    })?;
                if keyword == "LEAVE" {
                    exits.push(steps.len());
                }
                steps.push(Step::Jump(start));
                return Ok(&[]);
            }
            "END" | "UNTIL" => {
                let end = if keyword == "UNTIL" {
                    part.iter()
                        .rposition(|t| word(t) == "END")
                        .ok_or(UNBALANCED)?
                } else {
                    0
                };
                let suffix = &part[end + 1..];
                let close = suffix.first().map(word).unwrap_or_default();
                let exits = match blocks.pop() {
                    Some(Block::Compound {
                        label,
                        base,
                        start,
                        hidden,
                        exits,
                    }) => {
                        require(end == 0, UNBALANCED)?;
                        check_label(label, suffix)?;
                        close_declarations(steps, start);
                        for field in &mut locals[base..] {
                            *field.local().unwrap() = "\0".into();
                        }
                        for (i, original) in hidden {
                            *locals[i].local().unwrap() = original;
                        }
                        *declaring = false;
                        exits
                    }
                    Some(Block::If { test, mut exits }) => {
                        require(end == 0 && close == "IF" && suffix.len() == 1, UNBALANCED)?;
                        exits.extend(test);
                        exits
                    }
                    Some(Block::Loop {
                        kind,
                        label,
                        start,
                        exits,
                    }) => {
                        require(close == kind && (kind == "REPEAT") == (end > 0), UNBALANCED)?;
                        check_label(label, &suffix[1..])?;
                        if kind == "REPEAT" {
                            steps.push(Step::Unless(bind(&part[1..end], locals)?, start));
                        } else {
                            steps.push(Step::Jump(start));
                        }
                        exits
                    }
                    None | Some(Block::Handler(_)) => return Err(UNBALANCED.into()),
                };
                let dest = steps.len();
                for i in exits {
                    target(steps, i, dest);
                }
                return Ok(&[]);
            }
            _ => break,
        }
    }
    Ok(part)
}

pub(crate) struct RowProgram {
    steps: Vec<Step>,
    context: Result<admin::Server>,
    access: Vec<Result<()>>,
    row_width: usize,
    locals: Vec<VariableType>,
    relaxed: bool,
    truncate_time: bool,
}
impl RowProgram {
    pub(super) fn compile(
        trigger: &Trigger,
        table: &Table,
        server: &admin::Server,
    ) -> Result<Self> {
        let event = trigger.event.as_str();
        let tokens = &trigger.body;
        let columns = table.scope("NEW");
        let mut scope = if event == "DELETE" {
            table.scope("OLD")
        } else {
            columns.clone()
        };
        if event == "UPDATE" {
            scope.extend(table.scope("OLD"));
        }
        let row_width = scope.len();
        let mut locals = Vec::new();
        // Qualifying OLD and NEW is required. Bare names resolve to locals.
        for (owner, _) in &mut scope {
            owner.insert(0, '\0');
        }
        let bind = |tokens: &[Token], scope: &Scope| {
            let mut tokens = tokens.to_vec();
            for i in 1..tokens.len() {
                if tokens[i] == Token::Period
                    && matches!(word(&tokens[i - 1]).as_str(), "NEW" | "OLD")
                {
                    tokens[i - 1] = Token::make_keyword(&word(&tokens[i - 1]));
                }
            }
            let mut parser = Parser::new(&MySqlDialect {}).with_tokens(tokens);
            let expr = parser.parse_expr().map_err(|e| e.to_string())?;
            require(
                parser.peek_token().token == Token::EOF,
                "trailing trigger tokens",
            )?;
            Term::bind(&expr, scope, &mut [].iter())
        };
        let mut steps = vec![];
        let mut blocks = vec![];
        let mut declaring = true;
        let mut conditions = Conditions::default();
        let mut parts = tokens.split(|t| *t == Token::SemiColon);
        let mut pending = None;
        loop {
            if pending.is_none() {
                handlers::finish(&mut steps, &mut blocks, &mut declaring);
            }
            let Some(part) = pending.take().or_else(|| parts.next()) else {
                break;
            };
            require(!part.is_empty(), UNBALANCED)?;
            let part = control(
                part,
                &mut steps,
                &mut blocks,
                &mut declaring,
                &mut scope,
                bind,
            )?;
            conditions.leave_blocks(blocks.len());
            pending =
                handlers::declare(part, &mut steps, &mut blocks, &mut declaring, &conditions)?;
            if pending.is_some() {
                continue;
            }
            if part.is_empty() {
                continue;
            }
            if let [cmd, name, ty, rest @ ..] = part {
                if word(cmd) == "DECLARE" {
                    require(declaring, "1064 42000 Expected variable declaration")?;
                    if word(ty) == "CONDITION" {
                        conditions.declare(blocks.len(), name, rest)?;
                        continue;
                    }
                    let (ty, rest) = VariableType::parse(ty, rest)?;
                    locals.push(ty);
                    let name = ident(name)?;
                    let value = match rest {
                        [] => Term::Const(Cell::Null),
                        [d, e @ ..] if word(d) == "DEFAULT" => bind(e, &scope)?,
                        _ => return Err("1064 42000 Expected DEFAULT".into()),
                    };
                    declare(&mut scope, &mut blocks, &name)?;
                    steps.push(Step::Assign(scope.len(), value));
                    scope.push((String::new(), name));
                    continue;
                }
            }
            declaring = false;
            validate_trigger_step(part, trigger.before)?;
            if let [cmd] = part {
                if word(cmd) == "RESIGNAL" {
                    steps.push(Step::Resignal);
                    continue;
                }
            }
            if word(&part[0]) == "GET" {
                // Row columns must never be bound as bare diagnostic targets.
                let names = scope[row_width..]
                    .iter()
                    .map(|(_, n)| n.clone())
                    .collect::<Vec<_>>();
                steps.push(Step::Diagnostics(area::Read::trigger(&part[1..], &names)?));
                continue;
            }
            if let [set, name, Token::Eq, expr @ ..] = part {
                if word(set) == "SET" {
                    let name = ident(name)?;
                    let slot = scope[row_width..]
                        .iter()
                        .position(|(_, n)| n == &name)
                        .ok_or_else(|| format!("1193 HY000 Unknown system variable '{name}'"))?;
                    steps.push(Step::Assign(row_width + slot, bind(expr, &scope)?));
                    continue;
                }
            }
            if word(&part[0]) == "SIGNAL" {
                steps.push(conditions.signal(&part[1..])?);
                continue;
            }
            if !trigger.before {
                steps.push(trigger_write(part, &scope)?);
                continue;
            }
            let [set, new, Token::Period, target, Token::Eq, expr @ ..] = part else {
                return Err("expected SET NEW.column".into());
            };
            require(
                event != "DELETE" && word(set) == "SET" && word(new) == "NEW",
                "invalid trigger assignment",
            )?;
            let i = col(&columns, &Expr::Identifier(Ident::new(ident(target)?)))?;
            steps.push(Step::Assign(i, bind(expr, &scope)?));
        }
        require(blocks.is_empty(), UNBALANCED)?;
        close_declarations(&mut steps, 0);
        // Resolve grants once per statement. An empty UPDATE never fires
        // the trigger, and a skipped branch must not raise an access error.
        let context = server.trigger_context(trigger.definer.as_ref().unwrap(), &trigger.table);
        let mut access = Vec::new();
        if let Ok(actor) = &context {
            for step in &steps {
                let check = match step {
                    Step::Assign(_, e) | Step::Unless(e, _) => actor.trigger_access(
                        &trigger.table,
                        None,
                        (0..row_width)
                            .filter(|&i| e.references(i))
                            .map(|i| scope[i].1.as_str()),
                        match step {
                            Step::Assign(i, _) if *i < row_width => Some(scope[*i].1.as_str()),
                            _ => None,
                        },
                    ),
                    Step::Sql(stmt, fields, _) => actor.trigger_access(
                        &trigger.table,
                        Some(stmt),
                        fields
                            .iter()
                            .copied()
                            .filter(|&i| i < row_width)
                            .map(|i| scope[i].1.as_str()),
                        None,
                    ),
                    _ => Ok(()),
                };
                access.push(check);
            }
        }
        Ok(Self {
            steps,
            context,
            access,
            row_width,
            locals,
            relaxed: trigger
                .mode
                .as_ref()
                .is_some_and(|m| !m.contains("STRICT_")),
            truncate_time: temporal::truncate_fraction(trigger.mode.as_deref()),
        })
    }

    pub(crate) fn apply(&self, row: &mut Row, old: Option<&Row>) -> Result<()> {
        let width = row.len();
        if let Some(old) = old {
            row.extend_from_slice(old);
        }
        let result = self.run(row, |_, _, _| {
            unreachable!("BEFORE only permits assignments and signals")
        });
        row.truncate(width);
        result
    }

    pub(super) fn fire(&self, row: &mut Row, db: &mut Database, schema: &str) -> Result<()> {
        let context = self.context.as_ref().map_err(Clone::clone)?;
        let previous = db.selected.replace(schema.to_owned());
        let invoker = std::mem::replace(&mut db.server, context.clone());
        let handles = self.steps.iter().any(|s| matches!(s, Step::Handler { .. }));
        let result = self.run(row, |stmt, values, warnings| {
            let outer = std::mem::take(&mut db.warnings);
            let result = trigger_dml(db, stmt.clone(), values, handles, warnings);
            db.warnings = outer;
            result
        });
        row.truncate(self.row_width);
        db.server = invoker;
        db.selected = previous;
        result
    }

    fn run(
        &self,
        row: &mut Row,
        mut write: impl FnMut(&Statement, &[Value], &mut Vec<(u16, String)>) -> Result<i64>,
    ) -> Result<()> {
        self.context.as_ref().map_err(Clone::clone)?;
        row.resize(self.row_width + self.locals.len(), Cell::Null);
        let mut pc = 0;
        let mut active = Vec::new();
        let mut current = Vec::new();
        let mut warnings = Vec::new();
        let mut row_count = 0;
        let mut remaining = 100_000;
        while let Some(step) = self.steps.get(pc) {
            require(remaining > 0, "1317 70100 Trigger step limit exceeded")?;
            remaining -= 1;
            pc += 1;
            if handlers::branch(step, &mut pc, &mut active)? {
                continue;
            }
            warnings.clear();
            if !matches!(step, Step::Diagnostics(_)) {
                current.clear();
            }
            let outcome = (|| -> Result<()> {
                self.access[pc - 1].as_ref().map_err(Clone::clone)?;
                match step {
                    Step::Diagnostics(read) => {
                        if let Some(values) =
                            read.values(&active, &current, row_count, &row[self.row_width..], None)?
                        {
                            for (target, value) in values {
                                let area::Target::Local(i) = target else {
                                    unreachable!()
                                };
                                row[self.row_width + i] = self.locals[i].convert(
                                    value,
                                    false,
                                    self.relaxed,
                                    &mut warnings,
                                )?;
                            }
                        } else {
                            row_count = -1;
                            current.push(Record::generated(
                                1758,
                                "35000",
                                "Invalid condition number",
                            ));
                        }
                    }
                    Step::Resignal => {
                        let h = active
                            .last()
                            .ok_or("1645 0K000 RESIGNAL when handler not active")?;
                        current.clone_from(&h.records);
                        if let Some(error) = &h.error {
                            return Err(error.clone());
                        }
                        warnings.clone_from(&h.warnings);
                    }
                    Step::Assign(i, expr) => {
                        let value = expr.eval(row)?;
                        row[*i] = if *i < self.row_width {
                            value
                        } else {
                            temporal::with_truncation(self.truncate_time, || {
                                self.locals[*i - self.row_width].convert(
                                    value,
                                    false,
                                    self.relaxed,
                                    &mut warnings,
                                )
                            })?
                        };
                    }
                    Step::Unless(test, next) => {
                        if !test.matches(row)? {
                            pc = *next;
                        }
                    }
                    Step::InvalidSignal(message) => return Err(message.clone()),
                    Step::Signal(r) => {
                        current.push((**r).clone());
                        if !r.state.starts_with("01") {
                            return Err(r.error());
                        }
                        warnings.push((r.errno, r.message.clone()));
                    }
                    Step::Sql(stmt, fields, _) => {
                        let values = fields
                            .iter()
                            .map(|&i| internal_value(&row[i]))
                            .collect::<Vec<_>>();
                        row_count = write(stmt, &values, &mut warnings)?;
                    }
                    _ => unreachable!("unsupported row trigger step"),
                }
                Ok(())
            })();
            if matches!(step, Step::Diagnostics(_)) && outcome.is_ok() {
                continue;
            }
            if let Err(e) = &outcome {
                row_count = -1;
                if current.is_empty() || matches!(step, Step::Diagnostics(_)) {
                    let mut parts = e.splitn(3, ' ');
                    let Some(errno) = parts.next().and_then(|v| v.parse().ok()) else {
                        return Err(e.clone());
                    };
                    current.clear();
                    current.push(Record::generated(
                        errno,
                        parts.next().unwrap_or(""),
                        parts.next().unwrap_or(""),
                    ));
                }
            } else if current.is_empty() {
                current.extend(
                    warnings.iter().map(|(code, msg)| {
                        Record::generated(*code, area::warning_state(*code), msg)
                    }),
                );
            }
            if !handlers::dispatch(
                &self.steps,
                &mut pc,
                &mut active,
                &current,
                outcome.as_ref().err(),
                &mut warnings,
            ) {
                outcome?;
            }
        }
        Ok(())
    }
}

// A handled error in a trigger leaves preceding VALUES rows visible to
// the handler. Each write still belongs to the outer statement's draft,
// so an uncaught error discards the whole firing statement.
fn trigger_dml(
    db: &mut Database,
    mut stmt: Statement,
    mut args: &[Value],
    handles: bool,
    warnings: &mut Vec<(u16, String)>,
) -> Result<i64> {
    use std::ops::ControlFlow;
    let mut execute = |stmt, params: &[Value]| {
        let result = db.statement((stmt, Default::default()), params, false)?;
        warnings.append(&mut db.warnings);
        Ok::<_, String>(result["affectedRows"].as_i64().unwrap_or(0))
    };
    if handles {
        if let Statement::Insert(insert) = &mut stmt {
            if let Some(SetExpr::Values(batch)) = insert.source.as_mut().map(|q| q.body.as_mut()) {
                if insert.on.is_none()
                    && !insert.ignore
                    && !insert.replace_into
                    && batch.rows.len() > 1
                    && batch.rows.iter().all(|r| r.len() == batch.rows[0].len())
                {
                    let mut count = 0;
                    for row in std::mem::take(&mut batch.rows) {
                        let mut n = 0;
                        for expr in &row {
                            let _ = visit_expressions(expr, |e| {
                                if matches!(e, Expr::Value(Literal::Placeholder(_))) {
                                    n += 1;
                                }
                                ControlFlow::<()>::Continue(())
                            });
                        }
                        require(n <= args.len(), "missing trigger parameter")?;
                        let (params, remaining) = args.split_at(n);
                        args = remaining;
                        let mut single = insert.clone();
                        let SetExpr::Values(values) = single.source.as_mut().unwrap().body.as_mut()
                        else {
                            unreachable!()
                        };
                        values.rows.push(row);
                        count += execute(Statement::Insert(single), params)?;
                    }
                    require(args.is_empty(), "unused trigger parameters")?;
                    return Ok(count);
                }
            }
        }
    }
    execute(stmt, args)
}

// Declarations form a prefix of a block. Record their exclusive end so
// jumps out of the block need no separate cursor or handler cleanup steps.
fn close_declarations(steps: &mut [Step], start: usize) {
    let stop = steps.len();
    let mut i = start;
    while i < stop {
        match &mut steps[i] {
            Step::Assign(..) => (),
            Step::Cursor { end, .. } if *end == usize::MAX => *end = stop,
            Step::Handler { scope, after, .. } if scope.end == usize::MAX => {
                scope.end = stop;
                i = *after;
                continue;
            }
            _ => break,
        }
        i += 1;
    }
}

pub(super) fn compile(
    body: &[Token],
    mut names: Vec<String>,
    parameters: Vec<Parameter>,
    security: Security,
) -> Result<Program> {
    let mut slots: Vec<_> = parameters.iter().map(|p| p.ty).collect();
    let mut steps = vec![];
    let mut declaring = true;
    let mut conditions = Conditions::default();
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
    let mut parts = body
        .split(|t| *t == Token::SemiColon)
        .filter(|p| !p.is_empty());
    let mut pending = None;
    loop {
        if pending.is_none() {
            handlers::finish(&mut steps, &mut blocks, &mut declaring);
        }
        let Some(part) = pending.take().or_else(|| parts.next()) else {
            break;
        };
        let part = control(
            part,
            &mut steps,
            &mut blocks,
            &mut declaring,
            &mut names,
            |t, names| expression(t, names),
        )?;
        conditions.leave_blocks(blocks.len());
        pending = handlers::declare(part, &mut steps, &mut blocks, &mut declaring, &conditions)?;
        if pending.is_some() {
            continue;
        }
        if part.is_empty() {
            continue;
        }
        if let [cmd, name, ty, rest @ ..] = part {
            if word(cmd) == "DECLARE" {
                require(declaring, "1064 42000 Expected variable declaration")?;
                let start = match blocks.last() {
                    Some(Block::Compound { start, .. }) => *start,
                    None => 0,
                    _ => return Err(UNBALANCED.into()),
                };
                let declarations = &steps[start..];
                let has_handler = declarations
                    .iter()
                    .any(|s| matches!(s, Step::Handler { .. }));
                if word(ty) == "CURSOR" {
                    require(
                        !has_handler,
                        "1338 42000 Cursor declaration after handler declaration",
                    )?;
                    let [f, query @ ..] = rest else {
                        return Err(UNBALANCED.into());
                    };
                    require(word(f) == "FOR", UNBALANCED)?;
                    let mut tokens = query.to_vec();
                    let bindings = bind_locals(&mut tokens, &names);
                    let mut parser = Parser::new(&MySqlDialect {}).with_tokens(tokens);
                    let q = parser.parse_query().map_err(|e| e.to_string())?;
                    require(parser.peek_token().token == Token::EOF, UNBALANCED)?;
                    let name = ident(name)?;
                    require(
                        !declarations
                            .iter()
                            .any(|s| matches!(s, Step::Cursor {name: n,..} if n==&name)),
                        "1333 42000 Duplicate cursor",
                    )?;
                    steps.push(Step::Cursor {
                        name,
                        query: q,
                        bindings,
                        end: usize::MAX,
                    });
                    continue;
                }
                if word(ty) == "CONDITION" {
                    conditions.declare(blocks.len(), name, rest)?;
                    continue;
                }
                let (ty, rest) = VariableType::parse(ty, rest)?;
                slots.push(ty);
                let name = ident(name)?;
                let value = match rest {
                    [] => Term::Const(Cell::Null),
                    [d, e @ ..] if word(d) == "DEFAULT" => expression(e, &names)?,
                    _ => return Err("1064 42000 Expected DEFAULT".into()),
                };
                declare(&mut names, &mut blocks, &name)?;
                steps.push(Step::Assign(names.len(), value));
                names.push(name);
                continue;
            }
        }
        declaring = false;
        match part {
            [cmd] if word(cmd) == "RESIGNAL" => {
                steps.push(Step::Resignal);
                continue;
            }
            [cmd, tail @ ..] if word(cmd) == "GET" => {
                steps.push(Step::Diagnostics(area::Read::parse(tail, &names)?));
                continue;
            }
            [cmd, ..] if word(cmd) == "SIGNAL" => {
                steps.push(conditions.signal(&part[1..])?);
                continue;
            }
            [cmd, n, rest @ ..] if matches!(word(cmd).as_str(), "OPEN" | "FETCH" | "CLOSE") => {
                let name = ident(n)?;
                let cursor = steps
                    .iter()
                    .rposition(|s| matches!(s,Step::Cursor{name:n,end:usize::MAX,..} if n==&name))
                    .ok_or("1324 42000 Undefined cursor")?;
                steps.push(match (word(cmd).as_str(), rest) {
                    ("OPEN", []) => Step::Open(cursor),
                    ("CLOSE", []) => Step::Close(cursor),
                    ("FETCH", [into, list @ ..]) if word(into) == "INTO" => Step::Fetch(
                        cursor,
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
    close_declarations(&mut steps, 0);
    require(!steps.is_empty(), "empty routine")?;
    Ok(Program {
        security,
        steps,
        parameters,
        slots,
    })
}

impl Program {
    pub(super) fn run(
        &self,
        db: &mut Database,
        frame: &mut Vec<Cell>,
        arrays: bool,
        progress: &mut CallProgress,
    ) -> Result<Value> {
        // MySQL checks the whole procedure before running even the first write.
        if db.wire_columns && !db.wire_multi_results {
            require(
                !self.steps.iter().any(|step| {
                    matches!(step, Step::Sql(stmt, _, targets)
                    if targets.is_empty() && matches!(stmt.as_ref(), Statement::Query(_)))
                }),
                "1312 0A000 PROCEDURE cannot return a result set in the given context",
            )?;
        }
        frame.resize(self.slots.len(), Cell::Null);
        let mut result = json!({"affectedRows":0});
        let mut pc = 0;
        let mut remaining = 100_000;
        let mut cursors = std::collections::BTreeMap::new();
        let mut active: Vec<HandlerFrame> = vec![];
        let mut current: Vec<area::Record> = vec![];
        let mut row_count = 0;

        while let Some(step) = self.steps.get(pc) {
            require(remaining > 0, "1317 70100 Procedure step limit exceeded")?;
            remaining -= 1;
            cursors.retain(|&i, _| {
                let Step::Cursor { end, .. } = self.steps[i] else {
                    unreachable!()
                };
                let live = |at| i < at && at < end;
                live(pc) || active.iter().any(|h| live(h.resume))
            });
            pc += 1;
            // Branch plumbing does not start a new diagnostic statement.
            if handlers::branch(step, &mut pc, &mut active)? || matches!(step, Step::Cursor { .. })
            {
                continue;
            }
            // GET reads the current area without clearing it or dispatching
            // its existing warnings a second time.
            if !matches!(step, Step::Diagnostics(_)) {
                db.warnings.clear();
                current.clear();
            }
            let outcome = (|| -> Result<()> {
                match step {
                    Step::Handler { .. }
                    | Step::HandlerReturn
                    | Step::Cursor { .. }
                    | Step::Jump(_) => unreachable!(),
                    Step::Diagnostics(read) => {
                        if let Some(values) =
                            read.values(&active, &current, row_count, frame, Some(db))?
                        {
                            for (dest, value) in values {
                                let i = match dest {
                                    area::Target::User(name) => {
                                        db.cache.set_user_value(name, internal_value(&value));
                                        continue;
                                    }
                                    area::Target::Local(i) => i,
                                };
                                frame[i] = self.slots[i].convert(
                                    value,
                                    false,
                                    db.relaxed,
                                    &mut db.warnings,
                                )?;
                            }
                        } else {
                            row_count = -1;
                            let message = "Invalid condition number".to_owned();
                            current.push(area::Record {
                                fields: None,
                                errno: 1758,
                                state: "35000".into(),
                                message: message.clone(),
                            });
                            db.warnings.push((1758, message));
                        }
                    }
                    Step::Resignal => {
                        let h = active
                            .last()
                            .ok_or("1645 0K000 RESIGNAL when handler not active")?;
                        if let Some(error) = &h.error {
                            return Err(error.clone());
                        }
                        db.warnings.clone_from(&h.warnings);
                    }
                    Step::Signal(r) if r.state.starts_with("01") => {
                        db.warnings.push((r.errno, r.message.clone()))
                    }
                    Step::Signal(r) => return Err(r.error()),
                    Step::InvalidSignal(e) => return Err(e.clone()),
                    Step::Open(name) => {
                        let Step::Cursor {
                            query: q, bindings, ..
                        } = &self.steps[*name]
                        else {
                            unreachable!()
                        };
                        require(
                            !cursors.contains_key(name),
                            "1325 24000 Cursor is already open",
                        )?;
                        let params: Vec<_> = bindings
                            .iter()
                            .map(|&i| internal_value(&frame[i]))
                            .collect();
                        db.authorize_sql(&Statement::Query(q.clone()))?;
                        let (_, rows) = db.select_rows(q, &mut params.iter(), true)?;
                        cursors.insert(*name, rows.into_iter());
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
                            frame[i] =
                                self.slots[i].convert(v, false, db.relaxed, &mut db.warnings)?;
                        }
                    }
                    Step::Close(name) => require(
                        cursors.remove(name).is_some(),
                        "1326 24000 Cursor is not open",
                    )?,
                    Step::Unless(condition, to) => {
                        if !condition.matches(frame)? {
                            pc = *to
                        }
                    }
                    Step::Assign(i, e) => {
                        frame[*i] = self.slots[*i].convert(
                            e.eval(frame)?,
                            false,
                            db.relaxed,
                            &mut db.warnings,
                        )?;
                    }
                    Step::Sql(stmt, bindings, targets) => {
                        db.authorize_sql(stmt)?;
                        let params: Vec<_> = bindings
                            .iter()
                            .map(|&i| internal_value(&frame[i]))
                            .collect();
                        if targets.is_empty() {
                            let sql = (*stmt.clone(), Default::default());
                            if matches!(stmt.as_ref(), Statement::Query(_)) {
                                result = db.statement(sql, &params, arrays)?;
                                if db.wire_columns {
                                    progress.sets.push(std::mem::replace(
                                        &mut result,
                                        json!({"affectedRows":0}),
                                    ));
                                }
                            } else {
                                if let Some(id) = db
                                    .explicit
                                    .as_ref()
                                    .filter(|_| db.sql_log_bin() && db.transaction.is_none())
                                {
                                    if matches!(id.state, gtid::Assignment::Committed) {
                                        return Err(id.consumed_error());
                                    }
                                }
                                if db.shared.is_some() {
                                    let before = db.shared_revision();
                                    result = db.execute_command(
                                        Command::Sql(sql.0, sql.1),
                                        &params,
                                        arrays,
                                    )?;
                                    if db.shared_revision() != before && db.sql_log_bin() {
                                        if let Some(id) = &mut db.explicit {
                                            id.state = gtid::Assignment::Committed;
                                        }
                                        #[cfg(not(target_arch = "wasm32"))]
                                        if progress.capture_commits {
                                            progress.commits.push(db.fork());
                                        }
                                    }
                                } else {
                                    result = db.statement(sql, &params, arrays)?;
                                }
                                progress.wrote = true;
                            }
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
                                    frame[i] = self.slots[i].convert(
                                        v,
                                        false,
                                        db.relaxed,
                                        &mut db.warnings,
                                    )?;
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
            if matches!(step, Step::Diagnostics(_)) && outcome.is_ok() {
                continue;
            }
            if let Step::Sql(stmt, _, targets) = step {
                row_count = if matches!(stmt.as_ref(), Statement::Query(_)) && targets.is_empty() {
                    -1
                } else {
                    result["affectedRows"].as_i64().unwrap_or(0)
                };
            }
            if outcome.is_err() || !db.warnings.is_empty() {
                let warning = outcome.is_ok();
                let signaled = match step {
                    Step::Signal(r) => Some(r.as_ref()),
                    Step::Resignal => active.last().and_then(|h| h.records.last()),
                    _ => None,
                };
                let errno = if let Err(e) = &outcome {
                    let mut parts = e.split_whitespace();
                    let Some(errno) = parts.next().and_then(|n| n.parse::<u16>().ok()) else {
                        return Err(e.clone());
                    };
                    let state = parts.next().unwrap_or("");
                    row_count = -1;
                    current.clear();
                    current.push(signaled.cloned().unwrap_or_else(|| {
                        Record::generated(errno, state, e.splitn(3, ' ').nth(2).unwrap_or(""))
                    }));
                    errno
                } else {
                    for (errno, message) in &db.warnings {
                        current.push(
                            signaled
                                .filter(|r| r.errno == *errno && r.message == *message)
                                .cloned()
                                .unwrap_or_else(|| {
                                    Record::generated(*errno, area::warning_state(*errno), message)
                                }),
                        );
                    }
                    let last = current.last().unwrap();
                    last.errno
                };
                if !warning {
                    result = json!({"affectedRows":0});
                }
                if !handlers::dispatch(
                    &self.steps,
                    &mut pc,
                    &mut active,
                    &current,
                    outcome.as_ref().err(),
                    &mut db.warnings,
                ) && !warning
                {
                    if errno == 1329
                        && (matches!(step, Step::Fetch(..))
                            || matches!(step,Step::Sql(_,_,targets) if !targets.is_empty()))
                    {
                        // Only natural exhaustion continues with a warning.
                        // SIGNAL and RESIGNAL can also use error number 1329.
                        row_count = 0;
                        let msg = "No data - zero rows fetched, selected, or processed".to_owned();
                        current[0].message = msg.clone();
                        db.warnings.push((1329, msg));
                    } else {
                        db.diag_record = current.last().cloned();
                        outcome?;
                    }
                }
            }
        }
        if !db.warnings.is_empty() {
            db.diag_record = current.last().cloned();
        }
        Ok(result)
    }
}
