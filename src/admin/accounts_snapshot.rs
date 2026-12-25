// Persist only SQL-managed accounts. A standalone server's bootstrap login
// comes from its new launch configuration, including a fresh random password.
use super::*;

const BAD: &str = "Invalid account snapshot";

impl User {
    fn snapshot(&self, key: &Account) -> Value {
        let policy = match &self.transport {
            TransportPolicy::None => json!("NONE"),
            TransportPolicy::Ssl => json!("SSL"),
            TransportPolicy::X509 => json!("X509"),
            TransportPolicy::Specified(t) => json!([t.cipher, t.issuer, t.subject]),
        };
        // Tuple keys cannot be JSON object keys. Store ordered pairs.
        json!({
            "account":key,"verifier":self.verifier,"locked":self.locked,
            "connections":self.max_user_connections,"transport":policy,
            "max_questions":self.max_questions,"max_updates":self.max_updates,
            "max_connections":self.max_connections,
            "password_expired":self.password_expired,
            "password_lifetime":self.password_lifetime,
            "password_changed":self.password_changed,
            "password_require_current":self.password_require_current,
            "password_history":self.password_history,
            "password_reuse_interval":self.password_reuse_interval,
            "password_records":self.password_records,
            "failed_login_attempts":self.failed_login_attempts,
            "password_lock_time":self.password_lock_time,
            "metadata":self.metadata,
            "roles":self.roles.iter().collect::<Vec<_>>(),"defaults":self.defaults,
            "grants":self.grants.iter().collect::<Vec<_>>(),
            "columns":self.columns.iter().collect::<Vec<_>>(),
            "routines":self.routine_grants.iter().collect::<Vec<_>>()
        })
    }
    fn from_snapshot(v: &Value) -> Result<(Account, Self)> {
        // Snapshots written before hourly limits were added omit these keys.
        // When present, deserialize as u32 so malformed or out-of-range values
        // invalidate the complete snapshot.
        let hourly_limit = |key: &str| -> Result<u32> {
            match v.get(key) {
                Some(value) => serde_json::from_value(value.clone()).map_err(|_| BAD.to_owned()),
                None => Ok(0),
            }
        };
        // Older snapshots predate password lifecycle metadata. Missing fields
        // retain the historical defaults; malformed present fields invalidate
        // the snapshot rather than silently changing policy.
        let password_expired = match v.get("password_expired") {
            Some(value) => value.as_bool().ok_or(BAD)?,
            None => false,
        };
        let password_lifetime = match v.get("password_lifetime") {
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| BAD)?,
            None => None,
        };
        let password_changed = match v.get("password_changed") {
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| BAD)?,
            None => 0,
        };
        let password_require_current = match v.get("password_require_current") {
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| BAD)?,
            None => None,
        };
        let password_history = match v.get("password_history") {
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| BAD)?,
            None => None,
        };
        let password_reuse_interval = match v.get("password_reuse_interval") {
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| BAD)?,
            None => None,
        };
        let password_records = match v.get("password_records") {
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| BAD)?,
            None => Vec::new(),
        };
        let failed_login_attempts: u16 = match v.get("failed_login_attempts") {
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| BAD)?,
            None => 0,
        };
        require(failed_login_attempts <= 32767, BAD)?;
        let password_lock_time: i16 = match v.get("password_lock_time") {
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| BAD)?,
            None => 0,
        };
        require(password_lock_time >= -1, BAD)?;
        let metadata: Option<Value> = match v.get("metadata") {
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| BAD)?,
            None => None,
        };
        require(
            metadata.as_ref().is_none_or(Value::is_object),
            BAD,
        )?;
        let transport = match v["transport"].as_str() {
            Some("NONE") => TransportPolicy::None,
            Some("SSL") => TransportPolicy::Ssl,
            Some("X509") => TransportPolicy::X509,
            _ => {
                let (cipher, issuer, subject) =
                    serde_json::from_value(v["transport"].clone()).map_err(|_| BAD)?;
                TransportPolicy::Specified(TlsRequirements {
                    cipher,
                    issuer,
                    subject,
                })
            }
        };
        let mut user = Self {
            transport,
            verifier: serde_json::from_value(v.get("verifier").ok_or(BAD)?.clone())
                .map_err(|_| BAD)?,
            locked: v["locked"].as_bool().ok_or(BAD)?,
            max_user_connections: serde_json::from_value(v["connections"].clone())
                .map_err(|_| BAD)?,
            max_questions: hourly_limit("max_questions")?,
            max_updates: hourly_limit("max_updates")?,
            max_connections: hourly_limit("max_connections")?,
            password_expired,
            password_lifetime,
            password_changed,
            password_require_current,
            password_history,
            password_reuse_interval,
            password_records,
            failed_login_attempts,
            password_lock_time,
            metadata,
            defaults: serde_json::from_value(v["defaults"].clone()).map_err(|_| BAD)?,
            ..Default::default()
        };
        for entry in v["roles"].as_array().ok_or(BAD)? {
            let (key, delegate) = serde_json::from_value(entry.clone()).map_err(|_| BAD)?;
            require(user.roles.insert(key, delegate).is_none(), BAD)?;
        }
        for entry in v["grants"].as_array().ok_or(BAD)? {
            let (key, rights) = serde_json::from_value(entry.clone()).map_err(|_| BAD)?;
            require(user.grants.insert(key, rights).is_none(), BAD)?;
        }
        for entry in v["columns"].as_array().ok_or(BAD)? {
            let (key, rights) = serde_json::from_value(entry.clone()).map_err(|_| BAD)?;
            require(user.columns.insert(key, rights).is_none(), BAD)?;
        }
        for entry in v["routines"].as_array().ok_or(BAD)? {
            let (key, rights): (Scope, Vec<String>) =
                serde_json::from_value(entry.clone()).map_err(|_| BAD)?;
            let rights = rights
                .iter()
                .map(|v| routines::RIGHTS.into_iter().find(|r| r == v).ok_or(BAD))
                .collect::<std::result::Result<_, _>>()?;
            require(user.routine_grants.insert(key, rights).is_none(), BAD)?;
        }
        Ok((
            serde_json::from_value(v["account"].clone()).map_err(|_| BAD)?,
            user,
        ))
    }
}

