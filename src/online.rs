// MySQL table options and online DDL modifiers not parsed by sqlparser 0.53.
use super::*;
use crate::syntax::{closing, ident, word, Options};
use sqlparser::tokenizer::Token;

fn control(part: &[Token]) -> Result<()> {
    let value = match part {
        [_, v] | [_, Token::Eq, v] => word(v),
        _ => return Err("invalid DDL control".into()),
    };
    let ok = match word(&part[0]).as_str() {
        "ALGORITHM" => matches!(value.as_str(), "DEFAULT" | "INPLACE" | "INSTANT" | "COPY"),
        "LOCK" => matches!(value.as_str(), "DEFAULT" | "SHARED" | "EXCLUSIVE" | "NONE"),
        _ => false,
    };
    require(ok, "unsupported online DDL control")
}

fn identifier(t: &Token) -> Result<Ident> {
    let Token::Word(w) = t else {
        return Err("expected identifier".into());
    };
    Ok(Ident {
        quote_style: w.quote_style,
        ..Ident::new(w.value.clone())
    })
}

// Remove only a trailing index option. A column may independently be INVISIBLE.
pub(crate) fn index_visibility<'a>(part: &'a [Token], opts: &mut Options) -> Result<&'a [Token]> {
    if part.len() < 4
        || !matches!(
            word(&part[0]).as_str(),
            "PRIMARY" | "UNIQUE" | "KEY" | "INDEX"
        )
        || !matches!(word(part.last().unwrap()).as_str(), "VISIBLE" | "INVISIBLE")
    {
        return Ok(part);
    }
    let open = part
        .iter()
        .position(|t| *t == Token::LParen)
        .ok_or("missing index fields")?;
    require(
        open > 0 && closing(part, open)? + 2 == part.len(),
        "invalid index option",
    )?;
    if word(part.last().unwrap()) == "INVISIBLE" {
        let name = if word(&part[0]) == "PRIMARY" {
            "primary".into()
        } else if matches!(word(&part[open - 1]).as_str(), "KEY" | "INDEX" | "UNIQUE") {
            ident(&part[open + 1])?
        } else {
            ident(&part[open - 1])?
        };
        opts.hidden_indexes.insert(name);
    }
    Ok(&part[..part.len() - 1])
}

// sqlparser does not expose the optional enforcement suffix. Keep one flag
// per CHECK, including those with no suffix, in declaration order.
pub(crate) fn check_options(tokens: &mut Vec<Token>, opts: &mut Options) -> Result<()> {
    let mut i = 0;
    while i + 1 < tokens.len() {
        if word(&tokens[i]) == "CHECK" && tokens[i + 1] == Token::LParen {
            i = closing(tokens, i + 1)? + 1;
            let suffix = &tokens[i..];
            let len = match suffix {
                [a, b, ..] if word(a) == "NOT" && word(b) == "ENFORCED" => 2,
                [a, ..] if word(a) == "ENFORCED" => 1,
                _ => 0,
            };
            let table_level = matches!(word(&tokens[0]).as_str(), "CHECK" | "CONSTRAINT");
            opts.check_flags.push_back((table_level, len != 2));
            tokens.drain(i..i + len);
        } else {
            i += 1
        }
    }
    Ok(())
}

// FOREIGN KEY may carry an index name independent of the constraint
// symbol. sqlparser expects the column list immediately after KEY.
pub(crate) fn foreign_index(part: &mut Vec<Token>, opts: &mut Options) -> Result<()> {
    let Some(at) = part
        .windows(2)
        .position(|pair| word(&pair[0]) == "FOREIGN" && word(&pair[1]) == "KEY")
    else {
        return Ok(());
    };
    let name = if part.get(at + 3) == Some(&Token::LParen)
        && matches!(part.get(at + 2), Some(Token::Word(_)))
    {
        Some(identifier(&part.remove(at + 2))?.value)
    } else {
        None
    };
    opts.foreign_index_names.push_back(name);
    Ok(())
}

// Each ADD group member follows the same normalization as a standalone
// ADD. Nested commas belong to type parameters, expressions or key lists.
fn add_element(part: &[Token], opts: &mut Options, cleaned: &mut Vec<Token>) -> Result<()> {
    let mut added = part.to_vec();
    foreign_index(&mut added, opts)?;
    check_options(&mut added, opts)?;
    let element = index_visibility(&added, opts)?;
    cleaned.push(Token::make_keyword("ADD"));
    let before = cleaned.len();
    let pos = match element {
        [.., t] if word(t) == "FIRST" => 1,
        [.., t, _] if word(t) == "AFTER" => 2,
        _ => 0,
    };
    let (definition, position) = element.split_at(element.len() - pos);
    syntax::item(definition, opts, cleaned)?;
    cleaned.extend_from_slice(position);
    require(
        cleaned.len() > before,
        "unsupported functional index in ALTER",
    )
}

