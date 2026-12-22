// sqlparser's MySQL grammar omits index prefixes, expression indexes,
// INVISIBLE columns and ROW_FORMAT. Keep those attributes alongside the AST.
use super::*;
use sqlparser::tokenizer::{Token, Tokenizer};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Default)]
#[cfg_attr(feature = "replication", derive(serde::Serialize, serde::Deserialize))]
pub(crate) struct Options {
    pub bounds: WriteBounds,
    pub binary_fields: Vec<String>,
    pub partition: Vec<Token>,
    pub no_default: BTreeSet<String>,
    pub remove_partition: bool,
    pub charset: Option<String>,
    pub collation: Option<String>,
    pub drop_index: Option<String>,
    pub rename_index: Option<(String, String)>,
    pub drop_constraint: Option<(String, String)>,
    pub spatial: bool,
    pub compact: bool,
    pub relaxed: bool,
    pub invisible: BTreeSet<String>,
    pub prefixes: BTreeMap<(String, String), u64>,
    pub expressions: Vec<Expr>,
    pub original: Option<String>,
}
pub(crate) fn word(t: &Token) -> String {
    match t {
        Token::Word(w) if w.quote_style.is_none() => w.value.to_ascii_uppercase(),
        _ => String::new(),
    }
}
pub(crate) fn ident(t: &Token) -> Result<String> {
    if let Token::Word(w) = t {
        Ok(w.value.to_ascii_lowercase())
    } else {
        Err("expected identifier".into())
    }
}
pub(crate) fn closing(tokens: &[Token], start: usize) -> Result<usize> {
    let mut depth = 0;
    for (i, t) in tokens.iter().enumerate().skip(start) {
        match t {
            Token::LParen => depth += 1,
            Token::RParen => {
                depth -= 1;
                if depth == 0 {
                    return Ok(i);
                }
            }
            _ => {}
        }
    }
    Err("unclosed parentheses".into())
}
fn item(tokens: &[Token], opts: &mut Options, out: &mut Vec<Token>) -> Result<()> {
    let mut depth = 0i32;
    let mut seen = false;
    for t in tokens {
        match t {
            Token::LParen => depth += 1,
            Token::RParen => depth -= 1,
            _ if depth == 0 && word(t) == "COLLATE" => {
                require(!seen, "duplicate COLLATE")?;
                seen = true
            }
            _ => {}
        }
    }
    let first = tokens.first().ok_or("empty table element")?;
    if !matches!(word(first).as_str(), "KEY" | "INDEX" | "UNIQUE" | "PRIMARY") {
        if tokens.len() > 2 && word(tokens.last().unwrap()) == "INVISIBLE" {
            opts.invisible.insert(ident(first)?);
            out.extend_from_slice(&tokens[..tokens.len() - 1]);
        } else {
            out.extend_from_slice(tokens)
        }
        return Ok(());
    }
    let open = tokens
        .iter()
        .position(|t| *t == Token::LParen)
        .ok_or("missing index fields")?;
    let close = closing(tokens, open)?;
    let body = &tokens[open + 1..close];
    if body.first() == Some(&Token::LParen) && closing(body, 0)? == body.len() - 1 {
        require(
            matches!(word(first).as_str(), "KEY" | "INDEX") && close + 1 == tokens.len(),
            "unsupported expression index",
        )?;
        let mut parser = Parser::new(&MySqlDialect {}).with_tokens(body.to_vec());
        let expr = parser.parse_expr().map_err(|e| e.to_string())?;
        require(
            parser.peek_token().token == Token::EOF,
            "trailing expression tokens",
        )?;
        opts.expressions.push(expr);
        return Ok(());
    }
    out.extend_from_slice(&tokens[..=open]);
    let key = if word(first) == "PRIMARY" {
        "primary".into()
    } else if matches!(word(&tokens[open - 1]).as_str(), "KEY" | "INDEX" | "UNIQUE") {
        ident(body.first().ok_or("missing field")?)?
    } else {
        ident(&tokens[open - 1])?
    };
    let mut pos = 0;
    while pos < body.len() {
        if let [name, Token::LParen, Token::Number(size, _), Token::RParen, ..] = &body[pos..] {
            opts.prefixes.insert(
                (key.clone(), ident(name)?),
                size.parse().map_err(|_| "invalid prefix")?,
            );
            out.push(name.clone());
            pos += 4;
        } else {
            out.push(body[pos].clone());
            pos += 1;
        }
    }
    out.extend_from_slice(&tokens[close..]);
    Ok(())
}

