// Build replication statements only from validated account operations. Never
// copy the original command or a password token into a query event.
use super::*;

pub(crate) fn statement(t: &[Token], current_schema: &str) -> Option<String> {
    let op = kw(t, 0);
    let kind = kw(t, 1);
    let mut sql = format!("{op} ");
    if op == "RENAME" && kind == "USER" {
        let pairs = users::rename_pairs(&t[2..]).ok()?;
        let names = pairs.iter().map(|(old, new)| format!("{} TO {}", name(old), name(new)))
            .collect::<Vec<_>>();
        return Some(format!("RENAME USER {}", names.join(", ")));
    }
    if matches!(op.as_str(), "CREATE" | "ALTER" | "DROP") {
        let mut tail = &t[2..];
        sql.push_str(&kind);
        sql.push(' ');
        if kw(tail, 0) == "IF" {
            let count = if op == "CREATE" { 3 } else { 2 };
            sql.push_str(if count == 3 {
                "IF NOT EXISTS "
            } else {
                "IF EXISTS "
            });
            tail = tail.get(count..)?;
        }
        if kind == "ROLE" {
            sql.push_str(&accounts(tail)?);
            return Some(sql);
        }
        if kind != "USER" {
            return None;
        }
        let mut rest = tail;
        let mut first = true;
        loop {
            let (key, after_account) = account(rest).ok()?;
            if !first {
                sql.push_str(", ");
            }
            first = false;
            sql.push_str(&name(&key));
            rest = after_account;
            if kw(rest, 0) == "IDENTIFIED" {
                let by = if kw(rest, 1) == "WITH" { 3 } else { 1 };
                if kw(rest, by) != "BY" {
                    return None;
                }
                let password = atom(rest.get(by + 1)?).ok()?;
                let auth = verifier(password.as_bytes())?;
                sql.push_str(&format!(
                    " IDENTIFIED WITH caching_sha2_password AS '{auth}'"
                ));
                rest = &rest[by + 2..];
                if kw(rest, 0) == "REPLACE" {
                    if !matches!(
                        rest.get(1),
                        Some(Token::SingleQuotedString(_) | Token::DoubleQuotedString(_))
                    ) {
                        return None;
                    }
                    rest = &rest[2..];
                }
            }
            if rest.first() == Some(&Token::Comma) {
                rest = &rest[1..];
                continue;
            }
            break;
        }
        let mut i = 0;
        while i < rest.len() {
            if kw(rest, i) == "FAILED_LOGIN_ATTEMPTS" {
                let Some(Token::Number(n, false)) = rest.get(i + 1) else {
                    return None;
                };
                let value = n.parse::<u16>().ok()?;
                if value > 32767 || !n.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                sql.push_str(&format!(" FAILED_LOGIN_ATTEMPTS {value}"));
                i += 2;
                continue;
            }
            if matches!(kw(rest, i).as_str(), "COMMENT" | "ATTRIBUTE") {
                let option = kw(rest, i);
                let Some(Token::SingleQuotedString(value) | Token::DoubleQuotedString(value)) =
                    rest.get(i + 1)
                else {
                    return None;
                };
                if value.contains('\0') {
                    return None;
                }
                let escaped = value.replace('\\', "\\\\").replace('\'', "''");
                sql.push_str(&format!(" {option} '{escaped}'"));
                i += 2;
                continue;
            }
            if kw(rest, i) == "PASSWORD_LOCK_TIME" {
                sql.push_str(" PASSWORD_LOCK_TIME ");
                if kw(rest, i + 1) == "UNBOUNDED" {
                    sql.push_str("UNBOUNDED");
                    i += 2;
                } else {
                    let Some(Token::Number(n, false)) = rest.get(i + 1) else {
                        return None;
                    };
                    let value = n.parse::<u16>().ok()?;
                    if value > 32767 || !n.bytes().all(|b| b.is_ascii_digit()) {
                        return None;
                    }
                    sql.push_str(&value.to_string());
                    i += 2;
                }
                continue;
            }
            if kw(rest, i) == "PASSWORD" && matches!(kw(rest, i + 1).as_str(), "HISTORY" | "REUSE")
            {
                let days = kw(rest, i + 1) == "REUSE";
                if days && kw(rest, i + 2) != "INTERVAL" {
                    return None;
                }
                sql.push_str(if days {
                    " PASSWORD REUSE INTERVAL "
                } else {
                    " PASSWORD HISTORY "
                });
                i += if days { 3 } else { 2 };
                if kw(rest, i) == "DEFAULT" {
                    sql.push_str("DEFAULT");
                } else {
                    sql.push_str(&history::account_limit(rest.get(i)?).ok()?.to_string());
                    if days {
                        i += 1;
                        if kw(rest, i) != "DAY" {
                            return None;
                        }
                        sql.push_str(" DAY");
                    }
                }
                i += 1;
                continue;
            }
            if kw(rest, i) == "PASSWORD" && kw(rest, i + 1) == "REQUIRE" {
                if kw(rest, i + 2) != "CURRENT" {
                    return None;
                }
                sql.push_str(" PASSWORD REQUIRE CURRENT");
                i += 3;
                match kw(rest, i).as_str() {
                    "DEFAULT" | "OPTIONAL" => {
                        sql.push(' ');
                        sql.push_str(&kw(rest, i));
                        i += 1;
                    }
                    _ => {}
                }
                continue;
            }
            // Password lifecycle clauses are emitted only after checking the
            // complete grammar, so no unrecognized tokens can be copied into
            // a replication query event.
            if kw(rest, i) == "PASSWORD" && kw(rest, i + 1) == "EXPIRE" {
                sql.push_str(" PASSWORD EXPIRE");
                i += 2;
                match kw(rest, i).as_str() {
                    "NEVER" | "DEFAULT" => {
                        sql.push(' ');
                        sql.push_str(&kw(rest, i));
                        i += 1;
                    }
                    "INTERVAL" => {
                        let Token::Number(n, false) = rest.get(i + 1)? else {
                            return None;
                        };
                        if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
                            return None;
                        }
                        if kw(rest, i + 2) != "DAY" {
                            return None;
                        }
                        sql.push_str(&format!(" INTERVAL {n} DAY"));
                        i += 3;
                    }
                    _ => {}
                }
                continue;
            }
            let token = &rest[i];
            sql.push(' ');
            match token {
                Token::Number(n, false) if n.bytes().all(|b| b.is_ascii_digit()) => sql.push_str(n),
                Token::SingleQuotedString(s) | Token::DoubleQuotedString(s)
                    if !s.contains(['\\', '\0']) =>
                {
                    sql.push_str(&format!("'{}'", s.replace('\'', "''")));
                }
                _ => {
                    let keyword = word(token);
                    if !matches!(
                        keyword.as_str(),
                        "REQUIRE"
                            | "NONE"
                            | "SSL"
                            | "X509"
                            | "ISSUER"
                            | "SUBJECT"
                            | "CIPHER"
                            | "AND"
                            | "WITH"
                            | "MAX_USER_CONNECTIONS"
                            | "MAX_QUERIES_PER_HOUR"
                            | "MAX_UPDATES_PER_HOUR"
                            | "MAX_CONNECTIONS_PER_HOUR"
                            | "ACCOUNT"
                            | "LOCK"
                            | "UNLOCK"
                    ) {
                        return None;
                    }
                    sql.push_str(&keyword);
                }
            }
            i += 1;
        }
        return Some(sql);
    }
    let sep = if op == "REVOKE" { "FROM" } else { "TO" };
    let split = t.iter().position(|v| word(v) == sep)?;
    let mut targets = &t[split + 1..];
    let mut suffix = "";
    if targets.len() >= 3 && kw(targets, targets.len() - 3) == "WITH" {
        suffix = match kw(targets, targets.len() - 2).as_str() {
            "ADMIN" => " WITH ADMIN OPTION",
            "GRANT" => " WITH GRANT OPTION",
            _ => return None,
        };
        targets = &targets[..targets.len() - 3];
    }
    if op == "SET" && kind == "DEFAULT" {
        sql.push_str("DEFAULT ROLE ");
        match kw(t, 3).as_str() {
            "ALL" if split == 4 => sql.push_str("ALL"),
            "NONE" if split == 4 => sql.push_str("NONE"),
            _ => sql.push_str(&accounts(t.get(3..split)?)?),
        }
    } else if matches!(op.as_str(), "GRANT" | "REVOKE") {
        if let Some(on) = t.iter().position(|x| word(x) == "ON") {
            let (table, fields) = columns::parse(&t[1..on]).ok()?;
            let privileges = columns::render(table, Some(&fields));
            let kind = kw(t, on + 1);
            let routine = matches!(kind.as_str(), "PROCEDURE" | "FUNCTION");
            let object = &t[on + 1 + usize::from(routine)..split];
            let (schema, name) = match object {
                [d, Token::Period, n] => (atom(d).ok()?, atom(n).ok()?),
                [n] if !current_schema.is_empty() => (current_schema.to_owned(), atom(n).ok()?),
                _ => return None,
            };
            sql.push_str(&format!("{privileges} ON "));
            if routine {
                sql.push_str(&kind);
                sql.push(' ');
            }
            sql.push_str(&format!("{}.{}", quote(&schema), quote(&name)));
        } else {
            sql.push_str(&accounts(&t[1..split])?);
        }
    } else {
        return None;
    }
    Some(format!("{sql} {sep} {}{suffix}", accounts(targets)?))
}