fn empty_alter(name: &[Token]) -> Result<Statement> {
    Ok(Statement::AlterTable {
        name: ObjectName(
            name.iter()
                .step_by(2)
                .map(identifier)
                .collect::<Result<_>>()?,
        ),
        if_exists: false,
        only: false,
        operations: vec![],
        location: None,
        on_cluster: None,
    })
}

pub(crate) fn normalize(tokens: &mut Vec<Token>, opts: &mut Options) -> Result<Option<Statement>> {
    if tokens.len() < 4 {
        return Ok(None);
    }
    let first = word(&tokens[0]);
    if first == "CREATE"
        && word(&tokens[1]) == "TEMPORARY"
        && tokens
            .windows(2)
            .any(|w| word(&w[0]) == "PARTITION" && word(&w[1]) == "BY")
    {
        return Err("1562 HY000 temporary table partitioning unsupported".into());
    }
    if first == "ALTER" && word(&tokens[1]) == "TABLE" {
        let head = if tokens.get(3) == Some(&Token::Period) {
            5
        } else {
            3
        };
        require(tokens.len() > head, "missing ALTER operation")?;
        let mut cleaned = tokens[..head].to_vec();
        let mut start = head;
        let mut i = start;
        while i <= tokens.len() {
            if i < tokens.len() && tokens[i] == Token::LParen {
                i = closing(tokens, i)?;
            }
            if i == tokens.len() || tokens[i] == Token::Comma {
                let part = &tokens[start..i];
                require(!part.is_empty(), "empty ALTER operation")?;
                let kind = word(&part[0]);
                match kind.as_str() {
                    "ALGORITHM" | "LOCK" => {
                        control(part)?;
                        if kind == "ALGORITHM" {
                            let algorithm = word(part.last().unwrap());
                            opts.copy_algorithm = algorithm == "COPY";
                            opts.no_copy = matches!(algorithm.as_str(), "INSTANT" | "INPLACE");
                        } else {
                            opts.lock_none = word(part.last().unwrap()) == "NONE";
                        }
                    }
                    "DROP"
                        if part.len() == 3
                            && matches!(word(&part[1]).as_str(), "INDEX" | "KEY") =>
                    {
                        opts.drop_indexes.push(ident(&part[2])?);
                    }
                    "DROP"
                        if part.len() == 3
                            && matches!(word(&part[1]).as_str(), "CHECK" | "CONSTRAINT") =>
                    {
                        opts.drop_constraints
                            .push((word(&part[1]), ident(&part[2])?));
                    }
                    "ALTER"
                        if matches!(part.len(), 4 | 5)
                            && matches!(word(&part[1]).as_str(), "CHECK" | "CONSTRAINT")
                            && word(part.last().unwrap()) == "ENFORCED"
                            && (part.len() == 4 || word(&part[3]) == "NOT") =>
                    {
                        opts.enforcement
                            .push((word(&part[1]), ident(&part[2])?, part.len() == 4));
                    }
                    "DROP"
                        if part.len() == 4
                            && word(&part[1]) == "FOREIGN"
                            && word(&part[2]) == "KEY" =>
                    {
                        opts.drop_constraints
                            .push(("FOREIGN KEY".into(), ident(&part[3])?));
                    }
                    "RENAME"
                        if part.len() == 5
                            && matches!(word(&part[1]).as_str(), "KEY" | "INDEX")
                            && word(&part[3]) == "TO" =>
                    {
                        opts.rename_indexes
                            .push((ident(&part[2])?, identifier(&part[4])?));
                    }
                    "ALTER"
                        if part.len() == 4
                            && word(&part[1]) == "INDEX"
                            && matches!(word(&part[3]).as_str(), "VISIBLE" | "INVISIBLE") =>
                    {
                        opts.visibility
                            .push((ident(&part[2])?, word(&part[3]) == "VISIBLE"));
                    }
                    "ALTER"
                        if matches!(part.len(), 4 | 5)
                            && (part.len() == 4 || word(&part[1]) == "COLUMN")
                            && word(&part[part.len() - 2]) == "SET"
                            && matches!(
                                word(part.last().unwrap()).as_str(),
                                "VISIBLE" | "INVISIBLE"
                            ) =>
                    {
                        let column = ident(&part[part.len() - 3])?;
                        let visible = word(part.last().unwrap()) == "VISIBLE";
                        require(
                            opts.column_visibility.insert(column, visible).is_none(),
                            "1054 42S22 Unknown column",
                        )?;
                    }
                    "REMOVE" if part.len() == 2 && word(&part[1]) == "PARTITIONING" => {
                        opts.remove_partition = true
                    }
                    "PARTITION" if part.len() > 2 && word(&part[1]) == "BY" => {
                        opts.partition = part[2..].to_vec()
                    }
                    "DEFAULT" | "CHARACTER" | "CHARSET" | "COLLATE" => {
                        let mut p = if kind == "DEFAULT" { &part[1..] } else { part };
                        let ty = word(p.first().ok_or("missing table option")?);
                        p = match ty.as_str() {
                            "CHARACTER" if p.len() > 1 && word(&p[1]) == "SET" => &p[2..],
                            "CHARSET" | "COLLATE" => &p[1..],
                            _ => return Err("unknown table option".into()),
                        };
                        if p.first() == Some(&Token::Eq) {
                            p = &p[1..];
                        }
                        require(p.len() == 1, "invalid table option")?;
                        let name = ident(&p[0])?;
                        if ty == "COLLATE" {
                            opts.collation = Some(name)
                        } else {
                            opts.charset = Some(name)
                        }
                    }
                    _ => {
                        if cleaned.len() > head {
                            cleaned.push(Token::Comma);
                        }
                        if kind == "ADD" {
                            let start = if part.get(1).is_some_and(|t| word(t) == "COLUMN") {
                                2
                            } else {
                                1
                            };
                            let body = part.get(start..).ok_or("missing ADD element")?;
                            if body.first() == Some(&Token::LParen) {
                                let end = closing(body, 0)?;
                                require(
                                    end + 1 == body.len(),
                                    "unexpected tokens after ADD group",
                                )?;
                                let mut from = 1;
                                let mut at = from;
                                while at <= end {
                                    if at == end || body[at] == Token::Comma {
                                        if from != 1 {
                                            cleaned.push(Token::Comma);
                                        }
                                        add_element(&body[from..at], opts, &mut cleaned)?;
                                        from = at + 1;
                                    } else if body[at] == Token::LParen {
                                        at = closing(body, at)?;
                                    }
                                    at += 1;
                                }
                            } else {
                                add_element(body, opts, &mut cleaned)?;
                            }
                        } else {
                            cleaned.extend_from_slice(part);
                        }
                    }
                }
                start = i + 1;
            }
            i += 1;
        }
        if cleaned.len() == head {
            return empty_alter(&tokens[2..head]).map(Some);
        }
        *tokens = cleaned;
    }
    if first == "CREATE" && word(&tokens[1]) == "SPATIAL" && word(&tokens[2]) == "INDEX" {
        tokens.remove(1);
        opts.spatial = true;
    }
    if first == "CREATE" && tokens.iter().take(3).any(|t| word(t) == "INDEX") {
        let open = tokens
            .iter()
            .position(|t| *t == Token::LParen)
            .ok_or("missing index columns")?;
        let end = closing(tokens, open)?;
        if opts.spatial && tokens[open + 1..end].contains(&Token::LParen) {
            return Err("1089 HY000 invalid spatial prefix".into());
        }
        if let Some(option) = tokens.get(end + 1) {
            if matches!(word(option).as_str(), "VISIBLE" | "INVISIBLE") {
                if word(option) == "INVISIBLE" {
                    opts.hidden_indexes.insert(ident(
                        tokens
                            .get(2 + usize::from(word(&tokens[1]) == "UNIQUE"))
                            .ok_or("missing index name")?,
                    )?);
                }
                tokens.remove(end + 1);
            }
        }
        trim_controls(tokens, end + 1)?;
        // A prefix in CREATE INDEX looks like a function call to sqlparser.
        // Reuse the ALTER ADD INDEX path for normalization and validation.
        let name = 2 + usize::from(word(&tokens[1]) == "UNIQUE");
        if tokens[open + 1..end].contains(&Token::LParen)
            && open > name + 2
            && word(&tokens[name + 1]) == "ON"
            && matches!(tokens[open + 1], Token::Word(_))
        {
            let mut alter = vec![Token::make_keyword("ALTER"), Token::make_keyword("TABLE")];
            alter.extend_from_slice(&tokens[name + 2..open]);
            let mut index = tokens[1..=name].to_vec();
            index.extend_from_slice(&tokens[open..=end]);
            add_element(&index, opts, &mut alter)?;
            *tokens = alter;
            return Ok(None);
        }
    }
    if first == "DROP"
        && tokens.len() >= 5
        && word(&tokens[1]) == "INDEX"
        && word(&tokens[3]) == "ON"
    {
        let end = if tokens.get(5) == Some(&Token::Period) {
            7
        } else {
            5
        };
        require(tokens.len() >= end, "missing table")?;
        trim_controls(tokens, end)?;
        opts.drop_indexes.push(ident(&tokens[2])?);
        return empty_alter(&tokens[4..end]).map(Some);
    }
    if first == "CREATE" && word(&tokens[1]) == "TABLE" {
        if let Some(i) = tokens
            .windows(2)
            .position(|w| word(&w[0]) == "PARTITION" && word(&w[1]) == "BY")
        {
            opts.partition = tokens.split_off(i + 2);
            tokens.truncate(i);
            require(!opts.partition.is_empty(), "missing partition scheme")?;
        }
    }
    Ok(None)
}
fn trim_controls(tokens: &mut Vec<Token>, start: usize) -> Result<()> {
    let mut i = start;
    while i < tokens.len() {
        let end = i + if tokens.get(i + 1) == Some(&Token::Eq) {
            3
        } else {
            2
        };
        require(end <= tokens.len(), "missing DDL control value")?;
        control(&tokens[i..end])?;
        i = end;
    }
    tokens.truncate(start);
    Ok(())
}
