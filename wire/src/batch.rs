// Keep original statement text, including quoted values and optimizer hints.
use super::*;
use sqlparser::{
    dialect::MySqlDialect,
    tokenizer::{Token, Tokenizer},
};
use std::collections::VecDeque;

pub fn split(packet: &[u8]) -> VecDeque<Result<Vec<u8>>> {
    let Ok(sql) = std::str::from_utf8(&packet[1..]) else {
        return VecDeque::from([Err("1064 42000 Invalid UTF-8".into())]);
    };
    let spaced = mylite::separate_host(sql);
    let sql = spaced.as_str();
    // Queue syntax errors in statement order. A later malformed token must
    // neither suppress earlier writes nor mask an earlier execution error.
    let mut tokens = Vec::new();
    let malformed = Tokenizer::new(&MySqlDialect {}, sql)
        .tokenize_with_location_into_buf(&mut tokens)
        .is_err();
    let mut chars = sql.char_indices();
    let (mut line, mut col) = (1, 1);
    let mut start = 0;
    let mut parts = VecDeque::new();
    let mut words = 0;
    let mut create = false;
    let mut procedure = false;
    let mut depth = 0;
    let mut previous_end = false;
    for t in tokens {
        match &t.token {
            Token::Whitespace(_) => continue,
            Token::Word(w) if w.quote_style.is_none() => {
                let word = w.value.to_ascii_uppercase();
                if words == 0 {
                    create = word == "CREATE"
                }
                if words == 1 {
                    procedure =
                        create && matches!(word.as_str(), "PROCEDURE" | "TRIGGER" | "FUNCTION")
                }
                if procedure {
                    if word == "BEGIN" {
                        depth += 1
                    }
                    if word == "END" && depth > 0 {
                        depth -= 1;
                        previous_end = true
                    } else if previous_end
                        && matches!(word.as_str(), "IF" | "LOOP" | "WHILE" | "CASE" | "REPEAT")
                    {
                        depth += 1;
                        previous_end = false
                    }
                }
            }
            Token::SemiColon if depth == 0 => {
                let loc = t.span.start;
                for (offset, ch) in chars.by_ref() {
                    let found = line == loc.line && col == loc.column;
                    if ch == '\n' {
                        line += 1;
                        col = 1
                    } else {
                        col += 1
                    }
                    if found {
                        if words == 0 {
                            parts.push_back(Err("1064 42000 Empty statement".into()));
                            return parts;
                        }
                        parts.push_back(Ok([&[3u8][..], &sql.as_bytes()[start..offset]].concat()));
                        start = offset + 1;
                        break;
                    }
                }
                words = 0;
                procedure = false;
                previous_end = false;
                continue;
            }
            _ => {}
        }
        words += 1;
    }
    if malformed {
        parts.push_back(Err("1064 42000 Invalid statement".into()));
    } else if words > 0 {
        parts.push_back(Ok([&[3u8][..], &sql.as_bytes()[start..]].concat()))
    }
    parts
}

pub fn kill(packet: &[u8]) -> Option<Result<(bool, u32)>> {
    if packet.first() != Some(&3) {
        return None;
    }
    if !packet[1..]
        .iter()
        .find(|v| !v.is_ascii_whitespace())
        .is_some_and(|v| v.eq_ignore_ascii_case(&b'K'))
    {
        return None;
    }
    let sql = std::str::from_utf8(&packet[1..]).ok()?.trim();
    if !sql.get(..4)?.eq_ignore_ascii_case("KILL") {
        return None;
    }
    let args: Vec<_> = sql.trim_end_matches(';').split_whitespace().collect();
    if !args[0].eq_ignore_ascii_case("KILL") {
        return None;
    }
    let (query, id) = match args.as_slice() {
        [_, id] => (false, id),
        [_, k, id] if k.eq_ignore_ascii_case("CONNECTION") => (false, id),
        [_, k, id] if k.eq_ignore_ascii_case("QUERY") => (true, id),
        _ => return Some(Err("1064 42000 Invalid KILL statement".into())),
    };
    Some(
        id.parse()
            .map(|id| (query, id))
            .map_err(|_| "1064 42000 Invalid connection ID".into()),
    )
}
