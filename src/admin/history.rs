use super::*;
use subtle::ConstantTimeEq;

pub(super) fn account_limit(t: &Token) -> Result<u16> {
    let Token::Number(n, false) = t else {
        return Err(INVALID.into());
    };
    let n = n.parse::<u64>().map_err(|_| INVALID)?;
    Ok(n.min(u16::MAX.into()) as u16)
}

impl User {
    pub(super) fn record_password(&mut self, state: &State, key: &Account) -> Result<()> {
        // Empty passwords are not entered into mysql.password_history.
        let Some(verifier) = self.verifier else {
            return Ok(());
        };
        let limit = |local: Option<u16>, name: &str| {
            local
                .map(u32::from)
                .unwrap_or_else(|| match state.vars.get(name) {
                    Some(Num(n)) => u32::try_from(*n).unwrap_or_default(),
                    _ => 0,
                })
        };
        let count = limit(self.password_history, "password_history");
        let days = limit(self.password_reuse_interval, "password_reuse_interval");
        #[cfg(not(target_arch = "wasm32"))]
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros() as u64;
        #[cfg(target_arch = "wasm32")]
        let now = temporal::clock().and_utc().timestamp_micros().max(0) as u64;
        self.update_history(key, verifier, count as usize, days, now)
    }

    fn update_history(
        &mut self,
        key: &Account,
        verifier: [u8; 32],
        count: usize,
        days: u32,
        now: u64,
    ) -> Result<()> {
        let recent = |stamp| now.saturating_sub(stamp) / 86_400_000_000 < u64::from(days);
        // Either policy can forbid a change. Check before pruning, including
        // the oldest entry which a successful change would evict.
        for (rank, (stamp, old)) in self.password_records.iter().rev().enumerate() {
            if (rank < count || recent(*stamp)) && bool::from(verifier.ct_eq(old)) {
                return Err(format!("3638 HY000 Cannot use these credentials for '{}@{}' because they contradict the password history policy", key.0, key.1));
            }
        }
        if count != 0 || days != 0 {
            self.password_records.push((now, verifier));
        }
        let mut remaining = self.password_records.len();
        self.password_records.retain(|(stamp, _)| {
            remaining -= 1;
            remaining < count || recent(*stamp)
        });
        Ok(())
    }
}

impl State {
    pub(super) fn password_history_rows(&self) -> Vec<Row> {
        self.users
            .iter()
            .flat_map(|((user, host), account)| {
                account.password_records.iter().map(move |(stamp, _)| {
                    let time = i64::try_from(*stamp)
                        .ok()
                        .and_then(chrono::DateTime::from_timestamp_micros)
                        .map_or(Null, |dt| {
                            Cell::Timestamp(dt.format("%Y-%m-%d %H:%M:%S%.6f").to_string())
                        });
                    vec![Text(host.clone()), Text(user.clone()), time]
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_keeps_the_union_of_count_and_time_windows() {
        let mut user = User::default();
        let key = ("u".to_string(), "localhost".to_string());
        let day = 86_400_000_000;
        user.update_history(&key, [1; 32], 1, 1, 0).unwrap();
        user.update_history(&key, [2; 32], 1, 1, 1).unwrap();
        assert!(user.update_history(&key, [1; 32], 1, 1, day - 1).is_err());
        assert_eq!(user.password_records.len(), 2);
        user.update_history(&key, [1; 32], 1, 1, day).unwrap();
        assert!(user.update_history(&key, [1; 32], 1, 1, day * 3).is_err());
        user.update_history(&key, [3; 32], 1, 1, day * 3).unwrap();
        assert_eq!(user.password_records.len(), 1);
        user.update_history(&key, [3; 32], 0, 0, day * 3).unwrap();
        assert!(user.password_records.is_empty());
    }
}