impl Server {
    pub(crate) fn account_snapshot(&self) -> Value {
        let state = self.state.borrow();
        let users = state
            .users
            .iter()
            .filter(|(key, _)| Some(*key) != state.local_admin.as_ref())
            .map(|(key, user)| user.snapshot(key))
            .collect::<Vec<_>>();
        json!({"startup":state.local_admin,"users":users})
    }
    pub(crate) fn load_accounts(&self, image: &Value) -> Result<()> {
        let mut state = self.state.borrow_mut();
        let admin: Option<Account> =
            serde_json::from_value(image["startup"].clone()).map_err(|_| BAD)?;
        require(admin == state.local_admin, BAD)?;
        let mut users = BTreeMap::new();
        if let Some(key) = admin {
            users.insert(key.clone(), state.users.get(&key).ok_or(BAD)?.clone());
        }
        for entry in image["users"].as_array().ok_or(BAD)? {
            let (key, user) = User::from_snapshot(entry)?;
            require(users.insert(key, user).is_none(), BAD)?;
        }
        for (key, user) in &users {
            require(
                user.defaults.iter().all(|r| user.roles.contains_key(r))
                    && user.roles.keys().all(|r| users.contains_key(r))
                    && !roles::closure(&users, user.roles.keys().cloned()).contains(key),
                BAD,
            )?;
        }
        state.users = users;
        Ok(())
    }
    pub(crate) fn account_backup(&self) -> Self {
        let before = self.fork();
        let state = self.state.borrow();
        let mut backup = before.state.borrow_mut();
        backup.usage = state.usage.clone();
        backup.failed_logins = state.failed_logins.clone();
        drop(backup);
        drop(state);
        before
    }
    pub(crate) fn rollback_accounts(&self, prior: &Self) {
        let mut state = self.state.borrow_mut();
        let old = prior.state.borrow();
        state.users = old.users.clone();
        state.usage = old.usage.clone();
        state.failed_logins = old.failed_logins.clone();
        state.generation = old.generation;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_account_snapshot_defaults_password_policy_fields() {
        let account = ("legacy_user".to_owned(), "localhost".to_owned());
        let mut image = User::default().snapshot(&account);
        let fields = [
            "password_expired",
            "password_lifetime",
            "password_changed",
            "password_require_current",
            "password_history",
            "password_reuse_interval",
            "password_records",
            "failed_login_attempts",
            "password_lock_time",
        ];
        for field in fields {
            image.as_object_mut().unwrap().remove(field);
        }

        let (loaded_account, loaded) = User::from_snapshot(&image).unwrap();
        assert_eq!(loaded_account, account);
        assert!(!loaded.password_expired);
        assert_eq!(loaded.password_lifetime, None);
        assert_eq!(loaded.password_changed, 0);
        assert_eq!(loaded.password_require_current, None);
        assert_eq!(loaded.password_history, None);
        assert_eq!(loaded.password_reuse_interval, None);
        assert!(loaded.password_records.is_empty());
        assert_eq!(loaded.failed_login_attempts, 0);
        assert_eq!(loaded.password_lock_time, 0);
        assert_eq!(loaded.metadata, None);
    }

    #[test]
    fn account_snapshot_round_trips_object_metadata_and_rejects_non_objects() {
        let account = ("metadata_user".to_owned(), "localhost".to_owned());
        let mut user = User::default();
        user.metadata = Some(json!({"source": "test", "revision": 3}));
        let image = user.snapshot(&account);
        let (_, loaded) = User::from_snapshot(&image).unwrap();
        assert_eq!(loaded.metadata, user.metadata);

        let mut malformed = image;
        malformed["metadata"] = json!(["not", "an", "object"]);
        assert!(User::from_snapshot(&malformed).is_err());
    }
}
