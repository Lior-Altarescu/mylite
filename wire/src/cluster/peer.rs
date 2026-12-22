// Private loopback transport between test processes. Never send snapshots
// over a MySQL client connection or accept a destination from arbitrary SQL.
use super::*;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
type Ids = BTreeMap<String, u64>;
type Credentials = Option<(String, String)>;
const LIMIT: usize = 64 * 1024 * 1024;

#[derive(Deserialize, Clone)]
pub struct Peer {
    pub port: u16,
    pub name: String,
    link: u16,
    key: String,
}
#[derive(Serialize, Deserialize)]
pub struct Pull {
    uuid: String,
    port: u16,
    name: String,
    known: Ids,
    auth: Credentials,
}
#[derive(Serialize, Deserialize)]
struct Header {
    epoch: Option<[u8; 16]>,
    uuid: String,
    ids: Ids,
    error: Option<String>,
}
pub struct Frame {
    header: Header,
    image: Vec<u8>,
}
pub struct Remote {
    peer: Peer,
    pub(super) auth: Credentials,
    named: bool,
    pub connected: bool,
    pub uuid: String,
    rx: Option<mpsc::Receiver<io::Result<Frame>>>,
    pending: Option<(Instant, Frame)>,
}
fn invalid() -> io::Error {
    io::Error::other("Invalid replication frame")
}
fn put(s: &mut TcpStream, buf: &[u8]) -> io::Result<()> {
    if buf.len() > LIMIT {
        return Err(invalid());
    }
    s.write_all(&(buf.len() as u32).to_be_bytes())?;
    s.write_all(buf)
}
fn get(s: &mut TcpStream, max: usize) -> io::Result<Vec<u8>> {
    let mut len = [0; 4];
    s.read_exact(&mut len)?;
    let n = u32::from_be_bytes(len) as usize;
    if n > max {
        return Err(invalid());
    }
    let mut b = vec![0; n];
    s.read_exact(&mut b)?;
    Ok(b)
}
fn handshake(s: &mut TcpStream, key: &str, server: bool) -> io::Result<()> {
    let timeout = Some(Duration::from_secs(4));
    s.set_read_timeout(timeout)?;
    s.set_write_timeout(timeout)?;
    s.set_nodelay(true)?;
    let mut challenge = [0u8; 32];
    getrandom::fill(&mut challenge).map_err(|_| invalid())?;
    s.write_all(&challenge)?;
    let mut other = [0; 32];
    s.read_exact(&mut other)?;
    let proof = |side: bool, a: &[u8], b: &[u8]| {
        let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("HMAC key");
        mac.update(&[side as u8]);
        mac.update(a);
        mac.update(b);
        mac
    };
    s.write_all(&proof(server, &challenge, &other).finalize().into_bytes())?;
    let mut reply = [0; 32];
    s.read_exact(&mut reply)?;
    proof(!server, &other, &challenge)
        .verify_slice(&reply)
        .map_err(|_| invalid())
}
pub fn listen(tx: mpsc::SyncSender<Request>, key: String) -> io::Result<u16> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    thread::spawn(move || {
        for mut s in listener.incoming().flatten() {
            if handshake(&mut s, &key, true).is_err() {
                continue;
            }
            let tx = tx.clone();
            thread::spawn(move || -> io::Result<()> {
                loop {
                    let pull: Pull =
                        serde_json::from_slice(&get(&mut s, 65536)?).map_err(|_| invalid())?;
                    let (reply, rx) = mpsc::sync_channel(1);
                    tx.send(Request::Fetch(pull, reply))
                        .map_err(|_| invalid())?;
                    let f = rx.recv().map_err(|_| invalid())?;
                    put(&mut s, &serde_json::to_vec(&f.header)?)?;
                    put(&mut s, &f.image)?;
                }
            });
        }
    });
    Ok(port)
}
impl Remote {
    pub fn new(peer: Peer, auth: Credentials, named: bool) -> Self {
        Self {
            named,
            peer,
            auth,
            connected: false,
            uuid: String::new(),
            rx: None,
            pending: None,
        }
    }
    pub fn reset_relay(&mut self) {
        self.rx = None;
        self.pending = None;
        self.connected = false;
        self.uuid.clear();
    }
    pub fn endpoint(&self) -> (&str, u16) {
        if self.named {
            (&self.peer.name, 3306)
        } else {
            ("127.0.0.1", self.peer.port)
        }
    }
    pub fn lag(&self) -> u64 {
        self.pending
            .as_ref()
            .map_or(0, |(t, _)| t.elapsed().as_secs())
    }
    fn start(&mut self, mut pull: Pull) {
        let peer = self.peer.clone();
        pull.auth = self.auth.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        self.rx = Some(rx);
        thread::spawn(move || loop {
            let run = || -> io::Result<()> {
                let mut s = TcpStream::connect_timeout(
                    &([127, 0, 0, 1], peer.link).into(),
                    Duration::from_secs(1),
                )?;
                handshake(&mut s, &peer.key, false)?;
                loop {
                    put(&mut s, &serde_json::to_vec(&pull)?)?;
                    let header: Header =
                        serde_json::from_slice(&get(&mut s, 65536)?).map_err(|_| invalid())?;
                    let image = get(&mut s, LIMIT)?;
                    if !image.is_empty() {
                        pull.known = header.ids.clone()
                    }
                    if tx.send(Ok(Frame { header, image })).is_err() {
                        return Ok(());
                    }
                    thread::sleep(Duration::from_millis(30));
                }
            };
            let mut run = run;
            match run() {
                Ok(()) => break,
                Err(e) => {
                    if tx.send(Err(e)).is_err() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(150));
                }
            }
        });
    }
}
impl Node {
    pub fn fetch(&mut self, p: Pull) -> Frame {
        let mut header = Header {
            epoch: self.epoch,
            uuid: self.uuid.clone(),
            ids: self.ids.clone(),
            error: None,
        };
        let mut image = vec![];
        if !self.online || self.isolated {
            header.error = Some("Source unavailable".into())
        } else if p
            .auth
            .is_some_and(|(u, p)| self.db.source_login(&u, &p).is_err())
        {
            header.error = Some("Replication source access denied".into())
        } else {
            self.subscribers
                .insert(p.uuid, (Instant::now(), p.name, p.port));
            if self.ids != p.known && !self.ids.is_empty() {
                match self.db.export_commit() {
                    Ok(data) if data.len() <= LIMIT => image = data,
                    _ => header.error = Some("Source image unavailable or exceeds 64 MiB".into()),
                }
            }
        }
        Frame { header, image }
    }
    pub fn poll_remote(&mut self) {
        let Some(link) = self.remote.as_mut() else {
            return;
        };
        if !self.online || self.isolated || !self.receiver {
            link.rx = None;
            link.connected = false;
        } else {
            if link.rx.is_none() {
                link.start(Pull {
                    uuid: self.uuid.clone(),
                    name: self
                        .alias
                        .clone()
                        .unwrap_or_else(|| format!("mysql-{}", self.port)),
                    port: self.port,
                    known: self.ids.clone(),
                    auth: None,
                });
            }
            if link.pending.is_none() {
                if let Ok(response) = link.rx.as_ref().unwrap().try_recv() {
                    match response {
                        Err(_) => {
                            link.connected = false;
                            self.error = Some("Source unavailable".into())
                        }
                        Ok(mut f) => {
                            link.uuid = f.header.uuid.clone();
                            link.connected = f.header.error.is_none();
                            self.error = f.header.error.take();
                            if link.connected && !self.ids.is_empty() && self.epoch != f.header.epoch {
                                // Equal GTID numbers can describe different writes after a reset.
                                // Stop before accepting even an empty heartbeat with reused IDs.
                                self.error = Some("Replica history diverged after log reset".into());
                                self.running = false;
                                self.receiver = false;
                                link.connected = false;
                                link.rx = None;
                                return;
                            }
                            if link.connected {
                                self.received = 4 + f.header.ids.values().sum::<u64>() as usize;
                                self.received_set = Self::format_ids(&f.header.ids);
                                if !f.image.is_empty() {
                                    link.pending = Some((Instant::now(), f))
                                }
                            }
                        }
                    }
                }
            }
        }
        if self.online
            && self.running
            && link
                .pending
                .as_ref()
                .is_some_and(|(at, _)| at.elapsed() >= self.delay)
        {
            let (_, frame) = link.pending.take().unwrap();
            let ids = frame.header.ids;
            if !ids
                .iter()
                .any(|(id, n)| self.ids.get(id).copied().unwrap_or_default() < *n)
            {
                return;
            }
            let result = if self
                .ids
                .iter()
                .any(|(id, n)| ids.get(id).copied().unwrap_or_default() < *n)
            {
                Err("Replica history diverged".into())
            } else {
                self.db.import_commit(&frame.image, &self.local_admin)
            };
            if let Err(e) = result {
                self.error = Some(e);
                self.running = false;
                self.receiver = false;
                link.connected = false;
                link.rx = None;
            } else {
                self.base = 4 + ids.values().sum::<u64>() as usize;
                self.ids = ids;
                self.epoch = frame.header.epoch;
            }
        }
    }
}
