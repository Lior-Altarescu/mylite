use super::*;
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
fn now() -> Duration {
    use std::{sync::OnceLock, time::Instant};
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

#[cfg(target_arch = "wasm32")]
fn now() -> Duration {
    use wasm_bindgen::prelude::*;
    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace=Date,js_name=now)]
        fn millis() -> f64;
    }
    Duration::from_millis(millis() as u64)
}

impl User {
    pub(super) fn resource_limits<'a>(&mut self, mut args: &'a [Token]) -> Result<&'a [Token]> {
        loop {
            let field = match kw(args, 0).as_str() {
                "MAX_QUERIES_PER_HOUR" => &mut self.max_questions,
                "MAX_UPDATES_PER_HOUR" => &mut self.max_updates,
                "MAX_CONNECTIONS_PER_HOUR" => &mut self.max_connections,
                "MAX_USER_CONNECTIONS" => &mut self.max_user_connections,
                _ => return Err(INVALID.into()),
            };
            let Some(Token::Number(n, false)) = args.get(1) else {
                return Err(INVALID.into());
            };
            *field = n.parse().map_err(|_| INVALID)?;
            args = &args[2..];
            if args.is_empty()
                || matches!(
                    kw(args, 0).as_str(),
                    "ACCOUNT"
                        | "PASSWORD"
                        | "PASSWORD_LOCK_TIME"
                        | "FAILED_LOGIN_ATTEMPTS"
                        | "COMMENT"
                        | "ATTRIBUTE"
                )
            {
                return Ok(args);
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn limits(&self) -> (u32, u32, u32) {
        (self.max_questions, self.max_updates, self.max_connections)
    }
}

// The window belongs to the matched account on this server, across sessions.
#[derive(Clone, Default)]
pub(super) struct Usage {
    start: Option<Duration>,
    questions: u32,
    updates: u32,
    #[cfg(any(test, not(target_arch = "wasm32")))]
    connections: u32,
}

impl Usage {
    fn window(&mut self, time: Duration) -> &mut Self {
        if self
            .start
            .is_none_or(|t| time.saturating_sub(t) >= Duration::from_secs(3600))
        {
            *self = Self {
                start: Some(time),
                ..Default::default()
            };
        }
        self
    }
}

fn charge(counter: &mut u32, limit: u32, account: &Account, resource: &str) -> Result<()> {
    if limit != 0 {
        if *counter >= limit {
            return Err(format!("1226 42000 User '{}' has exceeded the '{resource}' resource (current value: {limit})",account.0));
        }
        *counter += 1;
    }
    Ok(())
}

impl State {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn charge_login(&mut self, key: &Account) -> Result<()> {
        let user = &self.users[key];
        if user.limits() == (0, 0, 0) {
            return Ok(());
        }
        let usage = self.usage.entry(key.clone()).or_default().window(now());
        charge(
            &mut usage.connections,
            user.max_connections,
            key,
            "max_connections_per_hour",
        )
    }

    pub(super) fn charge_statement(&mut self, key: &Account, cmd: &program::Command) -> Result<()> {
        use Statement::*;
        let Some(user) = self.users.get(key) else {
            return Ok(());
        };
        if user.max_questions == 0 && user.max_updates == 0 {
            return Ok(());
        }
        let usage = self.usage.entry(key.clone()).or_default().window(now());
        charge(
            &mut usage.questions,
            user.max_questions,
            key,
            "max_questions",
        )?;
        let update = match cmd {
            program::Command::Sql(stmt, _) => matches!(
                stmt,
                Insert(_)
                    | Update { .. }
                    | Delete(_)
                    | Truncate { .. }
                    | CreateTable(_)
                    | AlterTable { .. }
                    | Drop { .. }
                    | CreateIndex(_)
                    | CreateView { .. }
                    | CreateDatabase { .. }
            ),
            program::Command::Admin(t) => account_change(t),
            program::Command::Program(..) => true,
            _ => false,
        };
        if update {
            charge(&mut usage.updates, user.max_updates, key, "max_updates")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hourly_window_resets_all_resources_together() {
        let mut usage = Usage::default();
        let first = usage.window(Duration::from_secs(71));
        first.connections = 1;
        first.questions = 2;
        first.updates = 3;
        assert_eq!(usage.window(Duration::from_secs(3670)).connections, 1);
        let next = usage.window(Duration::from_secs(3671));
        assert_eq!((next.connections, next.questions, next.updates), (0, 0, 0));
    }
}