fn extended(tokens: &[Token]) -> Result<(Statement, Options)> {
    if let [rename, table, n, to, target] = tokens {
        if word(rename) == "RENAME" && word(table) == "TABLE" && word(to) == "TO" {
            return extended(&[
                Token::make_keyword("ALTER"),
                table.clone(),
                n.clone(),
                rename.clone(),
                to.clone(),
                target.clone(),
            ]);
        }
    }
    if let [a, b, c, d, e, f, g] = tokens {
        if [a, b, c, d, e].map(word) == ["SET", "SESSION", "TRANSACTION", "ISOLATION", "LEVEL"] {
            let isolation = format!("{}-{}", word(f), word(g));
            require(
                matches!(isolation.as_str(), "READ-COMMITTED" | "REPEATABLE-READ"),
                "unsupported isolation level",
            )?;
            return extended(&[
                Token::make_keyword("SET"),
                Token::make_keyword("transaction_isolation"),
                Token::Eq,
                Token::SingleQuotedString(isolation),
            ]);
        }
    }
    let mut opts = Options::default();
    let mut normalized = tokens.to_vec();
    if let Some(stmt) = crate::online::normalize(&mut normalized, &mut opts)? {
        return Ok((stmt, opts));
    }
    let tokens = normalized.as_slice();
    let mut cleaned = Vec::new();
    if tokens.len() > 2
        && word(&tokens[0]) == "CREATE"
        && word(&tokens[1]) == "TABLE"
        && tokens.contains(&Token::LParen)
    {
        let open = tokens
            .iter()
            .position(|t| *t == Token::LParen)
            .ok_or("missing columns")?;
        let close = closing(tokens, open)?;
        cleaned.extend_from_slice(&tokens[..=open]);
        let mut start = open + 1;
        let mut preserve = false;
        let mut i = start;
        while i <= close {
            if tokens[i] == Token::LParen {
                i = closing(tokens, i)?;
            }
            if tokens[i] == Token::Comma || i == close {
                let mut part = vec![];
                let mut element = Vec::new();
                for (offset, token) in tokens[start..i].iter().enumerate() {
                    if offset == 1 && word(token) == "SERIAL" {
                        element.extend(
                            [
                                "BIGINT",
                                "UNSIGNED",
                                "NOT",
                                "NULL",
                                "AUTO_INCREMENT",
                                "UNIQUE",
                            ]
                            .map(Token::make_keyword),
                        );
                    } else if offset > 0 && word(token) == "CHARSET" {
                        element
                            .extend([Token::make_keyword("CHARACTER"), Token::make_keyword("SET")]);
                    } else {
                        element.push(token.clone());
                    }
                }
                item(&element, &mut opts, &mut part)?;
                preserve |= part != element;
                if !part.is_empty() {
                    if cleaned.len() > open + 1 {
                        cleaned.push(Token::Comma);
                    }
                    cleaned.extend(part);
                }
                start = i + 1;
            }
            i += 1;
        }
        cleaned.push(Token::RParen);
        let mut tail = &tokens[close + 1..];
        while let Some(t) = tail.first() {
            let charset = word(t) == "CHARACTER" && tail.get(1).is_some_and(|v| word(v) == "SET");
            if charset || matches!(word(t).as_str(), "CHARSET" | "COLLATE") {
                if word(t) != "COLLATE" && cleaned.last().is_none_or(|v| word(v) != "DEFAULT") {
                    cleaned.push(Token::make_keyword("DEFAULT"));
                }
                cleaned.push(if charset {
                    Token::make_keyword("CHARSET")
                } else {
                    t.clone()
                });
                tail = &tail[if charset { 2 } else { 1 }..];
                if tail.first() != Some(&Token::Eq) {
                    cleaned.push(Token::Eq)
                }
                continue;
            }
            if word(t) == "ROW_FORMAT" {
                preserve = true;
                tail = &tail[1..];
                if tail.first() == Some(&Token::Eq) {
                    tail = &tail[1..];
                }
                opts.compact = match word(tail.first().ok_or("missing row format")?).as_str() {
                    "COMPACT" | "REDUNDANT" => true,
                    "DYNAMIC" | "DEFAULT" => false,
                    _ => return Err("unknown row format".into()),
                };
            } else {
                cleaned.push(t.clone());
            }
            tail = &tail[1..];
        }
        if preserve {
            opts.original = Some(
                tokens
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
    } else {
        cleaned = tokens.to_vec();
    }
    // Catalog identifiers are already byte-ordered Text values. Accept
    // MySQL's prefix BINARY only for qualified fields of catalog sources.
    if cleaned.first().is_some_and(|t| word(t) == "SELECT")
        && cleaned.iter().any(|t| word(t) == "BINARY")
    {
        let mut aliases = Vec::new();
        for w in cleaned.windows(6) {
            if matches!(word(&w[0]).as_str(), "FROM" | "JOIN")
                && ident(&w[1]).is_ok_and(|n| n == "information_schema")
                && w[2] == Token::Period
                && word(&w[4]) == "AS"
            {
                aliases.push(ident(&w[5])?);
            }
        }
        for i in (0..cleaned.len().saturating_sub(3)).rev() {
            if word(&cleaned[i]) == "BINARY"
                && cleaned[i + 2] == Token::Period
                && ident(&cleaned[i + 1]).is_ok_and(|a| aliases.contains(&a))
            {
                if cleaned[..i].iter().all(|t| word(t) != "FROM") {
                    if let Some([a, Token::Word(label)]) = cleaned.get(i + 4..i + 6) {
                        if word(a) == "AS" {
                            opts.binary_fields.push(label.value.clone());
                        }
                    }
                }
                cleaned.remove(i);
            }
        }
    }
    let (stmt, bounds) = statement_tokens(cleaned)?;
    opts.bounds = bounds;
    Ok((stmt, opts))
}

#[derive(Clone, Default)]
#[cfg_attr(feature = "replication", derive(serde::Serialize, serde::Deserialize))]
pub(crate) struct WriteBounds {
    pub order: Vec<OrderByExpr>,
    pub limit: Option<Token>,
}

// MySQL's single-row SET syntax has the same insertion and conflict
// semantics as an explicit column list with one VALUES row.
fn insert_set(tokens: &mut Vec<Token>) -> Result<()> {
    let mut start = 1;
    for keyword in ["LOW_PRIORITY", "DELAYED", "HIGH_PRIORITY", "IGNORE", "INTO"] {
        if tokens.get(start).is_some_and(|t| word(t) == keyword) {
            start += 1;
        }
    }
    start += 1;
    if tokens.get(start) == Some(&Token::Period) {
        start += 2;
    }
    if !tokens.get(start).is_some_and(|t| word(t) == "SET") {
        return Ok(());
    }
    let err = "1064 42000 Invalid INSERT SET assignment";
    let mut columns = vec![Token::LParen];
    let mut values = vec![Token::LParen];
    let mut i = start + 1;
    loop {
        let [column @ Token::Word(_), Token::Eq, ..] = &tokens[i..] else {
            return Err(err.into());
        };
        columns.push(column.clone());
        i += 2;
        let from = i;
        while i < tokens.len() {
            if tokens[i] == Token::LParen {
                i = closing(tokens, i)? + 1;
            } else if tokens[i] == Token::Comma || matches!(word(&tokens[i]).as_str(), "ON" | "AS") {
                break;
            } else {
                i += 1;
            }
        }
        require(i > from, err)?;
        values.extend_from_slice(&tokens[from..i]);
        if tokens.get(i) != Some(&Token::Comma) {
            break;
        }
        columns.push(Token::Comma);
        values.push(Token::Comma);
        i += 1;
    }
    columns.extend([Token::RParen, Token::make_keyword("VALUES")]);
    values.push(Token::RParen);
    tokens.splice(start..i, columns.into_iter().chain(values));
    Ok(())
}

// sqlparser accepts only single field names as MySQL interval qualifiers.
// Temporarily carry the compound unit in a tuple with the original expression.
// The parser still handles the quantity and its placeholders. Remove the marker
// before binding so expression labels and stored SQL use the MySQL spelling.
fn compound_intervals(tokens: &mut Vec<Token>) -> Result<bool> {
    let mut changed = false;
    let mut i = 0;
    while i + 2 < tokens.len() {
        if !matches!(&tokens[i], Token::Word(w) if w.quote_style.is_none() && w.value.eq_ignore_ascii_case("interval")) {
            i += 1;
            continue;
        }
        let start = i+1;
        let mut end = start;
        if matches!(tokens[end], Token::Plus | Token::Minus) { end += 1; }
        if tokens[end] == Token::LParen {
            end = closing(tokens, end)?+1;
        } else {
            end += 1;
            while tokens.get(end) == Some(&Token::Period) && matches!(tokens.get(end+1), Some(Token::Word(_))) {
                end += 2;
            }
            if tokens.get(end) == Some(&Token::LParen) {
                end = closing(tokens, end)?+1;
            }
        }
        let Some(unit) = tokens.get(end).map(word) else { break };
        if temporal::compound(&unit) {
            tokens.splice(end..=end, [
                Token::Comma, Token::SingleQuotedString(format!("\0unit:{unit}")),
                Token::RParen, Token::make_keyword("DAY"),
            ]);
            tokens.insert(start, Token::LParen);
            changed = true;
        }
        i += 1;
    }
    Ok(changed)
}

fn restore_intervals(stmt: &mut Statement) {
    let _ = visit_expressions_mut(stmt, |e| {
        if let Expr::Interval(interval) = e {
            if let Expr::Tuple(items) = interval.value.as_mut() {
                if let [_, Expr::Value(Literal::SingleQuotedString(tag))] = items.as_slice() {
                    if let Some(unit) = tag.strip_prefix("\0unit:").filter(|u| temporal::compound(u)) {
                        interval.leading_field = Some(DateTimeField::Custom(Ident::new(unit)));
                        *interval.value = items.remove(0);
                    }
                }
            }
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
}

// Keep write bounds outside sqlparser's AST. UPDATE lacks these clauses and
// DELETE can otherwise normalize LIMIT ALL into an unrestricted write.
pub(crate) fn statement_tokens(mut tokens: Vec<Token>) -> Result<(Statement, WriteBounds)> {
    let mut bounds = WriteBounds::default();
    // MySQL permits alias.* in a DELETE target list.
    if matches!(tokens.as_slice(), [d, t, ..] if word(d) == "DELETE" && word(t) != "FROM") {
        let mut i = 1;
        while matches!(tokens.get(i), Some(Token::Word(_))) {
            i += 1;
            if matches!(tokens.get(i..i+2), Some([Token::Period, Token::Mul])) {
                tokens.drain(i..i+2);
            }
            if tokens.get(i) != Some(&Token::Comma) {
                break;
            }
            i += 1;
        }
    }
    // Normalize DELETE FROM a,b USING ... before authorization.
    if matches!(tokens.as_slice(), [d, f, ..] if word(d) == "DELETE" && word(f) == "FROM") {
        let mut i = 2;
        while matches!(tokens.get(i), Some(Token::Word(_))) {
            i += 1;
            if tokens.get(i).is_some_and(|t| word(t) == "USING") {
                tokens.remove(1);
                tokens[i - 1] = Token::make_keyword("FROM");
                break;
            }
            if tokens.get(i) != Some(&Token::Comma) {
                break;
            }
            i += 1;
        }
    }
    if tokens.first().is_some_and(|t| matches!(word(t).as_str(), "INSERT" | "REPLACE")) {
        insert_set(&mut tokens)?;
    }
    if tokens.first().is_some_and(|t| matches!(word(t).as_str(), "UPDATE" | "DELETE")) {
        // Normalize comma-separated write sources into explicit cross joins.
        // Skip nested expressions and stop at the assignment or predicate.
        let mut sources = word(&tokens[0]) == "UPDATE";
        let mut delete_target = !sources && tokens.get(1).is_some_and(|t| word(t) != "FROM");
        let mut order = None;
        let mut i = 1;
        while i < tokens.len() {
            if tokens[i] == Token::LParen {
                i = closing(&tokens, i)? + 1;
                continue;
            }
            if tokens[i - 1] != Token::Period {
                if delete_target && word(&tokens[i]) == "FROM" {
                    sources = true;
                    delete_target = false;
                }
                if matches!(word(&tokens[i]).as_str(), "SET" | "WHERE" | "ORDER" | "LIMIT") {
                    sources = false;
                }
                if sources && tokens[i] == Token::Comma {
                    tokens.splice(i..i+1, [Token::make_keyword("CROSS"), Token::make_keyword("JOIN")]);
                    i += 2;
                    continue;
                }
                if word(&tokens[i]) == "LIMIT" {
                    let err = "1064 42000 Invalid write LIMIT";
                    let [limit] = &tokens[i + 1..] else { return Err(err.into()) };
                    require(
                        matches!(limit, Token::Number(n, false) if n.parse::<u64>().is_ok())
                            || matches!(limit, Token::Placeholder(p) if p == "?"),
                        err,
                    )?;
                    bounds.limit = Some(limit.clone());
                    tokens.truncate(i);
                    break;
                }
                if word(&tokens[i]) == "ORDER" && tokens.get(i + 1).is_some_and(|t| word(t) == "BY") {
                    require(order.is_none(), "1064 42000 Duplicate ORDER BY")?;
                    order = Some(i);
                }
            }
            i += 1;
        }
        if let Some(start) = order {
            let mut parser = Parser::new(&MySqlDialect {}).with_tokens(tokens[start + 2..].to_vec());
            loop {
                let key = parser.parse_order_by_expr().map_err(|e| format!("1064 42000 {e}"))?;
                require(key.nulls_first.is_none(), "1064 42000 Invalid write ordering")?;
                bounds.order.push(key);
                if !parser.consume_token(&Token::Comma) {
                    break;
                }
            }
            require(parser.peek_token().token == Token::EOF, "1064 42000 Invalid write ordering")?;
            tokens.truncate(start);
        }
    }
    if tokens.iter().any(|t| matches!(t,Token::Word(w) if w.value.eq_ignore_ascii_case("ROLLUP"))) {
        // The MySQL dialect in sqlparser lacks WITH ROLLUP. Wrap only the
        // matching GROUP BY list, including inside derived queries and views.
        let mut depth = 0usize;
        let mut groups = BTreeMap::new();
        let mut i = 0;
        while i + 1 < tokens.len() {
            match tokens[i] {
                Token::LParen => depth += 1,
                Token::RParen => {
                    groups.remove(&depth);
                    depth = depth.saturating_sub(1);
                }
                _ if word(&tokens[i]) == "GROUP" && word(&tokens[i+1]) == "BY" => {
                    groups.insert(depth, i+2);
                }
                _ if word(&tokens[i]) == "WITH" && word(&tokens[i+1]) == "ROLLUP" => {
                    let start = groups.remove(&depth).ok_or("1064 42000 Missing GROUP BY")?;
                    tokens.splice(i..i+2, [Token::RParen]);
                    tokens.splice(start..start, [Token::make_keyword("ROLLUP"), Token::LParen]);
                    i += 2;
                }
                _ => {}
            }
            i += 1;
        }
    }
    let compounds = compound_intervals(&mut tokens)?;
    let mut parsed = Parser::new(&MySqlDialect {})
        .with_tokens(tokens)
        .parse_statements()
        .map_err(|e| format!("1064 42000 {e}"))?;
    require(parsed.len() == 1, "expected one statement")?;
    let mut stmt = parsed.pop().unwrap();
    if compounds { restore_intervals(&mut stmt); }
    Ok((stmt, bounds))
}

pub(crate) fn parse(sql: &str) -> Result<Vec<program::Command>> {
    let upper = sql.to_ascii_uppercase();
    if ![
        "USER",
        "ROLE",
        "GRANT",
        "REVOKE",
        "PRIVILEGES",
        "INNODB_LOCK_WAIT_TIMEOUT",
        "PERSIST",
        "SET ",
        "DELETE",
        "UPDATE",
        "LOCK TABLES",
        "ANALYZE",
        "MAX_EXECUTION_TIME",
        "GLOBAL",
        "STATUS",
        "PROCESSLIST",
        "SERIAL",
        "WARNINGS",
        "ERRORS",
        "PREPARE",
        "EXECUTE",
        "SET @",
        "PARTITION",
        "TRIGGER",
        "PROCEDURE",
        "FUNCTION",
        "COLLATE",
    ]
    .iter()
    .any(|k| upper.contains(k))
    {
        if let Ok(stmts) = Parser::parse_sql(&MySqlDialect {}, sql) {
            return Ok(stmts
                .into_iter()
                .map(|s| program::Command::Sql(s, Options::default()))
                .collect());
        }
    }
    let spaced;
    let sql = if sql.contains('@') {
        spaced = admin::separate_host(sql);
        &spaced
    } else {
        sql
    };
    let mut tokens = Tokenizer::new(&MySqlDialect {}, sql)
        .tokenize()
        .map_err(|e| e.to_string())?;
    for token in &mut tokens {
        match token {
            Token::Overlap => *token = Token::make_keyword("AND"),
            Token::ExclamationMark => *token = Token::make_keyword("NOT"),
            _ => {}
        }
    }
    tokens.retain(|t| !matches!(t, Token::Whitespace(_)));
    let mut start = 0;
    let mut parts = vec![];
    let mut block = false;
    for (i, t) in tokens.iter().enumerate() {
        if i >= start + 2
            && word(&tokens[start]) == "CREATE"
            && word(&tokens[start + 1]) == "PROCEDURE"
        {
            if word(t) == "BEGIN" {
                block = true
            }
            if word(t) == "END"
                && tokens[i - 1] == Token::SemiColon
                && !tokens
                    .get(i + 1)
                    .is_some_and(|t| matches!(word(t).as_str(), "IF" | "WHILE" | "LOOP" | "REPEAT"))
            {
                block = false
            }
        }
        if *t == Token::SemiColon && !block {
            parts.push(&tokens[start..i]);
            start = i + 1;
        }
    }
    parts.push(&tokens[start..]);
    parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .map(|t| {
            if admin::handles(t) {
                return Ok(program::Command::Admin(t.to_vec()));
            }
            if word(&t[0]) == "SHOW" {
                let (count, tail) = match &t[1..] {
                    [c, Token::LParen, Token::Mul, Token::RParen, rest @ ..]
                        if word(c) == "COUNT" =>
                    {
                        (true, rest)
                    }
                    rest => (false, rest),
                };
                if let [kind, opts @ ..] = tail {
                    if matches!(word(kind).as_str(), "WARNINGS" | "ERRORS") {
                        let num = |n: &Token| {
                            n.to_string()
                                .parse::<usize>()
                                .map_err(|_| "1064 42000 Invalid LIMIT")
                        };
                        let (offset, limit) = match opts {
                            [] => (0, usize::MAX),
                            [l, n] if !count && word(l) == "LIMIT" => (0, num(n)?),
                            [l, m, Token::Comma, n] if !count && word(l) == "LIMIT" => {
                                (num(m)?, num(n)?)
                            }
                            _ => return Err("1064 42000 Invalid diagnostic options".into()),
                        };
                        return Ok(program::Command::Warnings(diagnostics::Report {
                            errors_only: word(kind) == "ERRORS",
                            count,
                            offset,
                            limit,
                        }));
                    }
                }
            }
            if let Some(c) = prepared::parse(t)? {
                return Ok(program::Command::Control(c));
            }
            match program::parse(t)? {
                Some(c) => Ok(c),
                None => extended(t).map(|(s, o)| program::Command::Sql(s, o)),
            }
        })
        .collect()
}

pub(crate) fn comma_bounds(sql: &str) -> Result<bool> {
    let tokens = Tokenizer::new(&MySqlDialect {}, sql)
        .tokenize()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|t| !matches!(t, Token::Whitespace(_) | Token::SemiColon))
        .collect::<Vec<_>>();
    Ok(
        matches!(tokens.as_slice(),[..,limit,Token::Placeholder(_),Token::Comma,Token::Placeholder(_)] if word(limit)=="LIMIT"),
    )
}
