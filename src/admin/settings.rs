use super::*;
// Defaults, writable range and whether each session inherits a private copy.
pub(super) const SETTINGS: &[(&str, i64, i64, i64, bool)] = &[
    ("read_only", 0, 0, 1, false),
    ("super_read_only", 0, 0, 1, false),
    ("sync_binlog", 1, 0, u32::MAX as i64, false),
    ("max_connections", 151, 1, 100000, false),
    ("max_execution_time", 0, 0, u32::MAX as i64, true),
    ("innodb_lock_wait_timeout", 50, 1, 1073741824, true),
    ("innodb_flush_log_at_trx_commit", 1, 0, 2, false),
    ("lock_wait_timeout", 31536000, 1, 31536000, true),
    ("wait_timeout", 28800, 1, 31536000, true),
    ("interactive_timeout", 28800, 1, 31536000, true),
    ("net_read_timeout", 30, 1, 31536000, true),
    ("net_write_timeout", 60, 1, 31536000, true),
    ("connect_timeout", 10, 2, 31536000, false),
    ("max_connect_errors", 100, 1, i64::MAX, false),
    ("max_allowed_packet", 67108864, 1024, 1073741824, false),
    ("group_concat_max_len", 1024, 4, i64::MAX, true),
    ("max_user_connections", 0, 0, u32::MAX as i64, false),
    ("long_query_time", 10, 0, 31536000, true),
    ("slow_query_log", 0, 0, 1, false),
    ("general_log", 0, 0, 1, false),
    ("innodb_print_all_deadlocks", 0, 0, 1, false),
    ("innodb_deadlock_detect", 1, 0, 1, false),
];
pub(super) fn session(name: &str) -> bool {
    SETTINGS
        .iter()
        .any(|(k, _, _, _, local)| *local && k.eq_ignore_ascii_case(name.trim_start_matches('@')))
}
pub(super) fn parse(key: &str, raw: &str) -> Result<i64> {
    let &(_, default, min, max, _) = SETTINGS
        .iter()
        .find(|(k, ..)| *k == key)
        .ok_or("1193 HY000 Unknown or immutable global variable")?;
    let n = match raw {
        "DEFAULT" => default,
        "ON" | "TRUE" if max == 1 => 1,
        "OFF" | "FALSE" if max == 1 => 0,
        _ => raw
            .parse()
            .map_err(|_| "1231 42000 Invalid variable value")?,
    };
    require(
        (min..=max).contains(&n),
        "1231 42000 Invalid variable value",
    )?;
    Ok(if key == "max_allowed_packet" {
        n / 1024 * 1024
    } else {
        n
    })
}
impl Database {
    pub(crate) fn inherit_variables(&mut self) {
        self.session_settings = self
            .server
            .state
            .borrow()
            .vars
            .iter()
            .filter(|(k, _)| session(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
    pub(super) fn session_value(&self, k: &str) -> Option<Cell> {
        self.session_settings
            .get(k)
            .cloned()
            .or_else(|| self.server.variable(k))
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_settings(&self, path: std::path::PathBuf) -> Result<()> {
        let mut state = self.server.state.borrow_mut();
        let mut config = BTreeMap::new();
        let err = "Invalid persisted configuration";
        match std::fs::read(&path) {
            Ok(bytes) => {
                let data: Value = serde_json::from_slice(&bytes).map_err(|_| err)?;
                require(data["format"] == "mylitedb-settings-1", err)?;
                for (k, v) in data["variables"].as_object().ok_or(err)? {
                    let n = parse(k, &v.as_i64().ok_or(err)?.to_string())?;
                    config.insert(k.clone(), Num(n));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(err.into()),
        }
        for key in config.keys() {
            if let Some(old) = state.vars.get(key).cloned() {
                state.boot.entry(key.clone()).or_insert(old);
            }
        }
        state.persisted = config;
        state.path = Some(path);
        drop(state);
        self.reload_persisted();
        Ok(())
    }
}
impl State {
    pub(super) fn persist(&mut self, next: BTreeMap<String, Cell>) -> Result<()> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = &self.path {
            use std::{fs, io::Write};
            let data = next
                .iter()
                .map(|(k, v)| match v {
                    Num(n) => (k, *n),
                    _ => unreachable!(),
                })
                .collect::<BTreeMap<_, _>>();
            let bytes = json!({"format":"mylitedb-settings-1","variables":data}).to_string();
            let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
            let err = "1231 HY000 Unable to persist server settings";
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
                .map_err(|_| err)?;
            let written = f.write_all(bytes.as_bytes()).and_then(|_| f.sync_all());
            drop(f);
            if written.and_then(|_| fs::rename(&tmp, path)).is_err() {
                let _ = fs::remove_file(tmp);
                return Err(err.into());
            }
        }
        self.persisted = next;
        Ok(())
    }
}
