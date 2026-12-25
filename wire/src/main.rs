// Local test transport. Unix sockets use a private directory and TCP uses authenticated loopback.
// Socket workers move packets only. A single owner interleaves database sessions.
use mylite::Database;
use serde_json::{json, Value};
#[cfg(unix)]
use std::os::unix::{fs::DirBuilderExt, net::UnixListener};
use std::{
    collections::HashMap,
    io::BufRead,
    io::{self, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    sync::atomic::{AtomicU32, Ordering},
    sync::mpsc,
    thread,
};
mod attributes;
use attributes::{CLIENT_QUERY_ATTRIBUTES, PARAMETER_COUNT_AVAILABLE};
mod binlog;
mod cluster;
mod codec;
mod compression;
mod load;
mod tls;
use cluster::{Cluster, Node};
use codec::*;
type Result<T> = std::result::Result<T, String>;
type Packets = Vec<Vec<u8>>;
#[derive(Default)]
struct StatementState {
    purge: bool,
    boolean_setting: bool,
    types: Vec<u16>,
    chunks: HashMap<usize, Vec<u8>>,
    deferred_error: Option<&'static str>,
    cursor: Option<std::vec::IntoIter<Vec<u8>>>,
}
impl StatementState {
    fn clear_data(&mut self) {
        self.chunks.clear();
        self.deferred_error = None;
    }
}
// Only the owning Node process can arm a checkpoint. The next command
// must match the import session's exact commit or reconstructed DDL.
struct ImportCheckpoint {
    origin: Option<(String, u64)>,
    channel: String,
    previous: Value,
    next: Value,
    sql: String,
}
struct Client {
    checkpoint: Option<ImportCheckpoint>,
    reply: mpsc::SyncSender<Packets>,
    node: usize,
    socket: Option<std::sync::Arc<TcpStream>>,
    salt: [u8; 20],
    switched: Option<(String, String, u8, bool)>,
    db: Database,
    statements: HashMap<u32, StatementState>,
    local_files: bool,
    upload: Option<load::Plan>,
    follower: Option<binlog::Follower>,
    registration: Option<std::rc::Rc<Value>>,
    ready: bool,
    found_rows: bool,
    multi_results: bool,
    ps_multi_results: bool,
    query_attributes: bool,
    deprecate_eof: bool,
    handles_expired: bool,
    connect_attrs: bool,
    pending_attrs: Vec<(String, String)>,
}
impl Client {
    fn finish_execute(&mut self, packet: &[u8]) {
        // Retain chunks across internal lock/GTID retries only.
        if let [23, a, b, c, d, ..] = packet {
            if let Some(state) = self
                .statements
                .get_mut(&u32::from_le_bytes([*a, *b, *c, *d]))
            {
                state.clear_data();
            }
        }
    }
    fn status(&self) -> u16 {
        u16::from(self.db.in_transaction())
            | (u16::from(self.db.autocommit()) << 1)
            | (u16::from(self.db.in_read_only_transaction()) << 13)
    }
    fn request(&mut self, data: &[u8], cluster: &mut Cluster, more: bool) -> Result<Packets> {
        let mut input = Reader(data);
        if let Some((name, schema, charset, full)) = self.switched.take() {
            if !full && self.db.encrypted_transport() && !data.is_empty() {
                return Ok(self.request_full_auth(&name, &schema, charset));
            }
            if self.ready {
                return self.change_user(cluster, &name, &schema, charset, data, full);
            }
            if full {
                self.db.login_over_tls(&name, data)?;
            } else {
                self.db.login(&name, &self.salt, data)?;
            }
            self.use_schema(&schema)?;
            self.ready = true;
            let success = ok(0, 0, self.status());
            return Ok(if full {
                vec![success]
            } else {
                vec![vec![1, 3], success]
            });
        }
        if !self.ready {
            let flags = input.number(4)?;
            input.take(4)?;
            let charset = input.number(1)? as u8;
            input.take(23)?;
            self.db.configure_client(flags & 2 != 0, charset);
            self.handles_expired = flags & u64::from(CLIENT_CAN_HANDLE_EXPIRED_PASSWORDS) != 0;
            self.db.allow_expired_login(self.handles_expired);
            self.found_rows = flags & 2 != 0;
            self.multi_results = flags & u64::from(CLIENT_MULTI_RESULTS) != 0;
            self.ps_multi_results = flags & u64::from(CLIENT_PS_MULTI_RESULTS) != 0;
            self.db.set_multi_results(self.multi_results);
            self.local_files = flags & u64::from(load::CLIENT_LOCAL_FILES) != 0;
            self.deprecate_eof = flags & u64::from(CLIENT_DEPRECATE_EOF) != 0;
            self.query_attributes = flags & u64::from(CLIENT_QUERY_ATTRIBUTES) != 0;
            let name = input.string0()?;
            let size = input.number(1)? as usize;
            let password = input.take(size)?;
            let schema = if flags & 8 != 0 { input.string0()? } else { "" };
            self.connect_attrs = flags & u64::from(attributes::CLIENT_CONNECT_ATTRS) != 0;
            if self.connect_attrs {
                if flags & (1 << 19) != 0 {
                    input.string0()?;
                }
                self.db.set_connect_attrs(input.connection_attributes()?);
            }
            let tcp = cluster.0[self.node].port != 0;
            if tcp {
                // MySQL 8.4 requires plugin negotiation even for older protocol 4.1 clients.
                const CLIENT_PLUGIN_AUTH: u64 = 1 << 19;
                if flags & CLIENT_PLUGIN_AUTH == 0 {
                    return Err("1251 08004 Client does not support authentication protocol requested by server; consider upgrading MySQL client".into());
                }
                if size == 20 {
                    return Ok(self.switch_auth(name, schema, charset));
                }
                if size != 0 && password != [0] && self.db.encrypted_transport() {
                    return Ok(self.request_full_auth(name, schema, charset));
                }
                self.db.login(name, &self.salt, password)?;
            } else if !password.is_empty() && password != [0] {
                return Err("1045 28000 Test socket accepts no password".into());
            }
            self.use_schema(schema)?;
            self.ready = true;
            let mut packets = vec![];
            if tcp && size > 0 && password != [0] {
                packets.push(vec![1, 3])
            }
            packets.push(ok(0, 0, self.status()));
            return Ok(packets);
        }
        let cmd = input.number(1)?;
        if self.db.password_restricted() && !matches!(cmd, 1 | 14 | 17) {
            if cmd != 3 {
                return Err("1820 HY000 You must reset your password using ALTER USER statement before executing this statement.".into());
            }
            self.db.reset_expired_password(input.text()?)?;
            return Ok(vec![ok(0, 0, self.status())]);
        }
        let mut open_cursor = None;
        let mut result = match cmd {
            21 => {
                if !self.db.has_global_privilege("REPLICATION SLAVE") {
                    return Err("1227 42000 Access denied".into());
                }
                // COM_REGISTER_REPLICA. Never retain the reported credentials.
                let id = input.number(4)? as u32;
                let len = input.number(1)?;
                let host = Reader(input.take(len as usize)?).text()?;
                for _ in 0..2 {
                    let len = input.number(1)?;
                    input.take(len as usize)?;
                }
                let port = input.number(2)?;
                input.number(4)?; // obsolete recovery rank
                let source = input.number(4)?;
                if !input.0.is_empty() {
                    return Err("1835 HY000 Malformed communication packet".into());
                }
                let uuid = self
                    .db
                    .session_user_variable("@replica_uuid")
                    .or_else(|| self.db.session_user_variable("@slave_uuid"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let source = if source == 0 {
                    self.node as u64 + 1
                } else {
                    source
                };
                let row = std::rc::Rc::new(json!([id, host, port, source, uuid]));
                let registry = &mut cluster.0[self.node].registered;
                registry.retain(|_, weak| weak.strong_count() != 0);
                registry.insert(id, std::rc::Rc::downgrade(&row));
                self.registration = Some(row);
                return Ok(vec![ok(0, 0, self.status())]);
            }
            18 | 30 => {
                if !self.db.has_global_privilege("REPLICATION SLAVE") {
                    return Err("1227 42000 Access denied".into());
                }
                let heartbeat = self
                    .db
                    .session_user_variable("@source_heartbeat_period")
                    .or_else(|| self.db.session_user_variable("@master_heartbeat_period"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                // A registered replica verifies the initial synthetic Rotate
                // before reading the format description. Raw readers use its
                // entire payload as the filename.
                let checksum = self.registration.is_some()
                    && ["@source_binlog_checksum", "@master_binlog_checksum"]
                        .iter()
                        .any(|key| {
                            self.db.session_user_variable(key).and_then(Value::as_str)
                                == Some("CRC32")
                        });
                let node = &cluster.0[self.node];
                let (packets, follower) = if cmd == 30 {
                    node.binlog
                        .borrow()
                        .auto_dump(input, checksum, heartbeat, node.local_gtid())?
                } else {
                    node.binlog.borrow().dump(input, checksum, heartbeat)?
                };
                self.follower = follower;
                return Ok(packets);
            }
            2 => {
                self.use_schema(input.text()?)?;
                json!({})
            }
            3 if input
                .text()?
                .split_whitespace()
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case("LOAD")) =>
            {
                let mut plan = load::Plan::parse(input.text()?)?;
                if !self.local_files {
                    return Err(load::DISABLED.into());
                }
                plan.validate(&mut self.db)?;
                let mut request = vec![251];
                request.extend(plan.label.as_bytes());
                self.upload = Some(plan);
                return Ok(vec![request]);
            }
            3 => match cluster.command(self.node, input.text()?, &mut self.db)? {
                Some(result) => result,
                None => self.db.wire_query(input.text()?, |db, id, args| {
                    cluster.execute_purge(self.node, db, id, args)
                })?,
            },
            9 => return Ok(vec![self.db.wire_statistics().into_bytes()]),
            14 => json!({}),
            27 => {
                let option = input.number(2)?;
                if option > 1 || !input.0.is_empty() {
                    return Err("1047 08S01 Unknown command".into());
                }
                return Ok(vec![terminator(self.status(), 0, self.deprecate_eof)]);
            }
            17 if cluster.0[self.node].port != 0 => {
                let name = input.string0()?;
                let size = input.number(1)? as usize;
                let password = input.take(size)?;
                let schema = input.string0()?;
                let charset = input.number(2)? as u8;
                if self.connect_attrs {
                    input.string0()?;
                    self.pending_attrs = input.connection_attributes()?;
                }
                if size > 0 {
                    self.salt = new_salt().ok_or("1105 HY000 Could not create login challenge")?;
                    return Ok(self.switch_auth(name, schema, charset));
                }
                return self.change_user(cluster, name, schema, charset, password, false);
            }
            31 => {
                self.db.reset_connection();
                self.statements.clear();
                self.registration = None;
                json!({})
            }
            22 => {
                let id = self.db.prepare(input.text()?)?;
                let n = self.db.parameter_count(id)? as usize;
                let variable = self.db.prepared_log_variable(id);
                self.statements.insert(
                    id,
                    StatementState {
                        purge: variable == Some("gtid_purged"),
                        boolean_setting: matches!(
                            variable,
                            Some("sql_log_bin" | "foreign_key_checks" | "unique_checks")
                        ),
                        ..Default::default()
                    },
                );
                let mut p = vec![0];
                p.extend(id.to_le_bytes());
                let cols: Vec<_> = if let Some(fields) = self.db.prepared_fields(id) {
                    fields
                        .iter()
                        .map(|f| {
                            field_packet(
                                f["name"].as_str().unwrap_or(""),
                                f["type"].as_u64().unwrap_or(253) as u8,
                                false,
                                f,
                            )
                        })
                        .collect()
                } else {
                    self.db
                        .prepared_columns(id)
                        .into_iter()
                        .map(|(name, ty)| column(&name, ty))
                        .collect()
                };
                p.extend((cols.len() as u16).to_le_bytes());
                p.extend((n as u16).to_le_bytes());
                p.extend([0; 3]);
                let mut packets = vec![p];
                if n > 0 {
                    let parameter = if variable.is_some() {
                        field_packet("?", 253, false, &json!({"charset":self.db.wire_charset()}))
                    } else {
                        column("?", 253)
                    };
                    for _ in 0..n {
                        packets.push(parameter.clone())
                    }
                    if !self.deprecate_eof {
                        packets.push(eof(self.status()));
                    }
                }
                if !cols.is_empty() {
                    packets.extend(cols);
                    if !self.deprecate_eof {
                        packets.push(eof(self.status()));
                    }
                }
                return Ok(packets);
            }
            25 => {
                let id = input.number(4)? as u32;
                self.statements.remove(&id);
                let _ = self.db.release(id);
                return Ok(vec![]);
            }
            24 => {
                // SEND_LONG_DATA never replies. Defer parameter errors until EXECUTE.
                if let (Ok(id), Ok(index)) = (input.number(4), input.number(2)) {
                    let id = id as u32;
                    if let Some(state) = self.statements.get_mut(&id) {
                        if index >= self.db.parameter_count(id)? as u64 {
                            state.deferred_error = Some(
                                "1210 HY000 Incorrect arguments to mysqld_stmt_send_long_data",
                            );
                        } else if state.deferred_error.is_none() {
                            let bytes = state.chunks.entry(index as usize).or_default();
                            if input.0.len() > MESSAGE_MAX - bytes.len() {
                                state.deferred_error =
                                    Some("1105 HY000 Parameter exceeds max_allowed_packet");
                            } else {
                                bytes.extend_from_slice(input.0);
                            }
                        }
                    }
                }
                return Ok(vec![]);
            }
            26 => {
                let id = input.number(4)? as u32;
                self.db.parameter_count(id)?;
                if let Some(state) = self.statements.get_mut(&id) {
                    state.clear_data();
                    state.cursor = None;
                }
                json!({})
            }
            28 => {
                let id = input.number(4)? as u32;
                let count = input.number(4)? as usize;
                let status = self.status();
                let state = self
                    .statements
                    .get_mut(&id)
                    .ok_or("1243 HY000 Unknown prepared statement handler")?;
                let cursor = state
                    .cursor
                    .as_mut()
                    .ok_or("1421 HY000 Statement has no open cursor")?;
                let mut rows: Packets = cursor.by_ref().take(count).collect();
                let last = rows.len() < count;
                if last {
                    state.cursor = None;
                }
                rows.push(terminator(
                    status | if last { 128 } else { 64 },
                    0,
                    self.deprecate_eof,
                ));
                return Ok(rows);
            }
            23 => {
                let id = input.number(4)? as u32;
                let flags = input.number(1)?;
                input.take(4)?;
                let n = self.db.parameter_count(id)? as usize;
                let state = self
                    .statements
                    .get_mut(&id)
                    .ok_or("1243 HY000 Unknown prepared statement handler")?;
                state.cursor = None;
                if let Some(message) = state.deferred_error {
                    return Err(message.into());
                }
                let counted = self.query_attributes && flags & PARAMETER_COUNT_AVAILABLE != 0;
                let total = if self.query_attributes && (counted || n > 0) {
                    input.binding_count()?
                } else {
                    n
                };
                if total < n {
                    return Err("1210 HY000 Incorrect arguments to COM_STMT_EXECUTE".into());
                }
                let flags = if counted {
                    flags & !PARAMETER_COUNT_AVAILABLE
                } else {
                    flags
                };
                if flags == 1 {
                    open_cursor = Some(id);
                } else if flags != 0 {
                    return Err("1235 42000 Unsupported cursor type".into());
                }
                let mut args = Vec::with_capacity(n);
                if total > 0 {
                    let nulls = input.take(total.div_ceil(8))?;
                    let types = &mut state.types;
                    if input.number(1)? != 0 {
                        *types = (0..total)
                            .map(|_| input.binding_type(self.query_attributes))
                            .collect::<Result<_>>()?;
                    }
                    if types.len() != total {
                        return Err("1210 HY000 Missing parameter types".into());
                    }
                    for (i, &ty) in types.iter().enumerate() {
                        if i >= n {
                            if nulls[i / 8] & (1 << (i % 8)) == 0 {
                                input.skip_attribute(ty)?
                            }
                            continue;
                        }
                        args.push(if let Some(bytes) = state.chunks.get(&i) {
                            if !matches!(ty & 255, 15 | 249..=254) {
                                return Err(
                                    "1210 HY000 Incorrect arguments to mysqld_stmt_execute".into(),
                                );
                            }
                            mylite::wire_string(bytes)
                        } else if nulls[i / 8] & (1 << (i % 8)) != 0 {
                            Value::Null
                        } else {
                            let value = input.param(ty)?;
                            // Keep integral DOUBLEs distinct from integer bindings for SET.
                            if state.boolean_setting && ty & 255 == 5 {
                                json!(value.as_f64())
                            } else {
                                value
                            }
                        });
                    }
                }
                let mut result = if state.purge {
                    cluster.execute_purge(self.node, &mut self.db, id, &args)?
                } else {
                    self.db.execute_prepared(id, &args, false)?
                };
                if result.get("columns").is_some() {
                    result["column_types"] = json!(self
                        .db
                        .prepared_columns(id)
                        .iter()
                        .map(|(_, ty)| ty)
                        .collect::<Vec<_>>());
                }
                result
            }
            _ => return Err("1047 08S01 Unknown command".into()),
        };
        if !self.found_rows && result.get("changedRows").is_some() {
            result["affectedRows"] = result["changedRows"].clone();
        }
        // A CALL ends with its own OK, even inside a multi-statement batch.
        let mut packets = Vec::new();
        if let Some(sets) = result
            .get_mut("procedure_results")
            .and_then(Value::as_array_mut)
        {
            open_cursor = None;
            for set in sets.drain(..) {
                packets.extend(encode(
                    set,
                    cmd == 23,
                    self.status() | 8,
                    0,
                    self.deprecate_eof,
                )?);
            }
        }
        if cmd == 23 && self.ps_multi_results {
            if let Some(out) = result.get_mut("procedure_out") {
                open_cursor = None;
                out["out_parameters"] = json!(true);
                packets.extend(encode(
                    out.take(),
                    true,
                    self.status(),
                    0,
                    self.deprecate_eof,
                )?);
            }
        }
        // GET DIAGNOSTICS retains previous conditions but reports only new ones.
        let warnings = result
            .get("diagnostic_warnings")
            .and_then(Value::as_u64)
            .map_or_else(|| self.db.warning_count(), |n| n as u16);
        packets.extend(encode(
            result,
            cmd == 23,
            self.status() | if more { 8 } else { 0 },
            warnings,
            self.deprecate_eof && open_cursor.is_none(),
        )?);
        if let Some(id) = open_cursor.filter(|_| packets.len() > 1) {
            // Keep the metadata response and materialize a read-only snapshot.
            let end = packets
                .iter()
                .position(|p| p.len() == 5 && p[0] == 254)
                .ok_or("1105 HY000 Missing cursor metadata")?;
            let mut rows = packets.split_off(end + 1);
            rows.pop();
            packets[end] = terminator(self.status() | 64, 0, self.deprecate_eof);
            self.statements.get_mut(&id).unwrap().cursor = Some(rows.into_iter());
        }
        Ok(packets)
    }
    fn request_full_auth(&mut self, name: &str, schema: &str, charset: u8) -> Packets {
        self.switched = Some((name.into(), schema.into(), charset, true));
        vec![vec![1, 4]]
    }
    fn switch_auth(&mut self, name: &str, schema: &str, charset: u8) -> Packets {
        self.switched = Some((name.into(), schema.into(), charset, false));
        let mut switch = b"\xfecaching_sha2_password\0".to_vec();
        switch.extend(self.salt);
        switch.push(0);
        vec![switch]
    }
    fn change_user(
        &mut self,
        cluster: &mut Cluster,
        name: &str,
        schema: &str,
        charset: u8,
        response: &[u8],
        full: bool,
    ) -> Result<Packets> {
        // Verify both credentials and database access before replacing the old session.
        let mut next = cluster.0[self.node].db.session()?;
        next.enable_wire_columns();
        next.set_multi_results(self.multi_results);
        next.configure_client(self.found_rows, charset);
        next.allow_expired_login(self.handles_expired);
        next.copy_tls_status(&self.db);
        next.set_connect_attrs(std::mem::take(&mut self.pending_attrs));
        next.set_connection_id(self.db.session_identifier());
        if full {
            next.login_over_tls(name, response)?;
        } else {
            next.login(name, &self.salt, response)?;
        }
        if !schema.is_empty() {
            next.check_schema(schema)?;
            next.use_schema(schema)?;
        }
        self.db.reset();
        self.db = next;
        self.statements.clear();
        self.registration = None;
        let mut packets = vec![];
        if !full && !response.is_empty() {
            packets.push(vec![1, 3]);
        }
        packets.push(ok(0, 0, self.status()));
        Ok(packets)
    }
    fn use_schema(&mut self, n: &str) -> Result<()> {
        if n.is_empty() {
            Ok(())
        } else {
            self.db.check_schema(n)?;
            self.db.use_schema(n)
        }
    }
}
enum Request {
    Connect(
        u32,
        usize,
        [u8; 20],
        Option<std::sync::Arc<TcpStream>>,
        mpsc::SyncSender<Packets>,
    ),
    Secure(u32, String, String, Option<mylite::PeerCertificate>),
    Control(Value),
    Stop,
    Packet(u32, Vec<u8>, bool),
    Upload(u32, Vec<u8>, bool),
    Follow(u32),
    Close(u32),
}
fn worker(
    mut stream: impl Read + Write + 'static,
    tls: Option<tls::Config>,
    salt: [u8; 20],
    id: u32,
    version: &str,
    tx: &mpsc::SyncSender<Request>,
    rx: mpsc::Receiver<Packets>,
    peer: Option<std::sync::Arc<TcpStream>>,
) -> io::Result<()> {
    write_packet(&mut stream, 0, &greeting(version, id, &salt, tls.is_some()))?;
    let login = tls::negotiate(stream, tls)?;
    if !login.cipher.is_empty() {
        tx.send(Request::Secure(
            id,
            login.cipher,
            login.version,
            login.client_certificate,
        ))
        .map_err(|_| io::Error::other("Server stopped"))?;
    }
    let mut initial = Some(login.packet);
    let mut stream = compression::Transport::new(login.stream);
    let mut compress = false;
    let mut handshake = true;
    let mut multi = None;
    let mut attributes_enabled = false;
    let mut output = Vec::with_capacity(4096);
    loop {
        if compress && !handshake {
            stream.begin_command();
        }
        let (mut seq, mut body) = match initial.take() {
            Some(packet) => packet,
            None => read_packet(&mut stream)?,
        };
        if body.is_empty() && !handshake {
            return Ok(());
        }
        if !handshake && body[0] == 1 {
            return Ok(());
        }

        if handshake && multi.is_none() {
            compress = body
                .first()
                .is_some_and(|flags| flags & compression::CLIENT_COMPRESS != 0);
            attributes_enabled = body
                .get(3)
                .is_some_and(|b| b & (CLIENT_QUERY_ATTRIBUTES >> 24) as u8 != 0);
            multi = Some(body.get(2).is_some_and(|flags| flags & 1 != 0));
        }
        if !handshake && attributes_enabled && body[0] == 3 {
            if let Err(message) = attributes::strip_query_header(&mut body) {
                write_packet(&mut stream, seq.wrapping_add(1), &error(&message))?;
                continue;
            }
        }
        // COM_SET_OPTION changes only subsequent COM_QUERY commands.
        if !handshake && matches!(body.as_slice(), [27, 0 | 1, 0]) {
            multi = Some(body[1] == 0);
        }
        let mut batch = Vec::new();
        if !handshake && multi == Some(true) && body[0] == 3 && body.contains(&b';') {
            if let Ok(sql) = std::str::from_utf8(&body[1..]) {
                for part in mylite::split_batch(sql) {
                    let mut packet = vec![3];
                    packet.extend_from_slice(part.as_bytes());
                    batch.push(packet);
                }
            }
        }
        if batch.is_empty() {
            batch.push(body);
        }
        // Dispatch separately so locks, GTID waits and commits remain per statement.
        let count = batch.len();
        for (index, packet) in batch.into_iter().enumerate() {
            let dump = !handshake && matches!(packet.first(), Some(18 | 30));
            let query = !handshake && packet.first() == Some(&3);
            let authenticating = handshake || packet.first() == Some(&17);
            if tx
                .send(Request::Packet(id, packet, index + 1 < count))
                .is_err()
            {
                return Ok(());
            }
            let Ok(packets) = rx.recv() else {
                return Ok(());
            };
            let packets = if query && packets.len() == 1 && packets[0].first() == Some(&251) {
                seq = write_packet(&mut stream, seq.wrapping_add(1), &packets[0])?;
                let bytes = load::receive(&mut stream, &mut seq, compress)?;
                if tx
                    .send(Request::Upload(id, bytes, index + 1 < count))
                    .is_err()
                {
                    return Ok(());
                }
                let Ok(response) = rx.recv() else {
                    return Ok(());
                };
                response
            } else {
                packets
            };
            let failed = packets.last().is_some_and(|p| p.first() == Some(&255));
            // Coalesce the headers, metadata and rows of short results into one send.
            // Bound the staging buffer when callers request large tables.
            output.clear();
            for p in &packets {
                seq = seq.wrapping_add(1);
                if output.len() + 4 + p.len() > 65536 {
                    stream.write_all(&output)?;
                    output.clear();
                }
                seq = if p.len() > 65532 {
                    write_packet(&mut stream, seq, p)?
                } else {
                    write_packet(&mut output, seq, p)?
                };
            }
            stream.write_all(&output)?;
            if dump && packets.last().is_some_and(|p| p.first() == Some(&0)) {
                let Some(peer) = &peer else {
                    return Ok(());
                };
                let timeout = peer.read_timeout()?;
                peer.set_read_timeout(Some(std::time::Duration::from_millis(40)))?;
                loop {
                    if tx.send(Request::Follow(id)).is_err() {
                        return Ok(());
                    }
                    let Ok(batch) = rx.recv() else {
                        return Ok(());
                    };
                    if batch.is_empty() {
                        // No SQL commands are legal on a streaming connection.
                        // Wait for a peer close without consuming any bytes.
                        match peer.peek(&mut [0]) {
                            Ok(_) => return Ok(()),
                            Err(e)
                                if matches!(
                                    e.kind(),
                                    io::ErrorKind::TimedOut
                                        | io::ErrorKind::WouldBlock
                                        | io::ErrorKind::Interrupted
                                ) =>
                            {
                                continue
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    let finished = batch.last().is_some_and(|p| p.first() == Some(&254));
                    for p in batch {
                        seq = write_packet(&mut stream, seq.wrapping_add(1), &p)?;
                        if p.first() == Some(&255) {
                            return Ok(());
                        }
                    }
                    if finished {
                        peer.set_read_timeout(timeout)?;
                        break;
                    }
                }
            }
            if failed {
                if handshake {
                    return Ok(());
                }
                break;
            }
            handshake = authenticating
                && packets
                    .first()
                    .is_some_and(|p| p.first() == Some(&254) || p.as_slice() == [1, 4]);
        }
    }
}
fn new_salt() -> Option<[u8; 20]> {
    let mut salt = [0; 20];
    // MySQL challenges are non-NUL ASCII. Connector/J reads the seed as
    // text before converting it back to bytes for caching_sha2_password.
    let mut remaining = &mut salt[..];
    while !remaining.is_empty() {
        getrandom::fill(remaining).ok()?;
        let mut used = 0;
        for i in 0..remaining.len() {
            let byte = remaining[i] & 0x7f;
            if byte != 0 && byte != b'$' {
                remaining[used] = byte;
                used += 1;
            }
        }
        remaining = &mut remaining[used..];
    }
    Some(salt)
}
fn accept<T: Read + Write + Send + 'static>(
    stream: T,
    socket: Option<TcpStream>,
    tls: Option<tls::Config>,
    node: usize,
    release: &'static str,
    tx: mpsc::SyncSender<Request>,
) {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let Some(salt) = new_salt() else {
        return;
    };
    // The listener must be able to exit even when the owner queue is full.
    thread::spawn(move || {
        let socket = socket.map(std::sync::Arc::new);
        let peer = socket.clone();
        let (reply, rx) = mpsc::sync_channel(1);
        if tx
            .send(Request::Connect(id, node, salt, socket, reply))
            .is_err()
        {
            return;
        }
        let _ = worker(stream, tls, salt, id, release, &tx, rx, peer);
        let _ = tx.send(Request::Close(id));
    });
}
fn add_nodes(
    config: &Value,
    cluster: &mut Cluster,
    tx: &mpsc::SyncSender<Request>,
) -> io::Result<Value> {
    let tls_config = tls::load(&config["tls"])?;
    let start = cluster.0.len();
    let standalone = config["standalone"] == true;
    let get = |key: &str| {
        config[key]
            .as_str()
            .ok_or_else(|| io::Error::other("Missing configuration"))
    };
    let user = get("user")?;
    let password = get("password")?;
    let database = get("database")?;
    let dual = config["coPrimary"] == true;
    let replicas = config["replicas"].as_u64().unwrap_or(0);
    if user.is_empty()
        || replicas > 32
        || (standalone && replicas != 0)
        || (start > 0 && !standalone)
        || dual && replicas == 0
        || database.is_empty()
        || database.contains(['\0', '`'])
    {
        return Err(io::Error::other("Invalid server settings"));
    }
    let mut seed = Database::for_version(get("version")?).map_err(io::Error::other)?;
    seed.configure_server(user, password, 0, 1);
    if let Some(value) = config.get("disconnectOnExpiredPassword") {
        let enabled = value.as_bool().ok_or_else(|| io::Error::other("Invalid disconnectOnExpiredPassword"))?;
        seed.configure_expired_disconnect(enabled);
    }
    let durable = !config["dataDir"].is_null();
    if !config["clusterDir"].is_null() && (standalone || durable || start != 0) {
        return Err(io::Error::other(
            "Cluster storage requires a dedicated cluster",
        ));
    }
    let storage = cluster::topology::Storage::open(config)?;
    let reopening = storage.as_ref().is_some_and(|s| s.restored());
    if durable && !standalone {
        return Err(io::Error::other(
            "Table storage requires a standalone server",
        ));
    }
    if durable || storage.is_some() {
        seed.keep_local_admin(user);
    }
    let restored = durable && seed.open_table_store(get("dataDir")?)?;
    if !restored && database != "ddl_test" {
        seed.execute(&format!("CREATE DATABASE `{database}`"), &[])
            .map_err(io::Error::other)?;
    }
    seed.use_schema(database).map_err(io::Error::other)?;
    let persisted = !config["persistedGlobalsDir"].is_null();
    if persisted {
        if !standalone {
            return Err(io::Error::other(
                "Persisted globals require a standalone server",
            ));
        }
        seed.open_persisted_globals(get("persistedGlobalsDir")?)?;
    }
    if let Some(sql) = config["initSql"]
        .as_str()
        .filter(|sql| !restored && !reopening && !sql.trim().is_empty())
    {
        if seed.exec(sql, false).is_err() || seed.in_transaction() {
            // Never reflect SQL (potentially containing credentials) to stderr.
            return Err(io::Error::other(
                "Initialization SQL failed or left an open transaction",
            ));
        }
    }
    seed.reset();
    if durable && !restored {
        seed.save_initial_tables()?;
    }
    let mut ports = vec![];
    for local in 0..=replicas as usize {
        let i = start + local;
        let identity = &config["nodes"][local];
        let alias = identity["alias"].as_str();
        if let Some(name) = alias {
            if name.is_empty()
                || name.eq_ignore_ascii_case("localhost")
                || name == "127.0.0.1"
                || cluster
                    .0
                    .iter()
                    .any(|n| !n.removed && n.host.eq_ignore_ascii_case(name))
            {
                return Err(io::Error::other("Invalid or duplicate replication alias"));
            }
        }
        let port = if local == 0 {
            u16::try_from(config["port"].as_u64().unwrap_or(0)).map_err(io::Error::other)?
        } else {
            0
        };
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        let port = listener.local_addr()?.port();
        ports.push(port);
        let mut db = if persisted || durable {
            seed.clone()
        } else {
            seed.fork()
        };
        let mut recovery_group = 0;
        if let Some(state) = &storage {
            state.load_node(local, &mut db)?;
            if state.restored() {
                recovery_group = local;
                for other in &cluster.0 {
                    if db
                        .share_recovered_image(&other.db)
                        .map_err(io::Error::other)?
                    {
                        recovery_group = other.recovery_group;
                        break;
                    }
                }
            }
            db.use_schema(database).map_err(io::Error::other)?;
        }
        db.set_endpoint(port, i + 1);
        let release = db.release_name();
        let mut node = Node::new(db, port, local, dual).map_err(io::Error::other)?;
        node.recovery_group = recovery_group;
        if config["binlog"] == true {
            node.open_binlog((i + 1) as u32, config["binlogAccounts"] == true)
                .map_err(io::Error::other)?;
        }
        if let Some(alias) = alias {
            node.host = alias.to_string();
            node.advertised_port =
                u16::try_from(identity["advertisedPort"].as_u64().unwrap_or(3306))
                    .ok()
                    .filter(|p| *p > 0)
                    .ok_or_else(|| io::Error::other("Invalid advertised port"))?;
        }
        if standalone {
            node.standalone = true;
            node.db.keep_local_admin(user);
        }
        let tx = tx.clone();
        let (stop, stopped) = mpsc::channel();
        if standalone {
            listener.set_nonblocking(true)?;
        }
        let tls = tls_config.clone();
        let handle = thread::spawn(move || loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    if standalone && stopped.try_recv().is_ok() {
                        break;
                    }
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_nodelay(true);
                    if let Ok(handle) = stream.try_clone() {
                        accept(stream, Some(handle), tls.clone(), i, release, tx.clone());
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if !matches!(
                        stopped.recv_timeout(std::time::Duration::from_millis(3)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        });
        if standalone {
            node.listener = Some((stop, handle));
        }
        cluster.0.push(node);
        if restored {
            cluster.start_group_on_boot(i);
        }
    }
    let primary = storage.map(|s| s.install(cluster, dual)).transpose()?;
    Ok(
        json!({"primary":primary,"ports":ports, "index":start, "standalone":standalone, "tls":tls_config.is_some(),"persistedGlobals":persisted,"tableStorage":durable}),
    )
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let first = args
        .next()
        .ok_or_else(|| io::Error::other("usage: mylite-wire --tcp | NEW_DIRECTORY [profile]"))?;
    let (tx, rx) = mpsc::sync_channel(64);
    let mut cluster = Cluster(vec![], None);
    if first == "--tcp" {
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        let config: Value =
            serde_json::from_str(&line).map_err(|_| io::Error::other("Invalid configuration"))?;
        match add_nodes(&config, &mut cluster, &tx) {
            Ok(response) => println!("{response}"),
            Err(e) => {
                println!("{}", json!({"error":e.to_string()}));
                return Ok(());
            }
        }
        let input_tx = tx.clone();
        thread::spawn(move || {
            let tx = input_tx;
            for line in io::stdin()
                .lock()
                .lines()
                .map_while(std::result::Result::ok)
            {
                if let Ok(id) = serde_json::from_str(&line) {
                    if tx.send(Request::Control(id)).is_err() {
                        return;
                    }
                } else {
                    break;
                }
            }
            let _ = tx.send(Request::Stop);
        });
    } else {
        #[cfg(not(unix))]
        return Err(io::Error::other("Use --tcp on this platform"));
        #[cfg(unix)]
        {
            let path = std::path::PathBuf::from(first);
            let mut root = Database::for_version(&args.next().unwrap_or("26.10".into()))
                .map_err(io::Error::other)?;
            let release = root.release_name();
            std::fs::DirBuilder::new().mode(0o700).create(&path)?;
            let socket = path.join("mysql.sock");
            root.set_socket(socket.display().to_string());
            let listener = UnixListener::bind(&socket)?;
            cluster
                .0
                .push(Node::new(root, 0, 0, false).map_err(io::Error::other)?);
            println!("{}", socket.display());
            let tx = tx.clone();
            thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    accept(stream, None, None, 0, release, tx.clone())
                }
            });
        }
    }
    cluster.drain();
    let mut sessions: HashMap<u32, Client> = HashMap::new();
    let mut waiting = Vec::new();
    loop {
        let req = if waiting.is_empty() && !cluster.scheduling() {
            match rx.recv() {
                Ok(r) => r,
                Err(_) => break,
            }
        } else {
            let timeout = if waiting.is_empty() { 100 } else { 25 };
            match rx.recv_timeout(std::time::Duration::from_millis(timeout)) {
                Ok(r) => r,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    cluster.tick();
                    waiting = dispatch(waiting, &mut sessions, &mut cluster);
                    continue;
                }
                Err(_) => break,
            }
        };
        cluster.tick();
        let upload = matches!(&req, Request::Upload(..));
        match req {
            Request::Stop => break,
            Request::Secure(id, cipher, version, client_certificate) => {
                if let Some(client) = sessions.get_mut(&id) {
                    client
                        .db
                        .set_tls_status(cipher, version, client_certificate);
                }
            }
            Request::Control(control) => {
                let id = control["id"].as_u64().unwrap_or(u64::MAX) as usize;
                let action = control["action"].as_str().unwrap_or("");
                if action == "add" {
                    let response = add_nodes(&control["value"], &mut cluster, &tx)
                        .unwrap_or_else(|e| json!({"error":e.to_string()}));
                    println!("{response}");
                    continue;
                }
                if matches!(action, "readCheckpoint" | "armCheckpoint") {
                    let response =
                        checkpoint_control(&cluster, &mut sessions, id, action, &control["value"])
                            .unwrap_or_else(|e| json!({"error":e}));
                    println!("{response}");
                    continue;
                }
                let result = cluster.control(id, action, control["value"].as_u64().unwrap_or(0));
                if result.is_ok() && matches!(action, "crash" | "restart" | "reseed" | "remove") {
                    // Dropping the session releases its row locks and uncommitted writes.
                    sessions.retain(|_, client| {
                        if client.node != id {
                            return true;
                        }
                        if let Some(socket) = &client.socket {
                            let _ = socket.shutdown(Shutdown::Both);
                        }
                        false
                    });
                }
                println!("{}", json!({"error":result.err()}))
            }
            Request::Connect(id, node, salt, socket, reply) => {
                if !cluster.0[node].online {
                    if let Some(socket) = socket {
                        let _ = socket.shutdown(Shutdown::Both);
                    }
                    continue;
                }
                let mut db = cluster.0[node].db.session().map_err(io::Error::other)?;
                db.enable_wire_columns();
                db.set_connection_id(id);
                sessions.insert(
                    id,
                    Client {
                        checkpoint: None,
                        reply,
                        node,
                        socket,
                        salt,
                        switched: None,
                        db,
                        statements: HashMap::new(),
                        local_files: false,
                        upload: None,
                        follower: None,
                        registration: None,
                        ready: false,
                        found_rows: false,
                        multi_results: false,
                        ps_multi_results: false,
                        query_attributes: false,
                        deprecate_eof: false,
                        handles_expired: false,
                        connect_attrs: false,
                        pending_attrs: Vec::new(),
                    },
                );
            }
            Request::Follow(id) => {
                if let Some(c) = sessions.get_mut(&id) {
                    let batch = if !c.db.has_global_privilege("REPLICATION SLAVE") {
                        Err("1227 42000 Access denied".into())
                    } else if let Some(cursor) = &mut c.follower {
                        cluster.0[c.node].binlog.borrow().follow(cursor)
                    } else {
                        Err("1317 70100 Query execution was interrupted".into())
                    };
                    if batch
                        .as_ref()
                        .is_ok_and(|b| b.last().is_some_and(|p| p.first() == Some(&254)))
                    {
                        c.follower = None;
                    }
                    let _ = c.reply.send(batch.unwrap_or_else(|e| vec![error(&e)]));
                }
            }
            Request::Close(id) => {
                sessions.remove(&id);
            }
            Request::Packet(id, p, more) | Request::Upload(id, p, more) => {
                if let Some((connection, target)) =
                    (!upload).then(|| kill_statement(&p)).flatten().filter(|_| {
                        sessions.get(&id).is_some_and(|c| {
                            c.ready && !c.db.password_restricted() && c.switched.is_none()
                        })
                    })
                {
                    let Some(caller) = sessions.get(&id) else {
                        continue;
                    };
                    let node = caller.node;
                    let status = caller.status() | if more { 8 } else { 0 };
                    let reply = caller.reply.clone();
                    let victim = sessions.get(&target).filter(|c| c.ready && c.node == node);
                    let result = if victim.is_none() {
                        vec![error(&format!("1094 HY000 Unknown thread id: {target}"))]
                    } else if !victim.is_some_and(|v| caller.db.can_kill(&v.db)) {
                        vec![error(&format!(
                            "1095 HY000 You are not owner of thread {target}"
                        ))]
                    } else {
                        let target_client = sessions.get_mut(&target).unwrap();
                        let assignment = target_client.db.waiting_for_assignment();
                        target_client.db.end_wait();
                        if connection {
                            if let Some(socket) = &target_client.socket {
                                let _ = socket.shutdown(Shutdown::Both);
                            }
                            sessions.remove(&target);
                            waiting.retain(|request| request.id != target);
                        } else {
                            target_client.follower = None;
                            if let Some(index) =
                                waiting.iter().position(|request| request.id == target)
                            {
                                let interrupted = waiting.remove(index);
                                target_client.checkpoint = None;
                                if interrupted.upload {
                                    target_client.upload = None
                                } else {
                                    target_client.finish_execute(&interrupted.packet)
                                }
                                let _ = target_client.reply.send(vec![error(if assignment {
                                    "1210 HY000 Incorrect arguments to SET"
                                } else {
                                    "1317 70100 Query execution was interrupted"
                                })]);
                            }
                        }
                        vec![ok(0, 0, status)]
                    };
                    let _ = reply.send(result);
                    continue;
                }
                waiting.push(Pending {
                    id,
                    packet: p,
                    upload,
                    more,
                    started: None,
                    deadline: std::time::Instant::now()
                        + std::time::Duration::from_secs(
                            sessions
                                .get(&id)
                                .map_or(50, |c| c.db.lock_wait_seconds() as u64),
                        ),
                });
            }
        }
        waiting = dispatch(waiting, &mut sessions, &mut cluster);
    }
    Ok(())
}

// Return the connection/query form and target only for a syntactically complete KILL.
fn kill_statement(packet: &[u8]) -> Option<(bool, u32)> {
    if packet.first() != Some(&3) {
        return None;
    }
    let sql = std::str::from_utf8(packet.get(1..)?)
        .ok()?
        .trim()
        .trim_end_matches(';')
        .trim();
    let mut words = sql.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("KILL") {
        return None;
    }
    let mut kind = words.next()?;
    let connection = if kind.eq_ignore_ascii_case("CONNECTION") {
        kind = words.next()?;
        true
    } else if kind.eq_ignore_ascii_case("QUERY") {
        kind = words.next()?;
        false
    } else {
        true
    };
    if !kind.bytes().all(|b| b.is_ascii_digit()) || words.next().is_some() {
        return None;
    }
    Some((connection, kind.parse().ok()?))
}

struct Pending {
    id: u32,
    packet: Vec<u8>,
    upload: bool,
    more: bool,

    started: Option<std::time::Instant>,
    deadline: std::time::Instant,
}
fn checkpoint_control(
    cluster: &Cluster,
    sessions: &mut HashMap<u32, Client>,
    node: usize,
    action: &str,
    value: &Value,
) -> Result<Value> {
    let target = cluster
        .0
        .get(node)
        .filter(|n| n.online && !n.removed)
        .ok_or("Node offline")?;
    let channel = value["channel"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 64)
        .ok_or("Invalid checkpoint name")?;
    if action == "readCheckpoint" {
        return Ok(json!({"cursor":target.checkpoints.get(channel)}));
    }
    let id = value["connection"]
        .as_u64()
        .and_then(|id| u32::try_from(id).ok())
        .ok_or("Invalid import connection")?;
    let client = sessions
        .get_mut(&id)
        .filter(|c| c.ready && c.node == node && c.db.in_transaction() && c.checkpoint.is_none())
        .ok_or("Inactive import transaction")?;
    let sql = value["sql"]
        .as_str()
        .filter(|sql| {
            *sql == "COMMIT" || sql.starts_with("CREATE ") || sql.starts_with("ALTER TABLE ")
        })
        .ok_or("Invalid checkpoint boundary")?;
    let origin = if value["origin"].is_null() {
        None
    } else {
        let hex = value["origin"]["sid"]
            .as_str()
            .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("Invalid import UUID")?
            .to_ascii_lowercase();
        let mut sid = format!(
            "{}-{}-{}-{}-{}",
            &hex[..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..]
        );
        if let Some(tag) = value["origin"].get("tag") {
            let tag = tag
                .as_str()
                .filter(|s| {
                    (1..=32).contains(&s.len())
                        && s.bytes().enumerate().all(|(i, b)| {
                            b.is_ascii_lowercase() || b == b'_' || (i > 0 && b.is_ascii_digit())
                        })
                })
                .ok_or("Invalid import tag")?;
            sid.push(':');
            sid.push_str(tag);
        }
        let seq = value["origin"]["seq"]
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|n| *n > 0 && *n < i64::MAX as u64)
            .ok_or("Invalid import sequence")?;
        Some((sid, seq))
    };
    if !value["next"].is_object() {
        return Err("Invalid import cursor".into());
    }
    client.checkpoint = Some(ImportCheckpoint {
        origin,
        channel: channel.to_owned(),
        previous: value["previous"].clone(),
        next: value["next"].clone(),
        sql: sql.to_owned(),
    });
    Ok(json!({}))
}

fn dispatch(
    mut requests: Vec<Pending>,
    sessions: &mut HashMap<u32, Client>,
    cluster: &mut Cluster,
) -> Vec<Pending> {
    let mut waiting = vec![];
    for mut request in requests.drain(..) {
        let Some(client) = sessions.get_mut(&request.id) else {
            continue;
        };
        let node = client.node;
        let prior = cluster.0[node].before_unlogged(&client.db);
        let before = cluster.0[node].db.committed_revision();
        let marker = cluster.0[node].publication_marker();
        client
            .db
            .set_wait_elapsed(request.started.map(|t| t.elapsed()));
        // Compare and publish on the same owner thread as the write. No
        // second importer can advance this channel between these steps.
        let mut draft = None;
        let mut result = if let Some(cp) = &client.checkpoint {
            if request.upload
                || request.more
                || request.packet.first() != Some(&3)
                || request.packet[1..] != *cp.sql.as_bytes()
            {
                Err("1105 HY000 Unexpected checkpoint command".into())
            } else if cluster.0[node]
                .checkpoints
                .get(&cp.channel)
                .unwrap_or(&Value::Null)
                != &cp.previous
            {
                Err("1213 40001 Stale replication checkpoint".into())
            } else if cp
                .origin
                .as_ref()
                .is_some_and(|(sid, seq)| !cluster.0[node].accepts_origin(sid, *seq))
            {
                Err("1105 HY000 Duplicate or local import GTID".into())
            } else {
                draft = client.db.stage_checkpoint(&cp.channel, &cp.next);
                client.db.set_import_origin(cp.origin.clone());
                let response = client.request(&request.packet, cluster, false);
                client.db.set_import_origin(None);
                response
            }
        } else if request.upload {
            match &client.upload {
                Some(plan) => plan.execute(&mut client.db, &request.packet, request.more),
                None => Err("1835 HY000 Unexpected upload".into()),
            }
        } else {
            client.request(&request.packet, cluster, request.more)
        };
        client.db.set_wait_elapsed(None);
        if result
            .as_ref()
            .is_err_and(|e| e == mylite::GTID_WAIT_PENDING || e == mylite::GTID_CLAIM_PENDING)
        {
            if request.started.is_none() {
                let sql = request
                    .packet
                    .strip_prefix(&[3])
                    .and_then(|s| std::str::from_utf8(s).ok());
                let assignment = result
                    .as_ref()
                    .is_err_and(|e| e == mylite::GTID_CLAIM_PENDING);
                client.db.begin_gtid_wait(assignment, sql);
                request.started = Some(std::time::Instant::now());
            }
            waiting.push(request);
            continue;
        }
        if request.started.is_some() {
            client.db.end_wait();
        }
        let origin = client
            .checkpoint
            .as_ref()
            .filter(|_| result.is_ok())
            .and_then(|cp| cp.origin.clone())
            .or(client.db.take_explicit_commit());
        if (origin.is_some() || before != cluster.0[node].db.committed_revision())
            && marker == cluster.0[node].publication_marker()
        {
            if let Err(e) = cluster
                .record_call_commits(node, &mut client.db)
                .and_then(|_| cluster.finish_write(node, &client.db, prior, origin))
            {
                result = Err(e);
            }
        }
        if let Some(draft) = draft {
            result = result.and_then(|packets| {
                draft.finish(&cluster.0[node].db)?;
                Ok(packets)
            });
        }
        let partial = client.db.take_failed_call_results();
        if result.as_ref().is_err_and(|e| e.starts_with("1205 "))
            && std::time::Instant::now() < request.deadline
            && client.db.blocking_session().is_some()
        {
            waiting.push(request);
            continue;
        }
        if let Some(client) = sessions.get_mut(&request.id) {
            if let Some(cp) = client.checkpoint.take() {
                if result.is_ok() {
                    cluster.0[node].checkpoints.insert(cp.channel, cp.next);
                }
            }
            if request.upload {
                client.upload = None
            } else {
                client.finish_execute(&request.packet)
            }
            if client.db.blocking_session().is_some() {
                client.db.end_wait()
            }
        }
        let client = &sessions[&request.id];
        let reply = result.unwrap_or_else(|e| {
            let mut packets = Vec::new();
            for set in partial {
                match encode(
                    set,
                    request.packet.first() == Some(&23),
                    client.status() | 8,
                    0,
                    client.deprecate_eof,
                ) {
                    Ok(rows) => packets.extend(rows),
                    Err(message) => return vec![error(&message)],
                }
            }
            packets.push(error(&e));
            packets
        });
        let _ = client.reply.send(reply);
    }
    resolve_deadlocks(&mut waiting, sessions);
    waiting
}

// Each pending request selects one dependency from its current holders.
// Rebuild after retries so a released lock cannot cause a stale cycle.
fn resolve_deadlocks(waiting: &mut Vec<Pending>, sessions: &mut HashMap<u32, Client>) {
    if waiting.len() < 2 {
        return;
    }
    let mut edges = HashMap::new();
    for (index, request) in waiting.iter().enumerate() {
        let db = &sessions[&request.id].db;
        if let Some(blocker) = db.blocking_session() {
            edges.insert(request.id, (blocker, index, db.transaction_weight()));
        }
    }
    let mut victims = Vec::new();
    for request in waiting.iter() {
        let mut path = Vec::new();
        let mut id = request.id;
        while let Some((next, index, weight)) = edges.remove(&id) {
            path.push((id, index, weight));
            id = next;
        }
        if let Some(start) = path.iter().position(|e| e.0 == id) {
            // Equal work favors the earlier waiter.
            if let Some((_, index, _)) = path[start..]
                .iter()
                .min_by_key(|(_, i, w)| (*w, std::cmp::Reverse(*i)))
            {
                victims.push(*index);
            }
        }
    }
    victims.sort_unstable();
    for index in victims.into_iter().rev() {
        let request = waiting.remove(index);
        let client = sessions.get_mut(&request.id).unwrap();
        client.checkpoint = None;
        if request.upload {
            client.upload = None;
        } else {
            client.finish_execute(&request.packet);
        }
        let message = client.db.rollback_deadlock();
        let _ = client.reply.send(vec![error(&message)]);
    }
}
