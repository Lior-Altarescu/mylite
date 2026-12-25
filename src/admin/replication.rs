use super::*;

// Configuration and runtime information are local to the replica. Never
// include source passwords in the snapshot used by performance_schema.
#[derive(Clone)]
#[cfg_attr(
    not(target_arch = "wasm32"),
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct SourceOptions {
    pub channel: String,
    pub user: String,
    pub auto_position: bool,
    pub connect_retry: u32,
    pub retry_count: u64,
    pub heartbeat_ms: u32,
    pub get_public_key: bool,
    pub ssl: Option<bool>,
}

impl Default for SourceOptions {
    fn default() -> Self {
        Self {
            channel: String::new(),
            user: String::new(),
            auto_position: false,
            connect_retry: 60,
            retry_count: 10,
            heartbeat_ms: 30_000,
            get_public_key: false,
            ssl: None,
        }
    }
}

pub struct ReplicationStatus {
    pub options: SourceOptions,
    pub host: String,
    pub port: u16,
    pub uuid: String,
    pub delay: u64,
    pub receiver: bool,
    pub running: bool,
    pub error: String,
    pub io_errno: u32,
    pub received: String,
}

pub(super) const CONNECTION: &[&str] = &[
    "CHANNEL_NAME",
    "HOST",
    "PORT",
    "USER",
    "NETWORK_INTERFACE",
    "AUTO_POSITION",
    "SSL_ALLOWED",
    "SSL_CA_FILE",
    "SSL_CA_PATH",
    "SSL_CERTIFICATE",
    "SSL_CIPHER",
    "SSL_KEY",
    "SSL_VERIFY_SERVER_CERTIFICATE",
    "SSL_CRL_FILE",
    "SSL_CRL_PATH",
    "CONNECTION_RETRY_INTERVAL",
    "CONNECTION_RETRY_COUNT",
    "HEARTBEAT_INTERVAL",
    "TLS_VERSION",
    "PUBLIC_KEY_PATH",
    "GET_PUBLIC_KEY",
    "NETWORK_NAMESPACE",
    "COMPRESSION_ALGORITHM",
    "ZSTD_COMPRESSION_LEVEL",
    "TLS_CIPHERSUITES",
    "SOURCE_CONNECTION_AUTO_FAILOVER",
    "GTID_ONLY",
];

pub(super) const APPLIER: &[&str] = &[
    "CHANNEL_NAME",
    "DESIRED_DELAY",
    "PRIVILEGE_CHECKS_USER",
    "REQUIRE_ROW_FORMAT",
    "REQUIRE_TABLE_PRIMARY_KEY_CHECK",
    "ASSIGN_GTIDS_TO_ANONYMOUS_TRANSACTIONS_TYPE",
    "ASSIGN_GTIDS_TO_ANONYMOUS_TRANSACTIONS_VALUE",
    "APPLIER_VERSION",
    "APPLIER_WORKER_COUNT",
    "APPLIER_EVENT_MEMORY_LIMIT",
];

impl ReplicationStatus {
    pub(super) fn connection_row(&self, version: Version) -> Row {
        let opt = &self.options;
        let yes_no = |value: bool| Text(if value { "YES" } else { "NO" }.into());
        let empty = || Text(String::new());
        let mut row = vec![
            Text(opt.channel.clone()),
            Text(self.host.clone()),
            Num(self.port.into()),
            Text(opt.user.clone()),
            empty(),
            Text(u8::from(opt.auto_position).to_string()),
            yes_no(opt.ssl.unwrap_or(!matches!(version, Version::V84))),
        ];
        row.extend((0..5).map(|_| empty()));
        row.extend([
            yes_no(false),
            empty(),
            empty(),
            Num(opt.connect_retry.into()),
            i64::try_from(opt.retry_count)
                .map(Num)
                .unwrap_or(Cell::Unsigned(opt.retry_count)),
            Cell::Real(rust_decimal::Decimal::new(opt.heartbeat_ms.into(), 3)),
            empty(),
            empty(),
            yes_no(opt.get_public_key),
            empty(),
            Text("uncompressed".into()),
            Num(3),
            Null,
            Text("0".into()),
            Text("0".into()),
        ]);
        row
    }

    pub(super) fn applier_row(&self, modern: bool) -> Row {
        let mut row = vec![
            Text(self.options.channel.clone()),
            Num(self.delay as i64),
            Null,
            Text("NO".into()),
            Text("STREAM".into()),
            Text("OFF".into()),
            Null,
        ];
        if modern {
            row.extend([Num(1), Num(4), Num(1_073_741_824)]);
        }
        row
    }
}

pub(super) const HEARTBEAT_TIMEOUT: &str = "The requested value for the heartbeat period exceeds the value of `replica_net_timeout' seconds. A sensible value for the period should be less than the timeout.";

#[cfg(not(target_arch = "wasm32"))]
impl Database {
    pub fn replica_net_timeout(&self) -> u32 {
        match self.server.variable("replica_net_timeout") {
            Some(Num(n)) => n as u32,
            _ => 60,
        }
    }

    pub fn heartbeat_warning(&mut self, seconds: f32) {
        let warning = if seconds > 0.0 && seconds < 0.001 {
            Some((1703, "The requested value for the heartbeat period is less than 1 millisecond. The value is reset to 0, meaning that heartbeating will effectively be disabled.".into()))
        } else if seconds > self.replica_net_timeout() as f32 {
            Some((1704, HEARTBEAT_TIMEOUT.into()))
        } else {
            None
        };
        self.replication_diagnostics(warning);
    }
}
