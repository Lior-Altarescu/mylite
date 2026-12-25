use super::*;

pub(super) fn now() -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }
    #[cfg(target_arch = "wasm32")]
    {
        temporal::clock().and_utc().timestamp().max(0) as u64
    }
}

fn literal(t: &Token) -> Option<&str> {
    match t {
        Token::SingleQuotedString(s) | Token::DoubleQuotedString(s) => Some(s),
        _ => None,
    }
}

// Only a new password and an optional REPLACE literal are permitted in a
// self-service reset. Other account options require their own privileges.
fn password_values(t: &[Token]) -> bool {
    match t {
        [new] => literal(new).is_some(),
        [new, replace, old] => {
            literal(new).is_some() && word(replace) == "REPLACE" && literal(old).is_some()
        }
        _ => false,
    }
}

fn self_change(t: &[Token]) -> bool {
    kw(t, 0) == "IDENTIFIED" && kw(t, 1) == "BY" && password_values(&t[2..])
}

impl User {
    pub(super) fn verify_replacement<'a>(&self, t: &'a [Token]) -> Result<&'a [Token]> {
        use subtle::ConstantTimeEq;
        let old = t.get(1).and_then(literal).ok_or(INVALID)?;
        let correct = match (self.verifier, Self::password_verifier(old)) {
            (None, None) => true,
            (Some(expected), Some(given)) => bool::from(expected.ct_eq(&given)),
            _ => false,
        };
        require(correct, "3891 HY000 Incorrect current password. Specify the correct password which has to be replaced.")?;
        Ok(&t[2..])
    }

    pub(super) fn password_last_changed(&self) -> Cell {
        if self.password_changed == 0 {
            // Older snapshots have no password timestamp.
            return Null;
        }
        i64::try_from(self.password_changed)
            .ok()
            .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0))
            .map_or(Null, |dt| {
                Cell::Timestamp(dt.format("%Y-%m-%d %H:%M:%S").to_string())
            })
    }

    pub(super) fn expiration_options<'a>(
        &mut self,
        mut tail: &'a [Token],
        version: Version,
    ) -> Result<&'a [Token]> {
        while matches!(
            kw(tail, 0).as_str(),
            "PASSWORD"
                | "PASSWORD_LOCK_TIME"
                | "ACCOUNT"
                | "FAILED_LOGIN_ATTEMPTS"
                | "COMMENT"
                | "ATTRIBUTE"
        ) {
            if matches!(kw(tail, 0).as_str(), "COMMENT" | "ATTRIBUTE") {
                const BAD_ATTRIBUTE: &str =
                    "3982 HY000 The user attribute must be a valid JSON object";
                require(tail.len() == 2, INVALID)?;
                let text = literal(&tail[1]).ok_or(INVALID)?;
                let patch = if kw(tail, 0) == "COMMENT" {
                    json!({"comment": text})
                } else {
                    let value: Value = serde_json::from_str(text).map_err(|_| BAD_ATTRIBUTE)?;
                    require(value.is_object(), BAD_ATTRIBUTE)?;
                    value
                };
                // Only 8.4 preserves null keys on the initial assignment.
                self.metadata = Some(
                    if self.metadata.is_none() && matches!(version, Version::V84) {
                        patch
                    } else {
                        let mut merged = json!({});
                        if let Some(previous) = self.metadata.take() {
                            document::merge_patch(&mut merged, previous);
                        }
                        document::merge_patch(&mut merged, patch);
                        merged
                    },
                );
                return Ok(&tail[2..]);
            }
            if kw(tail, 0) == "FAILED_LOGIN_ATTEMPTS" {
                let Some(Token::Number(n, false)) = tail.get(1) else {
                    return Err(INVALID.into());
                };
                self.failed_login_attempts = lock_count(n, "FAILED_LOGIN_ATTEMPTS")?;
                tail = &tail[2..];
                continue;
            }
            if kw(tail, 0) == "PASSWORD_LOCK_TIME" {
                self.password_lock_time = if kw(tail, 1) == "UNBOUNDED" {
                    -1
                } else {
                    let Some(Token::Number(n, false)) = tail.get(1) else {
                        return Err(INVALID.into());
                    };
                    lock_count(n, "PASSWORD_LOCK_TIME")? as i16
                };
                tail = &tail[2..];
                continue;
            }
            if kw(tail, 0) == "ACCOUNT" {
                self.locked = match kw(tail, 1).as_str() {
                    "LOCK" => true,
                    "UNLOCK" => false,
                    _ => return Err(INVALID.into()),
                };
                tail = &tail[2..];
                continue;
            }
            if kw(tail, 1) == "HISTORY" {
                self.password_history = if kw(tail, 2) == "DEFAULT" {
                    None
                } else {
                    Some(history::account_limit(tail.get(2).ok_or(INVALID)?)?)
                };
                tail = &tail[3..];
                continue;
            }
            if kw(tail, 1) == "REUSE" {
                require(kw(tail, 2) == "INTERVAL", INVALID)?;
                if kw(tail, 3) == "DEFAULT" {
                    self.password_reuse_interval = None;
                    tail = &tail[4..];
                } else {
                    require(kw(tail, 4) == "DAY", INVALID)?;
                    self.password_reuse_interval = Some(history::account_limit(&tail[3])?);
                    tail = &tail[5..];
                }
                continue;
            }
            if kw(tail, 1) == "REQUIRE" {
                require(kw(tail, 2) == "CURRENT", INVALID)?;
                tail = &tail[3..];
                self.password_require_current = match kw(tail, 0).as_str() {
                    "DEFAULT" => {
                        tail = &tail[1..];
                        None
                    }
                    "OPTIONAL" => {
                        tail = &tail[1..];
                        Some(false)
                    }
                    _ => Some(true),
                };
                continue;
            }
            require(kw(tail, 1) == "EXPIRE", INVALID)?;
            tail = &tail[2..];
            match kw(tail, 0).as_str() {
                "DEFAULT" => {
                    self.password_lifetime = None;
                    tail = &tail[1..];
                }
                "NEVER" => {
                    self.password_lifetime = Some(0);
                    tail = &tail[1..];
                }
                "INTERVAL" => {
                    let Some(Token::Number(n, false)) = tail.get(1) else {
                        return Err(INVALID.into());
                    };
                    require(kw(tail, 2) == "DAY", INVALID)?;
                    let days = n
                        .parse::<u16>()
                        .ok()
                        .filter(|v| *v != 0)
                        .ok_or_else(|| format!("1525 HY000 Incorrect DAY value: '{n}'"))?;
                    self.password_lifetime = Some(days);
                    tail = &tail[3..];
                }
                _ => self.password_expired = true,
            }
        }
        Ok(tail)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn expired_at(&self, time: u64, inherited: u16) -> bool {
        let days = self.password_lifetime.unwrap_or(inherited);
        self.password_expired
            || (self.password_changed != 0
                && days != 0
                && time.saturating_sub(self.password_changed) >= u64::from(days) * 86400)
    }
}

