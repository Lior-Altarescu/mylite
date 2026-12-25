// The SQL formatter normalizes whitespace and quotes. MySQL uses the original
// spelling of a select expression as its result label. Top-level labels
// stay separate from aliases. Nested sources also need names for lookup.
use super::*;
use sqlparser::tokenizer::TokenWithSpan;
use std::ops::ControlFlow;

fn needs_label(item: &SelectItem) -> bool {
    matches!(item, SelectItem::UnnamedExpr(e)
        if !matches!(e, Expr::Identifier(_) | Expr::CompoundIdentifier(_)))
}

// A set operation inherits its output names from its leftmost SELECT.
fn first_select(mut body: &SetExpr) -> Option<&Select> {
    loop {
        body = match body {
            SetExpr::Select(s) => return Some(s),
            SetExpr::Query(q) => &q.body,
            SetExpr::SetOperation { left, .. } => left,
            _ => return None,
        };
    }
}

pub(super) fn capture(sql: &str, commands: &mut [program::Command]) {
    // Nested output names are real column identifiers in the outer scope.
    // Use parser locations in the original batch, before splitting statements.
    let mut nested = NestedSources { sql, tokens: None };
    for command in commands.iter_mut() {
        if let program::Command::Sql(Statement::Query(q), _) = command {
            let _ = VisitMut::visit(q, &mut nested);
        }
    }
    let projection = |cmd: &program::Command| match cmd {
        program::Command::Sql(Statement::Query(q), _) => {
            first_select(&q.body).is_some_and(|s| s.projection.iter().any(needs_label))
        }
        _ => false,
    };
    if !commands.iter().any(projection) {
        return;
    }
    if let [command] = commands {
        capture_one(sql, command);
    } else {
        let parts = split_batch(sql);
        if parts.len() == commands.len() {
            for (part, command) in parts.iter().zip(commands) {
                capture_one(part, command);
            }
        }
    }
}

fn capture_one(sql: &str, command: &mut program::Command) {
    let program::Command::Sql(Statement::Query(q), options) = command else {
        return;
    };
    let Some(s) = first_select(&q.body) else {
        return;
    };
    let Ok(tokens) = Tokenizer::new(&MySqlDialect {}, sql).tokenize_with_location() else {
        return;
    };
    let Some(parts) = expressions(sql, &tokens) else {
        return;
    };
    options.labels = labels(s, parts);
}

fn labels(s: &Select, parts: Vec<&str>) -> Vec<(usize, String)> {
    let mut result = Vec::new();
    if parts.len() != s.projection.len() {
        return result;
    }
    for (index, (item, source)) in s.projection.iter().zip(parts).enumerate() {
        if !needs_label(item) {
            continue;
        }
        let SelectItem::UnnamedExpr(expr) = item else {
            continue;
        };
        let mut inner = expr;
        while let Expr::Nested(e) = inner {
            inner = e;
        }
        let label = match inner {
            Expr::Value(Literal::SingleQuotedString(t) | Literal::DoubleQuotedString(t)) => {
                t.trim_start()
            }
            Expr::Value(Literal::Number(n, _)) => n,
            Expr::Identifier(_) | Expr::CompoundIdentifier(_) => continue,
            _ => source,
        };
        result.push((index, label.to_owned()));
    }
    result
}

struct NestedSources<'a> {
    sql: &'a str,
    tokens: Option<Vec<TokenWithSpan>>,
}

