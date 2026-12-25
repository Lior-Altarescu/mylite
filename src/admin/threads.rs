use super::*;

// Only session-scoped variables belong here. Keep copied display values on
// the activity, never a database clone that would retain locks or GTID claims.
const SESSION_KEYS: &[&str] = &[
    "autocommit",
    "character_set_client",
    "character_set_connection",
    "character_set_results",
    "character_set_server",
    "collation_connection",
    "collation_server",
    "foreign_key_checks",
    "gtid_next",
    "innodb_lock_wait_timeout",
    "interactive_timeout",
    "auto_increment_increment",
    "net_write_timeout",
    "max_allowed_packet",
    "default_week_format",
    "max_execution_time",
    "max_user_connections",
    "sql_log_bin",
    "sql_mode",
    "time_zone",
    "transaction_isolation",
    "transaction_read_only",
    "unique_checks",
    "wait_timeout",
];

impl Database {
    pub(crate) fn refresh_thread_settings(&self) {
        let values = SESSION_KEYS
            .iter()
            .filter_map(|&key| {
                self.variable(key)
                    .map(|value| (key, Self::variable_text(key, value)))
            })
            .collect();
        self.server.activity.borrow_mut().settings = values;
    }

    pub(crate) fn refresh_thread_diagnostics(&self) {
        let mut a = self.server.activity.borrow_mut();
        a.errors = u16::from(self.has_error);
        a.warnings = self.warning_count();
        a.owned = self.owned_gtids(false);
    }

    pub(crate) fn thread_ids(&self) -> BTreeSet<i64> {
        self.server
            .state
            .borrow()
            .sessions
            .iter()
            .filter_map(Weak::upgrade)
            .map(|a| i64::from(a.borrow().id))
            .collect()
    }
}

impl State {
    pub(super) fn thread_rows(&self, status: bool) -> Vec<Row> {
        let mut rows = Vec::new();
        for session in self.sessions.iter().filter_map(Weak::upgrade) {
            let a = session.borrow();
            let mut push = |key: &str, value: String| {
                rows.push(vec![Num(a.id.into()), Text(key.into()), Text(value)])
            };
            if status {
                push("Questions", a.questions.to_string());
                push("Ssl_cipher", a.tls_cipher.clone());
                push("Ssl_version", a.tls_version.clone());
            } else {
                for (key, value) in &a.settings {
                    push(key, value.clone());
                }
                push("gtid_owned", a.owned.clone());
                push("error_count", a.errors.to_string());
                push("warning_count", a.warnings.to_string());
            }
        }
        rows
    }
}
