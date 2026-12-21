// Local test transport. The private directory is the access boundary.
// Socket workers move packets only. A single owner interleaves database sessions.
use mylite::Database;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    os::unix::{
        fs::DirBuilderExt,
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    sync::mpsc,
    thread,
};
mod codec;
use codec::*;
type Result<T> = std::result::Result<T, String>;
type Packets = Vec<Vec<u8>>;
struct Client {
    db: Database,
    types: HashMap<u32, Vec<u16>>,
    ready: bool,
    found_rows: bool,
}
impl Client {
    fn status(&self) -> u16 {
        u16::from(self.db.in_transaction()) | (u16::from(self.db.autocommit()) << 1)
    }
    fn request(&mut self, data: &[u8]) -> Result<Packets> {
        let mut input = Reader(data);
        if !self.ready {
            let flags = input.number(4)?;
            input.take(4)?;
            let charset = input.number(1)? as u8;
            input.take(23)?;
            self.db.configure_client(flags & 2 != 0, charset);
            self.found_rows = flags & 2 != 0;
            input.string0()?;
            let size = input.number(1)? as usize;
            if size != 0 && !(size == 1 && input.number(1)? == 0) {
                return Err("1045 28000 Test socket accepts no password".into());
            }
            if flags & 8 != 0 {
                let schema = input.string0()?;
                self.use_schema(schema)?;
            }
            self.ready = true;
            return Ok(vec![ok(0, 0, self.status())]);
        }
        let cmd = input.number(1)?;
        let mut result = match cmd {
            2 => {
                self.use_schema(input.text()?)?;
                json!({})
            }
            3 => self.db.execute(input.text()?, &[])?,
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
            self.db.use_schema(n)
        }
    }
}
enum Request {
    Connect(u32),
    Packet(u32, Vec<u8>, mpsc::SyncSender<Packets>),
    Close(u32),
}
fn worker(
    mut stream: UnixStream,
    id: u32,
    version: &str,
    tx: &mpsc::SyncSender<Request>,
) -> io::Result<()> {
    write_packet(&mut stream, 0, &greeting(version, id))?;
    let mut handshake = true;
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
        let (reply, rx) = mpsc::sync_channel(1);
        if tx.send(Request::Packet(id, body, reply)).is_err() {
            return Ok(());
        }
        let Ok(packets) = rx.recv() else {
            return Ok(());
        };
        let failed = packets.first().is_some_and(|p| p.first() == Some(&255));
        for (i, p) in packets.iter().enumerate() {
            write_packet(
                &mut stream,
                header[3].wrapping_add(1).wrapping_add(i as u8),
                p,
            )?;
        }
        if handshake && failed {
            return Ok(());
        }
        handshake = false;
    }
}
fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let path =
        PathBuf::from(args.next().ok_or_else(|| {
            io::Error::other("usage: mylite-wire NEW_DIRECTORY [9.7|26.7|26.10]")
        })?);
    let mut root =
        Database::for_version(&args.next().unwrap_or("26.10".into())).map_err(io::Error::other)?;
    let release = root.release_name();
    std::fs::DirBuilder::new().mode(0o700).create(&path)?;
    let socket = path.join("mysql.sock");
    root.set_socket(socket.display().to_string());
    let listener = UnixListener::bind(&socket)?;
    println!("{}", socket.display());
    let (tx, rx) = mpsc::sync_channel(64);
    thread::spawn(move || {
        for (i, stream) in listener.incoming().enumerate() {
            let Ok(stream) = stream else { continue };
            let id = i as u32 + 1;
            let tx = tx.clone();
            if tx.send(Request::Connect(id)).is_err() {
                break;
            }
            thread::spawn(move || {
                let _ = worker(stream, id, release, &tx);
                let _ = tx.send(Request::Close(id));
            });
        }
    });
    let mut sessions = HashMap::new();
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
                    waiting = dispatch(waiting, &mut sessions);
                    continue;
                }
                Err(_) => break,
            }
        };
        match req {
            Request::Connect(id) => {
                let mut db = root.session().map_err(io::Error::other)?;
                db.enable_wire_columns();
                sessions.insert(
                    id,
                    Client {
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
            Request::Packet(id, p, reply) => {
                waiting.push(Pending {
                    id,
                    packet: p,
                    reply,
                    deadline: std::time::Instant::now() + std::time::Duration::from_secs(5),
                });
            }
        }
        waiting = dispatch(waiting, &mut sessions);
    }
    Ok(())
}

struct Pending {
    id: u32,
    packet: Vec<u8>,
    reply: mpsc::SyncSender<Packets>,
    deadline: std::time::Instant,
}
fn dispatch(mut requests: Vec<Pending>, sessions: &mut HashMap<u32, Client>) -> Vec<Pending> {
    let mut waiting = vec![];
    for request in requests.drain(..) {
        let Some(client) = sessions.get_mut(&request.id) else {
            continue;
        };
        let mut result = client.request(&request.packet);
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
        let _ = request
            .reply
            .send(result.unwrap_or_else(|e| vec![error(&e)]));
    }
    waiting
}
