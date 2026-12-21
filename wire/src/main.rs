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
mod cluster;
mod codec;
use cluster::{Cluster, Node};
use codec::*;
type Result<T> = std::result::Result<T, String>;
type Packets = Vec<Vec<u8>>;
struct Client {
    reply: mpsc::SyncSender<Packets>,
    node: usize,
    socket: Option<TcpStream>,
    salt: [u8; 20],
    switched: Option<(String, String)>,
    db: Database,
    types: HashMap<u32, Vec<u16>>,
    ready: bool,
    found_rows: bool,
}
impl Client {
    fn status(&self) -> u16 {
        u16::from(self.db.in_transaction()) | (u16::from(self.db.autocommit()) << 1)
    }
    fn request(&mut self, data: &[u8], cluster: &mut Cluster) -> Result<Packets> {
        let mut input = Reader(data);
        if !self.ready {
            if let Some((name, schema)) = self.switched.take() {
                self.db.login(&name, &self.salt, data)?;
                self.use_schema(&schema)?;
                self.ready = true;
                return Ok(vec![vec![1, 3], ok(0, 0, self.status())]);
            }
            let flags = input.number(4)?;
            input.take(4)?;
            let charset = input.number(1)? as u8;
            input.take(23)?;
            self.db.configure_client(flags & 2 != 0, charset);
            self.found_rows = flags & 2 != 0;
            let name = input.string0()?;
            let size = input.number(1)? as usize;
            let password = input.take(size)?;
            let schema = if flags & 8 != 0 { input.string0()? } else { "" };
            let tcp = cluster.0[self.node].port != 0;
            if tcp {
                if size == 20 {
                    self.switched = Some((name.into(), schema.into()));
                    let mut switch = b"\xfecaching_sha2_password\0".to_vec();
                    switch.extend(self.salt);
                    switch.push(0);
                    return Ok(vec![switch]);
                }
                self.db.login(name, &self.salt, password)?;
            } else if !password.is_empty() && password != [0] {
                return Err("1045 28000 Test socket accepts no password".into());
            }
            self.use_schema(schema)?;
            self.ready = true;
            let mut packets = vec![];
            if tcp && size > 0 {
                packets.push(vec![1, 3])
            }
            packets.push(ok(0, 0, self.status()));
            return Ok(packets);
        }
        let cmd = input.number(1)?;
        let mut result = match cmd {
            2 => {
                self.use_schema(input.text()?)?;
                json!({})
            }
            3 => match cluster.command(
                self.node,
                input.text()?,
                self.db.is_admin(),
                self.db.monitor_replication(),
            )? {
                Some(result) => result,
                None => self.db.execute(input.text()?, &[])?,
            },
            14 => json!({}),
            31 => {
                self.db.reset();
                self.types.clear();
                json!({})
            }
            22 => {
                let id = self.db.prepare(input.text()?)?;
                let n = self.db.parameter_count(id)? as usize;
                self.types.insert(id, vec![]);
                let mut p = vec![0];
                p.extend(id.to_le_bytes());
                let cols = self.db.prepared_columns(id);
                p.extend((cols.len() as u16).to_le_bytes());
                p.extend((n as u16).to_le_bytes());
                p.extend([0; 3]);
                let mut packets = vec![p];
                if n > 0 {
                    for _ in 0..n {
                        packets.push(column("?", 253))
                    }
                    packets.push(eof(self.status()));
                }
                if !cols.is_empty() {
                    for (col, ty) in cols {
                        packets.push(column(&col, ty))
                    }
                    packets.push(eof(self.status()));
                }
                return Ok(packets);
            }
            25 => {
                let id = input.number(4)? as u32;
                self.types.remove(&id);
                let _ = self.db.release(id);
                return Ok(vec![]);
            }
            26 => {
                self.db.parameter_count(input.number(4)? as u32)?;
                json!({})
            }
            23 => {
                let id = input.number(4)? as u32;
                input.take(5)?;
                let n = self.db.parameter_count(id)? as usize;
                let mut args = Vec::with_capacity(n);
                if n > 0 {
                    let nulls = input.take(n.div_ceil(8))?;
                    let types = self
                        .types
                        .get_mut(&id)
                        .ok_or("1243 HY000 Unknown statement")?;
                    if input.number(1)? != 0 {
                        *types = (0..n)
                            .map(|_| input.number(2).map(|x| x as u16))
                            .collect::<Result<_>>()?;
                    }
                    if types.len() != n {
                        return Err("1210 HY000 Missing parameter types".into());
                    }
                    for (i, &ty) in types.iter().enumerate() {
                        args.push(if nulls[i / 8] & (1 << (i % 8)) != 0 {
                            Value::Null
                        } else {
                            input.param(ty)?
                        });
                    }
                }
                let mut result = self.db.execute_prepared(id, &args, false)?;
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
        encode(result, cmd == 23, self.status(), self.db.warning_count())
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
        Option<TcpStream>,
        mpsc::SyncSender<Packets>,
    ),
    Control(Value),
    Stop,
    Packet(u32, Vec<u8>),
    Close(u32),
}
fn worker(
    mut stream: impl Read + Write,
    salt: [u8; 20],
    id: u32,
    version: &str,
    tx: &mpsc::SyncSender<Request>,
    rx: mpsc::Receiver<Packets>,
) -> io::Result<()> {
    write_packet(&mut stream, 0, &greeting(version, id, &salt))?;
    let mut stream = io::BufReader::new(stream);
    let mut handshake = true;
    let mut output = Vec::with_capacity(4096);
    loop {
        let mut header = [0; 4];
        stream.read_exact(&mut header)?;
        let size = u32::from_le_bytes([header[0], header[1], header[2], 0]) as usize;
        if size > 8 * 1024 * 1024 || size == 0 {
            return Ok(());
        }
        let mut body = vec![0; size];
        stream.read_exact(&mut body)?;
        if !handshake && body[0] == 1 {
            return Ok(());
        }

        if tx.send(Request::Packet(id, body)).is_err() {
            return Ok(());
        }
        let Ok(packets) = rx.recv() else {
            return Ok(());
        };
        let failed = packets.first().is_some_and(|p| p.first() == Some(&255));
        // Coalesce the headers, metadata and rows of short results into one send.
        // Bound the staging buffer when callers request large tables.
        output.clear();
        for (i, p) in packets.iter().enumerate() {
            let seq = header[3].wrapping_add(1).wrapping_add(i as u8);
            if output.len() + 4 + p.len() > 65536 {
                stream.get_mut().write_all(&output)?;
                output.clear();
            }
            if p.len() > 65532 {
                write_packet(stream.get_mut(), seq, p)?
            } else {
                write_packet(&mut output, seq, p)?
            }
        }
        stream.get_mut().write_all(&output)?;
        if handshake && failed {
            return Ok(());
        }
        handshake = handshake && packets.first().is_some_and(|p| p.first() == Some(&254));
    }
}
fn accept<T: Read + Write + Send + 'static>(
    stream: T,
    socket: Option<TcpStream>,
    node: usize,
    release: &'static str,
    tx: mpsc::SyncSender<Request>,
) {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut salt = [0; 20];
    if getrandom::fill(&mut salt).is_err() {
        return;
    }
    for b in &mut salt {
        if *b == 0 {
            *b = 1
        }
    }
    let (reply, rx) = mpsc::sync_channel(1);
    if tx
        .send(Request::Connect(id, node, salt, socket, reply))
        .is_err()
    {
        return;
    }
    thread::spawn(move || {
        let _ = worker(stream, salt, id, release, &tx, rx);
        let _ = tx.send(Request::Close(id));
    });
}
fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let first = args
        .next()
        .ok_or_else(|| io::Error::other("usage: mylite-wire --tcp | NEW_DIRECTORY [profile]"))?;
    let (tx, rx) = mpsc::sync_channel(64);
    let mut cluster = Cluster(vec![]);
    if first == "--tcp" {
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        let config: Value =
            serde_json::from_str(&line).map_err(|_| io::Error::other("Invalid configuration"))?;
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
            || password.is_empty()
            || replicas > 32
            || dual && replicas == 0
            || database.is_empty()
            || database.contains(['\0', '`'])
        {
            return Err(io::Error::other("Invalid server settings"));
        }
        let mut seed = Database::for_version(get("version")?).map_err(io::Error::other)?;
        seed.configure_server(user, password, 0, 1);
        if database != "ddl_test" {
            seed.execute(&format!("CREATE DATABASE `{database}`"), &[])
                .map_err(io::Error::other)?;
        }
        seed.use_schema(database).map_err(io::Error::other)?;
        if let Some(sql) = config["initSql"]
            .as_str()
            .filter(|sql| !sql.trim().is_empty())
        {
            if seed.exec(sql, false).is_err() || seed.in_transaction() {
                // Never reflect SQL (potentially containing credentials) to stderr.
                println!(
                    "{}",
                    json!({"error":"Initialization SQL failed or left an open transaction"})
                );
                return Ok(());
            }
        }
        seed.reset();
        let mut ports = vec![];
        for i in 0..=replicas as usize {
            let port = if i == 0 {
                u16::try_from(config["port"].as_u64().unwrap_or(0)).map_err(io::Error::other)?
            } else {
                0
            };
            let listener = TcpListener::bind(("127.0.0.1", port))?;
            let port = listener.local_addr()?.port();
            ports.push(port);
            let db = seed.fork();
            db.set_endpoint(port, i + 1);
            let release = db.release_name();
            cluster
                .0
                .push(Node::new(db, port, i, dual).map_err(io::Error::other)?);
            let tx = tx.clone();
            thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let _ = stream.set_nodelay(true);
                    if let Ok(handle) = stream.try_clone() {
                        accept(stream, Some(handle), i, release, tx.clone())
                    }
                }
            });
        }
        println!("{}", json!({"ports":ports}));
        thread::spawn(move || {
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
            thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    accept(stream, None, 0, release, tx.clone())
                }
            });
        }
    }
    cluster.drain();
    let mut sessions: HashMap<u32, Client> = HashMap::new();
    let mut waiting = Vec::new();
    loop {
        let req = if waiting.is_empty() {
            match rx.recv() {
                Ok(r) => r,
                Err(_) => break,
            }
        } else {
            match rx.recv_timeout(std::time::Duration::from_millis(25)) {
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
        match req {
            Request::Stop => break,
            Request::Control(control) => {
                let id = control["id"].as_u64().unwrap_or(u64::MAX) as usize;
                let action = control["action"].as_str().unwrap_or("");
                let result = cluster.control(id, action, control["value"].as_u64().unwrap_or(0));
                if result.is_ok() && matches!(action, "crash" | "restart" | "reseed") {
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
                        reply,
                        node,
                        socket,
                        salt,
                        switched: None,
                        db,
                        types: HashMap::new(),
                        ready: false,
                        found_rows: false,
                    },
                );
            }
            Request::Close(id) => {
                sessions.remove(&id);
            }
            Request::Packet(id, p) => {
                waiting.push(Pending {
                    id,
                    packet: p,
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

struct Pending {
    id: u32,
    packet: Vec<u8>,

    started: Option<std::time::Instant>,
    deadline: std::time::Instant,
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
        let before = cluster.0[node].db.committed_revision();
        let position = cluster.0[node].position();
        client
            .db
            .set_wait_elapsed(request.started.map(|t| t.elapsed()));
        let mut result = client.request(&request.packet, cluster);
        client.db.set_wait_elapsed(None);
        if result
            .as_ref()
            .is_err_and(|e| e == mylite::GTID_WAIT_PENDING)
        {
            request.started.get_or_insert_with(std::time::Instant::now);
            waiting.push(request);
            continue;
        }
        if before != cluster.0[node].db.committed_revision()
            && position == cluster.0[node].position()
        {
            cluster.commit(node)
        }
        if result.as_ref().is_err_and(|e| e.starts_with("1205 "))
            && std::time::Instant::now() < request.deadline
        {
            let start = client.db.session_identifier();
            let mut blocker = client.db.blocking_session();
            let mut cycle = false;
            for _ in 0..sessions.len() {
                let Some(id) = blocker else { break };
                if id == start {
                    cycle = true;
                    break;
                }
                blocker = sessions
                    .values()
                    .find(|c| c.db.session_identifier() == id)
                    .and_then(|c| c.db.blocking_session());
            }
            if cycle {
                let victim = sessions.get_mut(&request.id).unwrap();
                let _ = victim.db.execute("ROLLBACK", &[]);
                result = Err("1213 40001 Deadlock found when trying to get lock".into())
            } else if sessions[&request.id].db.blocking_session().is_some() {
                waiting.push(request);
                continue;
            }
        }
        if let Some(client) = sessions.get_mut(&request.id) {
            if client.db.blocking_session().is_some() {
                client.db.end_wait()
            }
        }
        let _ = sessions[&request.id]
            .reply
            .send(result.unwrap_or_else(|e| vec![error(&e)]));
    }
    waiting
}
