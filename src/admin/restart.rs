use super::*;

// Only reset configurable defaults. Node identity, replication state and
// GTID history have their own lifetimes.
pub(super) fn defaults() -> BTreeMap<String, Cell> {
    let mut vars = BTreeMap::new();
    vars.insert("event_scheduler".into(), Text("OFF".into()));
    for (name, value) in [
        ("read_only", 0),
        ("local_infile", 0),
        ("log_bin_trust_function_creators", 0),
        ("automatic_sp_privileges", 1),
        ("super_read_only", 0),
        ("sync_binlog", 1),
        ("replica_net_timeout", 60),
        ("max_connections", 151),
        ("max_user_connections", 0),
        ("default_password_lifetime", 0),
        ("password_require_current", 0),
        ("password_history", 0),
        ("password_reuse_interval", 0),
        ("disconnect_on_expired_password", 1),
        ("default_week_format", 0),
        ("max_execution_time", 0),
        ("foreign_key_checks", 1),
        ("unique_checks", 1),
        ("innodb_lock_wait_timeout", 50),
        ("innodb_flush_log_at_trx_commit", 1),
    ] {
        vars.insert(name.into(), Num(value));
    }
    vars.insert("time_zone".into(), Text("SYSTEM".into()));
    vars
}

impl State {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn password_lifetime(&self) -> u16 {
        match self.vars.get("default_password_lifetime") {
            Some(Num(days)) => u16::try_from(*days).unwrap_or_default(),
            _ => 0,
        }
    }

    fn apply_global(&mut self, key: String, value: Cell, source: &'static str) {
        if key == "super_read_only" && value == Num(1) {
            self.vars.insert("read_only".into(), Num(1));
        }
        if key == "read_only" && value == Num(0) {
            self.vars.insert("super_read_only".into(), Num(0));
        }
        self.variable_sources.insert(key.clone(), source);
        self.vars.insert(key, value);
    }

    pub(super) fn set_runtime(&mut self, key: String, value: Cell) {
        self.apply_global(key, value, "DYNAMIC");
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Database {
    pub fn configure_expired_disconnect(&mut self, enabled: bool) {
        let mut state = self.server.state.borrow_mut();
        state.startup_disconnect = Some(enabled);
        state.apply_global(
            "disconnect_on_expired_password".into(),
            Num(enabled.into()),
            "COMMAND_LINE",
        );
    }

    pub fn restart_globals(&mut self) {
        let mut state = self.server.state.borrow_mut();
        state.variable_sources.clear();
        state.usage.clear();
        state.failed_logins.clear();
        if let Some(group) = state.group.as_mut() {
            group.reset_runtime();
            state.group_defaults(self.version);
        }
        state.vars.extend(defaults());
        // Persisted settings take precedence over explicit startup options.
        if let Some(enabled) = state.startup_disconnect {
            state.apply_global(
                "disconnect_on_expired_password".into(),
                Num(enabled.into()),
                "COMMAND_LINE",
            );
        }
        if state.replica_default {
            for key in ["read_only", "super_read_only"] {
                state.vars.insert(key.into(), Num(1));
            }
        }
        // These records were checked at SET time except PERSIST_ONLY time_zone,
        // which MySQL allows to contain an unavailable name. Retain that record
        // for inspection and leave the runtime default in place.
        for (key, stored) in state.persisted.clone() {
            if key.starts_with("group_replication_") {
                continue;
            }
            let value = match key.as_str() {
                "time_zone" => match temporal::session_zone(&stored) {
                    Ok(zone) => Text(zone),
                    Err(_) => continue,
                },
                "event_scheduler" => Text(stored),
                // Legacy storage-engine startup hint, not a modeled variable.
                "innodb_log_file_size" => continue,
                _ => match stored.as_str() {
                    "OFF" => Num(0),
                    "ON" => Num(1),
                    _ => match stored.parse() {
                        Ok(n) => Num(n),
                        Err(_) => continue,
                    },
                },
            };
            state.apply_global(key, value, "PERSISTED");
        }
        drop(state);
        self.reset();
    }
}

impl State {
    pub(super) fn persist(
        &mut self,
        change: impl FnOnce(&mut BTreeMap<String, String>),
    ) -> Result<()> {
        let mut next = self.persisted.clone();
        change(&mut next);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(store) = &self.store {
            store
                .save(&next)
                .map_err(|_| "1105 HY000 Failed to persist global variables")?;
        }
        self.persisted = next;
        Ok(())
    }
}
pub(super) fn bounds(key: &str, only: bool) -> Option<(i64, i64)> {
    let max = match key {
        "read_only"
        | "super_read_only"
        | "local_infile"
        | "password_require_current"
        | "automatic_sp_privileges"
        | "log_bin_trust_function_creators"
        | "foreign_key_checks"
        | "unique_checks" => 1,
        "password_history" | "password_reuse_interval" => u32::MAX as i64,
        "default_password_lifetime" => u16::MAX as i64,
        "disconnect_on_expired_password" if only => 1,
        "sync_binlog" => u32::MAX as i64,
        "replica_net_timeout" => 31536000,
        "innodb_flush_log_at_trx_commit" => 2,
        "max_connections" | "max_user_connections" => 100000,
        "innodb_lock_wait_timeout" => 1073741824,
        "default_week_format" => 7,
        "max_execution_time" => u32::MAX as i64,
        "innodb_log_file_size" if only => i64::MAX,
        _ => return None,
    };
    let min = i64::from(matches!(
        key,
        "max_connections"
            | "innodb_lock_wait_timeout"
            | "innodb_log_file_size"
            | "replica_net_timeout"
    ));
    Some((min, max))
}
