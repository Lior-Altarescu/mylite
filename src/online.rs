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

fn empty_alter(name: &Token) -> Result<Statement> {
    let Token::Word(n) = name else {
        return Err("expected table name".into());
    };
    Ok(Statement::AlterTable {
        name: ObjectName(vec![Ident::new(n.value.clone())]),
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
        let mut cleaned = tokens[..3].to_vec();
        let mut start = 3;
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
                    "ALGORITHM" | "LOCK" => control(part)?,
                    "DROP"
                        if part.len() == 3
                            && matches!(word(&part[1]).as_str(), "INDEX" | "KEY") =>
                    {
                        require(
                            opts.drop_index.is_none(),
                            "multiple DROP INDEX clauses unsupported",
                        )?;
                        opts.drop_index = Some(ident(&part[2])?);
                    }
                    "DROP" if part.len() == 3 && word(&part[1]) == "CHECK" => {
                        opts.drop_constraint = Some(("CHECK".into(), ident(&part[2])?));
                    }
                    "DROP"
                        if part.len() == 4
                            && word(&part[1]) == "FOREIGN"
                            && word(&part[2]) == "KEY" =>
                    {
                        opts.drop_constraint = Some(("FOREIGN KEY".into(), ident(&part[3])?));
                    }
                    "RENAME"
                        if part.len() == 5
                            && matches!(word(&part[1]).as_str(), "KEY" | "INDEX")
                            && word(&part[3]) == "TO" =>
                    {
                        opts.rename_index = Some((ident(&part[2])?, ident(&part[4])?));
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
                        if cleaned.len() > 3 {
                            cleaned.push(Token::Comma);
                        }
                        cleaned.extend_from_slice(part);
                    }
                }
                start = i + 1;
            }
            i += 1;
        }
        if cleaned.len() == 3 {
            return empty_alter(&tokens[2]).map(Some);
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
        trim_controls(tokens, end + 1)?;
    }
    if first == "DROP"
        && tokens.len() >= 5
        && word(&tokens[1]) == "INDEX"
        && word(&tokens[3]) == "ON"
    {
        trim_controls(tokens, 5)?;
        opts.drop_index = Some(ident(&tokens[2])?);
        return empty_alter(&tokens[4]).map(Some);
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