impl NestedSources<'_> {
    fn name_columns(&mut self, query: &mut Query) -> Option<()> {
        let mut body = query.body.as_mut();
        let select = loop {
            body = match body {
                SetExpr::Select(s) => break s,
                SetExpr::Query(q) => q.body.as_mut(),
                SetExpr::SetOperation { left, .. } => left.as_mut(),
                _ => return None,
            }
        };
        if !select.projection.iter().any(needs_label) {
            return None;
        }
        let start = select.select_token.0.span.start;
        if start.line == 0 {
            return None;
        }
        let tokens = self.tokens.get_or_insert_with(|| {
            Tokenizer::new(&MySqlDialect {}, self.sql)
                .tokenize_with_location()
                .unwrap_or_default()
        });
        let index = tokens.binary_search_by_key(&start, |t| t.span.start).ok()?;
        let parts = expressions(self.sql, &tokens[index..])?;
        for (index, name) in labels(select, parts) {
            let item = &mut select.projection[index];
            if let SelectItem::UnnamedExpr(expr) = item {
                if name != expr.to_string() {
                    *item = SelectItem::ExprWithAlias {
                        expr: expr.clone(),
                        alias: Ident::with_quote('`', name),
                    };
                }
            }
        }
        Some(())
    }
}

impl VisitorMut for NestedSources<'_> {
    type Break = ();
    fn pre_visit_query(&mut self, q: &mut Query) -> ControlFlow<()> {
        if let Some(with) = &mut q.with {
            for cte in &mut with.cte_tables {
                if cte.alias.columns.is_empty() {
                    self.name_columns(&mut cte.query);
                }
            }
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, table: &mut TableFactor) -> ControlFlow<()> {
        if let TableFactor::Derived {
            subquery,
            alias: Some(alias),
            ..
        } = table
        {
            if alias.columns.is_empty() {
                self.name_columns(subquery);
            }
        }
        ControlFlow::Continue(())
    }
}

fn expressions<'a>(sql: &'a str, tokens: &[TokenWithSpan]) -> Option<Vec<&'a str>> {
    let mut tokens = tokens
        .iter()
        .filter(|t| !matches!(t.token, Token::Whitespace(_) | Token::SemiColon))
        .peekable();
    // Skip leading parentheses and complete CTE definitions, including
    // subqueries in the CTE bodies. Their SELECT lists have separate names.
    loop {
        let token = &tokens.next()?.token;
        if *token == Token::LParen {
            continue;
        }
        match word(token).as_str() {
            "SELECT" => break,
            "WITH" => {
                let mut depth = 0usize;
                loop {
                    let next = &tokens.peek()?.token;
                    if depth == 0 && word(next) == "SELECT" {
                        break;
                    }
                    match tokens.next()?.token {
                        Token::LParen => depth += 1,
                        Token::RParen => depth = depth.checked_sub(1)?,
                        _ => {}
                    }
                }
            }
            _ => return None,
        }
    }
    if matches!(word(&tokens.peek()?.token).as_str(), "DISTINCT" | "ALL") {
        tokens.next();
    }
    let mut depth = 0usize;
    let mut spans = vec![];
    let mut start = None;
    let mut end = None;
    for t in tokens {
        if depth == 0 {
            if t.token == Token::RParen
                || matches!(
                    word(&t.token).as_str(),
                    "UNION"
                        | "INTERSECT"
                        | "EXCEPT"
                        | "FROM"
                        | "WHERE"
                        | "GROUP"
                        | "HAVING"
                        | "ORDER"
                        | "LIMIT"
                        | "INTO"
                        | "FOR"
                        | "WINDOW"
                )
            {
                break;
            }
            if t.token == Token::Comma {
                spans.push((start.take()?, end.take()?));
                continue;
            }
        }
        match t.token {
            Token::LParen => depth += 1,
            Token::RParen => depth = depth.checked_sub(1)?,
            _ => {}
        }
        start.get_or_insert(t.span.start);
        end = Some(t.span.end);
    }
    spans.push((start?, end?));
    // Tokenizer locations count Unicode characters, not byte offsets.
    let mut chars = sql.char_indices().peekable();
    let (mut line, mut column) = (1, 1);
    let mut offset = |pos: sqlparser::tokenizer::Location| {
        while (line, column) < (pos.line, pos.column) {
            if chars.next()?.1 == '\n' {
                line += 1;
                column = 1;
            } else {
                column += 1;
            }
        }
        Some(chars.peek().map_or(sql.len(), |c| c.0))
    };
    spans
        .into_iter()
        .map(|(a, b)| sql.get(offset(a)?..offset(b)?))
        .collect()
}