fn lock_count(n: &str, option: &str) -> Result<u16> {
    n.parse::<u32>()
        .ok()
        .filter(|value| *value <= 32767)
        .map(|value| value as u16)
        .ok_or_else(|| format!("1525 HY000 Incorrect {option} value: '{n}'"))
}

// Use the same privilege, persistence and redacted binlog paths as ALTER USER.
pub(crate) fn set_password(t: &[Token]) -> Result<Vec<Token>> {
    let mut alter = vec![Token::make_keyword("ALTER"), Token::make_keyword("USER")];
    let tail = if kw(t, 2) == "FOR" {
        let ((user, host), tail) = account(&t[3..])?;
        alter.extend([
            Token::SingleQuotedString(user),
            Token::AtSign,
            Token::SingleQuotedString(host),
        ]);
        tail
    } else {
        alter.extend([Token::make_keyword("USER"), Token::LParen, Token::RParen]);
        &t[2..]
    };
    require(
        tail.first() == Some(&Token::Eq) && password_values(&tail[1..]),
        INVALID,
    )?;
    alter.extend([Token::make_keyword("IDENTIFIED"), Token::make_keyword("BY")]);
    alter.extend_from_slice(&tail[1..]);
    Ok(alter)
}

impl Server {
    // Resolve USER() before generating any account log event. The replica
    // must apply the change to the original account, never to its applier.
    pub(crate) fn resolve_password_target(&self, t: &mut Vec<Token>) -> Result<()> {
        if kw(t, 0) == "ALTER"
            && kw(t, 1) == "USER"
            && kw(t, 2) == "USER"
            && t.get(3..5) == Some(&[Token::LParen, Token::RParen])
        {
            require(self_change(&t[5..]), INVALID)?;
            let (user, host) = self.principal();
            t.splice(
                2..5,
                [
                    Token::SingleQuotedString(user),
                    Token::AtSign,
                    Token::SingleQuotedString(host),
                ],
            );
        }
        Ok(())
    }

