use super::*;

#[derive(Clone, Default)]
pub(super) struct Failures {
    #[cfg(not(target_arch = "wasm32"))]
    count: u16,
    #[cfg(not(target_arch = "wasm32"))]
    locked_at: Option<u64>,
}

impl User {
    pub(super) fn locking(&self) -> (u16, i16) {
        (self.failed_login_attempts, self.password_lock_time)
    }

    pub(super) fn attributes(&self) -> Cell {
        let mut attributes = Value::Null;
        if let Some(metadata) = &self.metadata {
            attributes["metadata"] = metadata.clone();
        }
        if self.locking() != (0, 0) {
            attributes["Password_locking"] = json!({
                "failed_login_attempts": self.failed_login_attempts,
                "password_lock_time_days": self.password_lock_time
            });
        }
        if attributes.is_null() {
            Null
        } else {
            Cell::Document(document::mysql_text(&attributes))
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Failures {
    fn blocked(&mut self, now: u64, days: i16) -> bool {
        let Some(start) = self.locked_at else {
            return false;
        };
        if days < 0 || now.saturating_sub(start) / 86400 < days as u64 {
            return true;
        }
        *self = Self::default();
        false
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl State {
    pub(super) fn login_account(
        &mut self,
        name: &str,
        verify: impl FnOnce(&User) -> Result<()>,
    ) -> Result<Account> {
        let (key, user) = ["localhost", "127.0.0.1", "%"]
            .iter()
            .find_map(|h| self.users.get_key_value(&(name.into(), h.to_string())))
            .ok_or("1045 28000 Access denied")?;
        let check = verify(user);
        let (limit, days) = user.locking();
        if limit == 0 || days == 0 {
            return check.map(|_| key.clone());
        }
        let now = expiration::now();
        let failures = self.failed_logins.entry(key.clone()).or_default();
        if !failures.blocked(now, days) {
            if check.is_ok() {
                self.failed_logins.remove(key);
                return Ok(key.clone());
            }
            failures.count += 1;
            if failures.count < limit {
                return check.map(|_| key.clone());
            }
            failures.locked_at = Some(now);
        }
        let elapsed = now.saturating_sub(failures.locked_at.unwrap_or(now)) / 86400;
        let (duration, remaining) = if days < 0 {
            ("unlimited".to_owned(), "unlimited".to_owned())
        } else {
            (days.to_string(), (days as u64 - elapsed).to_string())
        };
        Err(format!("3955 HY000 Access denied for user '{name}'@'localhost'. Account is blocked for {duration} day(s) ({remaining} day(s) remaining) due to {limit} consecutive failed logins.").into())
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    #[test]
    fn successful_login_breaks_the_failure_streak() {
        let mut state = State::default();
        let key = ("fixture".into(), "localhost".into());
        state.users.insert(
            key.clone(),
            User {
                failed_login_attempts: 2,
                password_lock_time: -1,
                ..Default::default()
            },
        );
        let deny = |_: &User| Err("denied".into());
        assert_eq!(state.login_account("fixture", deny).unwrap_err(), "denied");
        assert_eq!(state.login_account("fixture", |_| Ok(())).unwrap(), key);
        assert_eq!(state.login_account("fixture", deny).unwrap_err(), "denied");
        assert!(state
            .login_account("fixture", deny)
            .unwrap_err()
            .starts_with("3955 "));
        assert!(state
            .login_account("fixture", |_| Ok(()))
            .unwrap_err()
            .starts_with("3955 "));
    }

    #[test]
    fn finite_lock_expires_and_clears_counter() {
        let mut f = Failures {
            count: 2,
            locked_at: Some(100),
        };
        assert!(f.blocked(100 + 86400 * 2, -1));
        assert!(f.blocked(99 + 86400 * 2, 2));
        assert!(!f.blocked(100 + 86400 * 2, 2));
        assert_eq!(f.count, 0);
        assert!(f.locked_at.is_none());
    }
}