fn name((user, host): &Account) -> String {
    format!(
        "`{}`@`{}`",
        user.replace('`', "``"),
        host.replace('`', "``")
    )
}
fn accounts(t: &[Token]) -> Option<String> {
    Some(
        roles::accounts(t)
            .ok()?
            .iter()
            .map(name)
            .collect::<Vec<_>>()
            .join(", "),
    )
}

// MySQL caching_sha2_password uses SHA256-crypt with a 20-byte salt and
// a cost expressed in thousands of rounds. Only synthetic fixture accounts
// explicitly enabled for export require this on-disk verifier representation.
fn verifier(password: &[u8]) -> Option<String> {
    if password.is_empty() {
        return Some(String::new());
    }
    if password.len() > 256 {
        return None;
    }
    const ALPHABET: &[u8] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut salt = [0; 20];
    getrandom::fill(&mut salt).ok()?;
    for b in &mut salt {
        *b = ALPHABET[(*b & 63) as usize];
    }
    let digest = |parts: &[&[u8]]| {
        let mut h = Sha256::new();
        for part in parts {
            h.update(part);
        }
        h.finalize()
    };
    let alternate = digest(&[password, &salt, password]);
    let mut h = Sha256::new();
    h.update(password);
    h.update(salt);
    for chunk in password.chunks(32) {
        h.update(&alternate[..chunk.len()]);
    }
    let mut n = password.len();
    while n > 0 {
        if n & 1 == 1 {
            h.update(alternate);
        } else {
            h.update(password);
        }
        n >>= 1;
    }
    let mut hash = h.finalize();
    let p = Sha256::digest(password.repeat(password.len()));
    let p: Vec<u8> = p.iter().copied().cycle().take(password.len()).collect();
    let s = Sha256::digest(salt.repeat(16 + hash[0] as usize));
    for i in 0..5000 {
        let mut h = Sha256::new();
        if i % 2 == 1 {
            h.update(&p);
        } else {
            h.update(hash);
        }
        if i % 3 != 0 {
            h.update(&s[..20]);
        }
        if i % 7 != 0 {
            h.update(&p);
        }
        if i % 2 == 1 {
            h.update(hash);
        } else {
            h.update(&p);
        }
        hash = h.finalize();
    }
    let mut out = format!("$A$005${}", std::str::from_utf8(&salt).ok()?);
    let mut encode = |a: u8, b: u8, c: u8, count| {
        let mut bits = u32::from_be_bytes([0, a, b, c]);
        for _ in 0..count {
            out.push(ALPHABET[(bits & 63) as usize] as char);
            bits >>= 6;
        }
    };
    for [a, b, c] in [
        [0, 10, 20],
        [21, 1, 11],
        [12, 22, 2],
        [3, 13, 23],
        [24, 4, 14],
        [15, 25, 5],
        [6, 16, 26],
        [27, 7, 17],
        [18, 28, 8],
        [9, 19, 29],
    ] {
        encode(hash[a], hash[b], hash[c], 4);
    }
    encode(0, hash[31], hash[30], 3);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_lock_time_uses_underscore_keyword_and_redacts_passwords() {
        let tokens = vec![
            Token::make_keyword("ALTER"),
            Token::make_keyword("USER"),
            Token::SingleQuotedString("binlog_user".into()),
            Token::AtSign,
            Token::SingleQuotedString("localhost".into()),
            Token::make_keyword("IDENTIFIED"),
            Token::make_keyword("BY"),
            Token::SingleQuotedString("new-cleartext-secret".into()),
            Token::make_keyword("REPLACE"),
            Token::SingleQuotedString("old-cleartext-secret".into()),
            Token::make_keyword("PASSWORD_LOCK_TIME"),
            Token::Number("4".into(), false),
        ];

        let sql = statement(&tokens, "").expect("supported user alteration");
        assert!(sql.contains("PASSWORD_LOCK_TIME 4"));
        assert!(!sql.contains("new-cleartext-secret"));
        assert!(!sql.contains("old-cleartext-secret"));
    }

    #[test]
    fn account_comment_and_attribute_escape_quotes_and_backslashes() {
        let mut tokens = vec![
            Token::make_keyword("ALTER"),
            Token::make_keyword("USER"),
            Token::SingleQuotedString("metadata_user".into()),
            Token::AtSign,
            Token::SingleQuotedString("localhost".into()),
            Token::make_keyword("IDENTIFIED"),
            Token::make_keyword("BY"),
            Token::SingleQuotedString("new-cleartext-secret".into()),
        ];
        for (keyword, value, expected) in [
            ("COMMENT", r"say 'hi' \ path", r"COMMENT 'say ''hi'' \\ path'"),
            ("ATTRIBUTE", r#"{"note":"a'b\\c"}"#, r#"ATTRIBUTE '{"note":"a''b\\\\c"}'"#),
        ] {
            tokens.push(Token::make_keyword(keyword));
            tokens.push(Token::SingleQuotedString(value.into()));
            let sql = statement(&tokens, "").expect("supported metadata option");
            assert!(sql.contains(expected));
            assert!(!sql.contains("new-cleartext-secret"));
            tokens.truncate(tokens.len() - 2);
        }
    }

    #[test]
    fn multi_user_statements_redact_each_password_and_keep_shared_options() {
        let tokens = vec![
            Token::make_keyword("CREATE"),
            Token::make_keyword("USER"),
            Token::SingleQuotedString("first".into()),
            Token::AtSign,
            Token::SingleQuotedString("localhost".into()),
            Token::make_keyword("IDENTIFIED"),
            Token::make_keyword("BY"),
            Token::SingleQuotedString("first-cleartext-password".into()),
            Token::Comma,
            Token::SingleQuotedString("second".into()),
            Token::AtSign,
            Token::SingleQuotedString("localhost".into()),
            Token::make_keyword("IDENTIFIED"),
            Token::make_keyword("BY"),
            Token::SingleQuotedString("second-cleartext-password".into()),
            Token::make_keyword("PASSWORD_LOCK_TIME"),
            Token::Number("6".into(), false),
        ];

        let sql = statement(&tokens, "").expect("supported multi-user statement");
        assert!(sql.starts_with("CREATE USER `first`@`localhost` IDENTIFIED WITH "));
        assert!(sql.contains(", `second`@`localhost` IDENTIFIED WITH "));
        assert_eq!(sql.matches("IDENTIFIED WITH caching_sha2_password AS '").count(), 2);
        assert!(sql.contains("PASSWORD_LOCK_TIME 6"));
        for secret in [
            "first-cleartext-password",
            "second-cleartext-password",
        ] {
            assert!(!sql.contains(secret));
        }
    }

    #[test]
    fn rename_user_canonicalizes_multiple_account_pairs() {
        let tokens = vec![
            Token::make_keyword("RENAME"),
            Token::make_keyword("USER"),
            Token::SingleQuotedString("old_one".into()),
            Token::AtSign,
            Token::SingleQuotedString("localhost".into()),
            Token::make_keyword("TO"),
            Token::SingleQuotedString("new_one".into()),
            Token::AtSign,
            Token::SingleQuotedString("localhost".into()),
            Token::Comma,
            Token::SingleQuotedString("old_two".into()),
            Token::AtSign,
            Token::SingleQuotedString("%".into()),
            Token::make_keyword("TO"),
            Token::SingleQuotedString("new_two".into()),
            Token::AtSign,
            Token::SingleQuotedString("%".into()),
        ];
        assert_eq!(
            statement(&tokens, "").as_deref(),
            Some("RENAME USER `old_one`@`localhost` TO `new_one`@`localhost`, `old_two`@`%` TO `new_two`@`%`")
        );
    }
}