    pub(super) fn changes_own_password(&self, t: &[Token]) -> bool {
        if kw(t, 0) != "ALTER" || kw(t, 1) != "USER" {
            return false;
        }
        let Ok((target, tail)) = account(&t[2..]) else {
            return false;
        };
        self.account.as_ref() == Some(&target) && self_change(tail)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Database {
    pub fn allow_expired_login(&mut self, enabled: bool) {
        self.server.handles_expired = enabled;
    }
    pub fn password_restricted(&self) -> bool {
        self.server.restricted
    }
    pub fn reset_expired_password(&mut self, sql: &str) -> Result<()> {
        const RESTRICTED: &str = "1820 HY000 You must reset your password using ALTER USER statement before executing this statement.";
        let Ok(program::Command::Admin(mut t)) = self.single_command(sql) else {
            return Err(RESTRICTED.into());
        };
        self.server.resolve_password_target(&mut t)?;
        require(
            self.server.restricted && self.server.changes_own_password(&t),
            RESTRICTED,
        )?;
        self.command(program::Command::Admin(t), &[], false)?;
        // Release the restriction only after durable account publication.
        self.server.restricted = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word_token(value: &str) -> Token {
        Token::make_keyword(value)
    }

    fn number(value: &str) -> Token {
        Token::Number(value.into(), false)
    }

    fn string(value: &str) -> Token {
        Token::SingleQuotedString(value.into())
    }

    #[test]
    fn mixed_password_lock_options_keep_their_order_and_values() {
        let mut user = User::default();
        let options = [
            word_token("ACCOUNT"),
            word_token("LOCK"),
            word_token("FAILED_LOGIN_ATTEMPTS"),
            number("3"),
            word_token("PASSWORD_LOCK_TIME"),
            word_token("UNBOUNDED"),
            word_token("PASSWORD"),
            word_token("EXPIRE"),
            word_token("NEVER"),
        ];
        assert!(user
            .expiration_options(&options, Version::V84)
            .unwrap()
            .is_empty());
        assert!(user.locked);
        assert_eq!(user.failed_login_attempts, 3);
        assert_eq!(user.password_lock_time, -1);
        assert_eq!(user.password_lifetime, Some(0));

        let mut user = User::default();
        let options = [
            word_token("FAILED_LOGIN_ATTEMPTS"),
            number("4"),
            word_token("PASSWORD_LOCK_TIME"),
            number("2"),
            word_token("ACCOUNT"),
            word_token("UNLOCK"),
        ];
        assert!(user
            .expiration_options(&options, Version::V84)
            .unwrap()
            .is_empty());
        assert!(!user.locked);
        assert_eq!(user.failed_login_attempts, 4);
        assert_eq!(user.password_lock_time, 2);
    }

    #[test]
    fn mixed_password_lock_options_reject_negative_and_malformed_values() {
        let mut user = User::default();
        let negative = [
            word_token("FAILED_LOGIN_ATTEMPTS"),
            Token::Minus,
            number("1"),
        ];
        assert_eq!(
            user.expiration_options(&negative, Version::V84)
                .unwrap_err(),
            INVALID
        );

        let malformed = [word_token("PASSWORD_LOCK_TIME"), word_token("UNLIMITED")];
        assert_eq!(
            user.expiration_options(&malformed, Version::V84)
                .unwrap_err(),
            INVALID
        );
    }

    #[test]
    fn comment_and_attribute_merge_with_rfc7396_semantics() {
        let mut user = User::default();
        let initial = [
            word_token("ATTRIBUTE"),
            string(r#"{"nested":{"a":1,"b":2},"remove":true}"#),
        ];
        assert!(user
            .expiration_options(&initial, Version::V84)
            .unwrap()
            .is_empty());
        let update = [
            word_token("ATTRIBUTE"),
            string(r#"{"nested":{"a":null,"c":3},"remove":null}"#),
        ];
        assert!(user
            .expiration_options(&update, Version::V84)
            .unwrap()
            .is_empty());
        assert_eq!(
            user.metadata,
            Some(serde_json::json!({"nested":{"b":2,"c":3}}))
        );

        let comment = [word_token("COMMENT"), string("updated")];
        assert!(user
            .expiration_options(&comment, Version::V84)
            .unwrap()
            .is_empty());
        assert_eq!(
            user.metadata,
            Some(serde_json::json!({"nested":{"b":2,"c":3},"comment":"updated"}))
        );

        let remove_all = [
            word_token("ATTRIBUTE"),
            string(r#"{"nested":null,"comment":null}"#),
        ];
        assert!(user
            .expiration_options(&remove_all, Version::V84)
            .unwrap()
            .is_empty());
        assert_eq!(user.metadata, Some(serde_json::json!({})));

        let empty = [word_token("ATTRIBUTE"), string("{}")];
        let mut user = User::default();
        assert!(user
            .expiration_options(&empty, Version::V84)
            .unwrap()
            .is_empty());
        assert_eq!(user.metadata, Some(serde_json::json!({})));

        let create_null = [word_token("ATTRIBUTE"), string(r#"{"key":null}"#)];
        let mut user = User::default();
        assert!(user
            .expiration_options(&create_null, Version::V84)
            .unwrap()
            .is_empty());
        assert_eq!(user.metadata, Some(serde_json::json!({"key":null})));
        assert!(user
            .expiration_options(&create_null, Version::V84)
            .unwrap()
            .is_empty());
        assert_eq!(user.metadata, Some(serde_json::json!({})));
    }

    #[test]
    fn attribute_requires_a_json_object() {
        const BAD_ATTRIBUTE: &str = "3982 HY000 The user attribute must be a valid JSON object";
        for text in ["not json", "[]", "null"] {
            let mut user = User::default();
            let tokens = [word_token("ATTRIBUTE"), string(text)];
            assert_eq!(
                user.expiration_options(&tokens, Version::V84).unwrap_err(),
                BAD_ATTRIBUTE
            );
        }
    }

    #[test]
    fn comment_and_attribute_are_terminal_account_options() {
        let invalid_comment = [
            word_token("COMMENT"),
            string("x"),
            word_token("ACCOUNT"),
            word_token("LOCK"),
        ];
        assert_eq!(
            User::default()
                .expiration_options(&invalid_comment, Version::V84)
                .unwrap_err(),
            INVALID
        );
        let invalid_attribute = [
            word_token("ATTRIBUTE"),
            string("{}"),
            word_token("COMMENT"),
            string("x"),
        ];
        assert_eq!(
            User::default()
                .expiration_options(&invalid_attribute, Version::V84)
                .unwrap_err(),
            INVALID
        );
    }

    #[test]
    fn account_locking_counts_are_bounded() {
        assert_eq!(lock_count("0", "FAILED_LOGIN_ATTEMPTS").unwrap(), 0);
        assert_eq!(lock_count("32767", "PASSWORD_LOCK_TIME").unwrap(), 32767);
        assert_eq!(
            lock_count("32768", "FAILED_LOGIN_ATTEMPTS").unwrap_err(),
            "1525 HY000 Incorrect FAILED_LOGIN_ATTEMPTS value: '32768'"
        );
        assert_eq!(
            lock_count("32768", "PASSWORD_LOCK_TIME").unwrap_err(),
            "1525 HY000 Incorrect PASSWORD_LOCK_TIME value: '32768'"
        );
    }

    #[test]
    fn lifetime_uses_elapsed_days_and_manual_expiry_is_independent() {
        let mut u = User::default();
        u.password_changed = 11;
        u.password_lifetime = Some(2);
        assert!(!u.expired_at(11 + 172799, 0));
        assert!(u.expired_at(11 + 172800, 0));
        u.password_lifetime = Some(0);
        assert!(!u.expired_at(u64::MAX, 2));
        u.password_expired = true;
        assert!(u.expired_at(11, 2));
        u.password("");
        assert!(!u.password_expired);
        assert_eq!(u.password_lifetime, Some(0));
    }

    #[test]
    fn default_inherits_lifetime_but_explicit_never_overrides_it() {
        let mut u = User::default();
        u.password_changed = 100;
        assert!(!u.expired_at(100 + 86400, 2));
        assert!(u.expired_at(100 + 2 * 86400, 2));
        u.password_lifetime = Some(0);
        assert!(!u.expired_at(u64::MAX, 2));
        u.password_lifetime = Some(1);
        assert!(u.expired_at(100 + 86400, 2));
    }
}
