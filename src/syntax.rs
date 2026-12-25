// sqlparser's MySQL grammar omits index prefixes, expression indexes,
// INVISIBLE columns and ROW_FORMAT. Keep those attributes alongside the AST.
mod labels;
use super::*;
use sqlparser::tokenizer::{Token, Tokenizer};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Default)]
pub(crate) struct Options {
    pub labels: Vec<(usize, String)>,
    #[cfg(not(target_arch = "wasm32"))]
    pub load_warnings: Vec<(usize, bool)>,
    pub view_definer: Option<admin::Account>,
    pub view_invoker: Option<bool>,
    pub alter_view: bool,
    pub view_check: admin::views::CheckOption,
    pub consistent_snapshot: bool,
    pub binary_fields: Vec<String>,
    pub partition: Vec<Token>,
    pub no_default: BTreeSet<String>,
    pub remove_partition: bool,
    pub charset: Option<String>,
    pub collation: Option<String>,
    pub drop_indexes: Vec<String>,
    pub rename_indexes: Vec<(String, Ident)>,
    pub copy_algorithm: bool,
    pub visibility: Vec<(String, bool)>,
    pub hidden_indexes: BTreeSet<String>,
    pub auto_indexes: BTreeSet<String>,
    pub foreign_index_names: std::collections::VecDeque<Option<String>>,
    pub drop_constraints: Vec<(String, String)>,
    pub enforcement: Vec<(String, String, bool)>,
    pub check_flags: std::collections::VecDeque<(bool, bool)>,
    pub disabled_checks: BTreeSet<String>,
    pub no_copy: bool,
    pub lock_none: bool,
    pub spatial: bool,
    pub compact: bool,
    pub row_format: Option<String>,
    pub relaxed: bool,
    pub column_visibility: BTreeMap<String, bool>,
    pub invisible: BTreeSet<String>,
    pub prefixes: BTreeMap<(String, String), u64>,
    pub expressions: Vec<Expr>,
    pub original: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    pub binlog_ddl: Option<String>,
    pub schema_alter: bool,
    pub schema_show: bool,
    pub schema_charset: Option<String>,
    pub schema_collation: Option<String>,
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
pub(crate) fn item(tokens: &[Token], opts: &mut Options, out: &mut Vec<Token>) -> Result<()> {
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
        if tokens.len() > 2
            && matches!(
                word(tokens.last().unwrap()).as_str(),
                "INVISIBLE" | "VISIBLE"
            )
        {
            if word(tokens.last().unwrap()) == "INVISIBLE" {
                opts.invisible.insert(ident(first)?);
            }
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

fn schema_options(tokens: &[Token], opts: &mut Options) -> Result<()> {
    let mut i = 0;
    while i < tokens.len() {
        if word(&tokens[i]) == "DEFAULT" {
            i += 1;
            require(i < tokens.len(), "1064 42000 missing schema option")?;
        }
        let (kind, step) = if word(&tokens[i]) == "CHARACTER"
            && tokens.get(i + 1).is_some_and(|t| word(t) == "SET")
        {
            ("CHARSET", 2)
        } else if word(&tokens[i]) == "CHARSET" {
            ("CHARSET", 1)
        } else if word(&tokens[i]) == "COLLATE" {
            ("COLLATE", 1)
        } else {
            return Err("1064 42000 unsupported schema option".into());
        };
        i += step;
        if tokens.get(i) == Some(&Token::Eq) {
            i += 1;
        }
        let value = tokens
            .get(i)
            .ok_or("1064 42000 missing schema option value")?;
        let value = match value {
            Token::Word(w) => w.value.clone(),
            _ => return Err("1064 42000 invalid schema option value".into()),
        };
        if kind == "CHARSET" {
            opts.schema_charset = Some(value);
        } else {
            opts.schema_collation = Some(value);
        }
        i += 1;
    }
    Ok(())
}
// Project SHOW labels before filtering so WHERE can use names like
// Charset and Maxlen. Keep user input tokenized, including quoted strings.
fn show_charsets(tail: &[Token], collations: bool) -> Result<(Statement, Options)> {
    let (projection, first) = if collations {
        ("COLLATION_NAME AS Collation, CHARACTER_SET_NAME AS Charset, ID AS Id, IS_DEFAULT AS `Default`, IS_COMPILED AS Compiled, SORTLEN AS Sortlen, PAD_ATTRIBUTE AS Pad_attribute FROM information_schema.COLLATIONS", "Collation")
    } else {
        ("CHARACTER_SET_NAME AS Charset, DESCRIPTION AS Description, DEFAULT_COLLATE_NAME AS `Default collation`, MAXLEN AS Maxlen FROM information_schema.CHARACTER_SETS", "Charset")
    };
    let mut query = format!("SELECT * FROM (SELECT {projection}) AS charset_catalog");
    match tail {
        [] => (),
        [op, Token::SingleQuotedString(_) | Token::DoubleQuotedString(_)] if word(op) == "LIKE" => {
            query.push_str(&format!(" WHERE {first}"))
        }
        [op, ..] if word(op) == "WHERE" => (),
        _ => return Err("invalid SHOW filter".into()),
    }
    let mut tokens = Tokenizer::new(&MySqlDialect {}, &query)
        .tokenize()
        .map_err(|e| e.to_string())?;
    tokens.extend_from_slice(tail);
    tokens.extend([
        Token::make_keyword("ORDER"),
        Token::make_keyword("BY"),
        Token::make_keyword(first),
    ]);
    tokens.retain(|t| !matches!(t, Token::Whitespace(_)));
    extended(&tokens)
}

fn extended(tokens: &[Token]) -> Result<(Statement, Options)> {
    if tokens.len() > 3
        && word(&tokens[0]) == "CREATE"
        && matches!(word(&tokens[1]).as_str(), "SCHEMA" | "DATABASE")
    {
        let mut at = 2;
        let optional = tokens.get(at).is_some_and(|t| word(t) == "IF")
            && tokens.get(at + 1).is_some_and(|t| word(t) == "NOT")
            && tokens.get(at + 2).is_some_and(|t| word(t) == "EXISTS");
        if optional {
            at += 3;
        }
        if at + 1 < tokens.len() {
            let mut opts = Options::default();
            schema_options(&tokens[at + 1..], &mut opts)?;
            let normalized = if optional {
                vec![
                    Token::make_keyword("CREATE"),
                    Token::make_keyword("DATABASE"),
                    Token::make_keyword("IF"),
                    Token::make_keyword("NOT"),
                    Token::make_keyword("EXISTS"),
                    tokens[at].clone(),
                ]
            } else {
                vec![
                    Token::make_keyword("CREATE"),
                    Token::make_keyword("DATABASE"),
                    tokens[at].clone(),
                ]
            };
            let (stmt, _) = extended(&normalized)?;
            return Ok((stmt, opts));
        }
    }
    if tokens.len() >= 3
        && word(&tokens[0]) == "ALTER"
        && matches!(word(&tokens[1]).as_str(), "SCHEMA" | "DATABASE")
    {
        let mut opts = Options {
            schema_alter: true,
            ..Options::default()
        };
        schema_options(&tokens[3..], &mut opts)?;
        require(
            opts.schema_charset.is_some() || opts.schema_collation.is_some(),
            "1064 42000 expected schema default option",
        )?;
        let normalized = [
            Token::make_keyword("CREATE"),
            Token::make_keyword("DATABASE"),
            Token::make_keyword("IF"),
            Token::make_keyword("NOT"),
            Token::make_keyword("EXISTS"),
            tokens[2].clone(),
        ];
        let (stmt, _) = extended(&normalized)?;
        return Ok((stmt, opts));
    }
    if tokens.len() == 4
        && word(&tokens[0]) == "SHOW"
        && word(&tokens[1]) == "CREATE"
        && matches!(word(&tokens[2]).as_str(), "SCHEMA" | "DATABASE")
    {
        let normalized = [
            Token::make_keyword("SHOW"),
            Token::make_keyword("CREATE"),
            Token::make_keyword("TABLE"),
            tokens[3].clone(),
        ];
        let (stmt, mut opts) = extended(&normalized)?;
        opts.schema_show = true;
        return Ok((stmt, opts));
    }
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
    // sqlparser accepts the standard SET SESSION CHARACTERISTICS form.
    // Normalize MySQL's session spelling and preserve one-shot SET TRANSACTION.
    if let [set, scope, tx, rest @ ..] = tokens {
        if word(set) == "SET" && word(scope) == "SESSION" && word(tx) == "TRANSACTION" {
            let mut sql = vec![set.clone(), Token::make_keyword("TRANSACTION")];
            sql.extend_from_slice(rest);
            let (mut stmt, opts) = extended(&sql)?;
            let Statement::SetTransaction { session, .. } = &mut stmt else {
                return Err("1064 42000 Invalid transaction characteristics".into());
            };
            *session = true;
            return Ok((stmt, opts));
        }
    }
    if let [start, tx, tail @ ..] = tokens {
        if word(start) == "START"
            && word(tx) == "TRANSACTION"
            && tail.iter().any(|t| word(t) == "CONSISTENT")
        {
            let mut sql = vec![start.clone(), tx.clone()];
            let mut snapshot = false;
            for part in tail.split(|t| *t == Token::Comma) {
                if matches!(part,[a,b,c] if [a,b,c].map(word)==["WITH","CONSISTENT","SNAPSHOT"]) {
                    require(!snapshot, "1064 42000 Duplicate snapshot")?;
                    snapshot = true;
                } else {
                    require(
                        matches!(part,[a,b] if word(a)=="READ" && matches!(word(b).as_str(),"ONLY"|"WRITE")),
                        "1064 42000 Invalid transaction mode",
                    )?;
                    if sql.len() > 2 {
                        sql.push(Token::Comma);
                    }
                    sql.extend_from_slice(part);
                }
            }
            let (stmt, mut opts) = extended(&sql)?;
            opts.consistent_snapshot = snapshot;
            return Ok((stmt, opts));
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
                online::foreign_index(&mut element, &mut opts)?;
                online::check_options(&mut element, &mut opts)?;
                let element = online::index_visibility(&element, &mut opts)?;
                item(element, &mut opts, &mut part)?;
                preserve |= part.is_empty();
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
                let format = word(tail.first().ok_or("missing row format")?);
                opts.row_format = Some(format.clone());
                opts.compact = match format.as_str() {
                    "COMPACT" | "REDUNDANT" => true,
                    "DYNAMIC" | "COMPRESSED" | "DEFAULT" => false,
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
    // sqlparser only recognizes inherited names with NoKeyword. Some legal
    // MySQL identifiers (e.g. DATA) are keywords in other SQL dialects.
    if cleaned
        .iter()
        .any(|t| matches!(t,Token::Word(w) if w.keyword==sqlparser::keywords::Keyword::WINDOW))
    {
        let names: BTreeSet<_> = cleaned
            .windows(4)
            .filter_map(|part| {
                if (word(&part[0]) == "WINDOW" || part[0] == Token::Comma)
                    && word(&part[2]) == "AS"
                    && part[3] == Token::LParen
                {
                    return ident(&part[1]).ok().map(|n| n.to_lowercase());
                }
                None
            })
            .collect();
        for i in 2..cleaned.len().saturating_sub(1) {
            if cleaned[i - 1] == Token::LParen
                && matches!(word(&cleaned[i - 2]).as_str(), "OVER" | "AS")
                && (cleaned[i + 1] == Token::RParen
                    || matches!(
                        word(&cleaned[i + 1]).as_str(),
                        "PARTITION" | "ORDER" | "ROWS" | "RANGE" | "GROUPS"
                    ))
            {
                if let Token::Word(w) = &mut cleaned[i] {
                    if names.contains(&w.value.to_lowercase()) {
                        w.keyword = sqlparser::keywords::Keyword::NoKeyword;
                    }
                }
            }
        }
    }
    let mut parsed = Parser::new(&MySqlDialect {})
        .with_tokens(cleaned)
        .parse_statements()
        .map_err(|e| format!("1064 42000 {e}"))?;
    require(parsed.len() == 1, "expected one statement")?;
    Ok((parsed.pop().unwrap(), opts))
}

// Strip MySQL-specific security clauses only for view definitions. Program
// definitions have their own parser and keep the original token sequence.
fn view_definition(t: &[Token]) -> Result<Option<program::Command>> {
    let alter = match t.first().map(word).as_deref() {
        Some("ALTER") => true,
        Some("CREATE") => false,
        _ => return Ok(None),
    };
    let start = if !alter && t.len() > 2 && word(&t[1]) == "OR" && word(&t[2]) == "REPLACE" {
        3
    } else {
        1
    };
    let mut tail = &t[start..];
    let mut definer = None;
    if let [d, Token::Eq, rest @ ..] = tail {
        if word(d) == "DEFINER" {
            let (account, rest) = admin::account(rest)?;
            definer = Some(account);
            tail = rest;
        }
    }
    let mut invoker = None;
    if let [sql, security, mode, rest @ ..] = tail {
        if word(sql) == "SQL" && word(security) == "SECURITY" {
            require(
                matches!(word(mode).as_str(), "DEFINER" | "INVOKER"),
                "1064 42000 Invalid SQL SECURITY",
            )?;
            invoker = Some(word(mode) == "INVOKER");
            tail = rest;
        }
    }
    if tail.first().is_none_or(|token| word(token) != "VIEW") {
        return Ok(None);
    }
    let mut normalized = if alter {
        ["CREATE", "OR", "REPLACE"]
            .map(Token::make_keyword)
            .to_vec()
    } else {
        t[..start].to_vec()
    };
    use admin::views::CheckOption;
    let check = match tail {
        [body @ .., w, mode, c, o]
            if word(w) == "WITH" && word(c) == "CHECK" && word(o) == "OPTION" =>
        {
            tail = body;
            match word(mode).as_str() {
                "LOCAL" => CheckOption::Local,
                "CASCADED" => CheckOption::Cascaded,
                _ => return Err("1064 42000 Invalid view check option".into()),
            }
        }
        [body @ .., w, c, o] if word(w) == "WITH" && word(c) == "CHECK" && word(o) == "OPTION" => {
            tail = body;
            CheckOption::Cascaded
        }
        _ => CheckOption::None,
    };
    normalized.extend_from_slice(tail);
    let (stmt, mut opts) = extended(&normalized)?;
    opts.alter_view = alter;
    opts.view_check = check;
    opts.view_definer = definer;
    opts.view_invoker = invoker;
    Ok(Some(program::Command::Sql(stmt, opts)))
}

pub(crate) fn parse(sql: &str) -> Result<Vec<program::Command>> {
    let mut commands = parse_commands(sql)?;
    labels::capture(sql, &mut commands);
    Ok(commands)
}

fn parse_commands(sql: &str) -> Result<Vec<program::Command>> {
    let upper = sql.to_ascii_uppercase();
    if ![
        "USER",
        "PASSWORD",
        "ROLE",
        "GRANT",
        "REVOKE",
        "PRIVILEGES",
        "TRANSACTION",
        "INNODB_LOCK_WAIT_TIMEOUT",
        "GTID_NEXT",
        "SQL_LOG_BIN",
        "FOREIGN_KEY_CHECKS",
        "UNIQUE_CHECKS",
        "GTID_PURGED",
        "DEFAULT_WEEK_FORMAT",
        "MAX_EXECUTION_TIME",
        "PERSIST",
        "GLOBAL",
        "STATUS",
        "PROCESSLIST",
        "ROW_FORMAT",
        "VISIBLE",
        "ENFORCED",
        "ALTER TABLE",
        "CONSTRAINT",
        "CHECK (",
        "CHECK(",
        "SCHEMA",
        "DATABASE",
        "CHARACTER",
        "CHARSET",
        "COLLATE",
        "SERIAL",
        "DIAGNOSTICS",
        "SIGNAL",
        "EVENT",
        "WARNINGS",
        "ERRORS",
        "PREPARE",
        "EXECUTE",
        "SET @",
        "PARTITION",
        "TRIGGER",
        "VIEW",
        "PROCEDURE",
        "FUNCTION",
        "COLLATION",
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
    let parts = statement_ranges(&tokens);
    #[cfg(not(target_arch = "wasm32"))]
    let sources = std::cell::OnceCell::new();
    parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .enumerate()
        .map(|(_index, range)| {
            let start = range.start;
            let t = &mut tokens[range];
            if t.len() >= 2 {
                match (word(&t[0]).as_str(), word(&t[1]).as_str()) {
                    ("SET", "PASSWORD") => {
                        return admin::expiration::set_password(t).map(program::Command::Admin);
                    }
                    ("SET", "TRANSACTION") => t[1] = Token::make_keyword("TRANSACTION"),
                    ("CREATE" | "DROP" | "ALTER", "SCHEMA") => {
                        t[1] = Token::make_keyword("DATABASE")
                    }
                    ("SHOW", "SCHEMAS") => t[1] = Token::make_keyword("DATABASES"),
                    ("SHOW", "CREATE") if t.get(2).is_some_and(|k| word(k) == "SCHEMA") => {
                        t[2] = Token::make_keyword("DATABASE")
                    }
                    _ => {}
                }
            }
            let t = &*t;
            if matches!(word(&t[0]).as_str(), "GET" | "SIGNAL" | "RESIGNAL") {
                return Ok(program::Command::Diagnostic(t.to_vec()));
            }
            if upper.contains("EVENT") {
                if let Some(cmd) = events::parse(t, sql, start)? {
                    return Ok(cmd);
                }
            }
            if admin::handles(t) {
                return Ok(program::Command::Admin(t.to_vec()));
            }
            if word(&t[0]) == "SHOW" {
                let catalog = match &t[1..] {
                    [k, tail @ ..] if word(k) == "COLLATION" => Some((tail, true)),
                    [k, tail @ ..] if word(k) == "CHARSET" => Some((tail, false)),
                    [k, set, tail @ ..] if word(k) == "CHARACTER" && word(set) == "SET" => {
                        Some((tail, false))
                    }
                    _ => None,
                };
                if let Some((tail, collations)) = catalog {
                    return show_charsets(tail, collations)
                        .map(|(s, o)| program::Command::Sql(s, o));
                }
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
            if let Some(c) = view_definition(t)? {
                return Ok(c);
            }
            match program::parse(t)? {
                Some(c) => {
                    #[cfg(not(target_arch = "wasm32"))]
                    let c = {
                        use program::Definition::*;
                        let mut definition = c;
                        // Keep the original quoting and compound statement boundaries.
                        let source = || {
                            sources
                                .get_or_init(|| split_batch(sql))
                                .get(_index)
                                .map(|s| std::rc::Rc::<str>::from(s.as_str()))
                        };
                        match &mut definition {
                            Define(_, p) => p.security.source = source(),
                            Function(_, _, _, s) => s.source = source(),
                            Trigger(_, t, _) => t.source = source(),
                            _ => {}
                        }
                        definition
                    };
                    Ok(program::Command::Program(
                        c,
                        #[cfg(not(target_arch = "wasm32"))]
                        None,
                    ))
                }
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

fn statement_ranges(tokens: &[Token]) -> Vec<std::ops::Range<usize>> {
    let mut start = 0;
    let mut parts = vec![];
    let mut depth = 0;
    for (i, t) in tokens.iter().enumerate() {
        if depth > 0 && word(t) == "BEGIN" {
            depth += 1;
        } else if depth == 0
            && word(t) == "BEGIN"
            && i >= start + 2
            && matches!(word(&tokens[start]).as_str(), "CREATE" | "ALTER")
        {
            let create = word(&tokens[start]) == "CREATE";
            let compound = match word(&tokens[start + 1]).as_str() {
                "TRIGGER" | "PROCEDURE" => create,
                "EVENT" => word(&tokens[i - 1]) == "DO",
                "DEFINER" if tokens[start + 2] == Token::Eq && i > start + 2 => {
                    admin::account(&tokens[start + 3..i]).is_ok_and(|(_, rest)| {
                        rest.first().is_some_and(|kind| match word(kind).as_str() {
                            "TRIGGER" | "PROCEDURE" => create,
                            "EVENT" => word(&tokens[i - 1]) == "DO",
                            _ => false,
                        })
                    })
                }
                _ => false,
            };
            depth = usize::from(compound);
        } else if depth > 0
            && word(t) == "END"
            && (tokens[i - 1] == Token::SemiColon || word(&tokens[i - 1]) == "BEGIN")
            && !tokens.get(i + 1).is_some_and(|next| {
                matches!(word(next).as_str(), "IF" | "WHILE" | "REPEAT" | "LOOP")
            })
        {
            depth -= 1;
        }
        if *t == Token::SemiColon && depth == 0 {
            parts.push(start..i);
            start = i + 1;
        }
    }
    parts.push(start..tokens.len());
    parts
}

/// Preserve original spelling, quoting and comments for the wire command parser.
pub fn split_batch(sql: &str) -> Vec<String> {
    // Match parse() for account names such as 'user'@'host'.
    let spaced;
    let sql = if sql.contains('@') {
        spaced = admin::separate_host(sql);
        &spaced
    } else {
        sql
    };
    let Ok(mut located) = Tokenizer::new(&MySqlDialect {}, sql).tokenize_with_location() else {
        return vec![sql.to_owned()];
    };
    located.retain(|t| !matches!(t.token, Token::Whitespace(_)));
    let (tokens, starts): (Vec<_>, Vec<_>) =
        located.into_iter().map(|t| (t.token, t.span.start)).unzip();
    let mut chars = sql.char_indices().peekable();
    let (mut line, mut column) = (1, 1);
    let mut start = 0;
    let mut out = vec![];
    for range in statement_ranges(&tokens) {
        let end = if let Some(pos) = starts.get(range.end) {
            while (line, column) < (pos.line, pos.column) {
                match chars.next() {
                    Some((_, '\n')) => {
                        line += 1;
                        column = 1;
                    }
                    Some(_) => column += 1,
                    None => return vec![sql.to_owned()],
                }
            }
            let Some(&(offset, ';')) = chars.peek() else {
                return vec![sql.to_owned()];
            };
            offset
        } else {
            sql.len()
        };
        if !range.is_empty() {
            out.push(sql[start..end].to_owned());
        }
        start = end + 1;
    }
    out
}

// Preserve literal spelling and quoting while excluding comments (including
// MySQL executable comments) and trailing delimiters from query events.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn ddl_text(sql: &str) -> Option<String> {
    let tokens = Tokenizer::new(&MySqlDialect {}, sql)
        .tokenize_with_location()
        .ok()?;
    let mut out = String::new();
    let mut chars = sql.chars();
    let (mut line, mut column) = (1, 1);
    // The caller already checked that this is one parsed command. Keep
    // delimiters inside BEGIN ... END, including directly before END.
    let last = tokens
        .iter()
        .rposition(|t| !matches!(t.token, Token::Whitespace(_) | Token::SemiColon))?;
    let mut after_at = false;
    for located in tokens.into_iter().take(last + 1) {
        let skip = matches!(located.token, Token::Whitespace(_));
        // separate_host inserts a space for sqlparser. MySQL requires the
        // quoted host immediately after @. Never rewrite a quoted literal.
        if !skip {
            after_at = matches!(located.token, Token::AtSign);
        }
        if skip && !after_at && !out.ends_with(' ') {
            out.push(' ');
        }
        let end = located.span.end;
        while (line, column) < (end.line, end.column) {
            let ch = chars.next()?;
            if !skip {
                out.push(ch);
            }
            if ch == '\n' {
                line += 1;
                column = 1;
            } else {
                column += 1;
            }
        }
    }
    Some(out.trim().to_owned())
}
