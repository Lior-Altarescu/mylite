pub mod peer;
use super::*;
use sqlparser::{
    dialect::MySqlDialect,
    tokenizer::{Token, Tokenizer},
};
use std::{
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::{Duration, Instant},
};

// Histories share immutable entries. Only the unacknowledged suffix needs images.
struct Entry {
    image: Database,
    time: Instant,
    origin: String,
    seq: u64,
}
pub struct Node {
    pub peers: Vec<peer::Peer>,
    pub local_admin: String,
    pub remote: Option<peer::Remote>,
    subscribers: BTreeMap<String, (Instant, String, u16)>,
    pub db: Database,
    pub port: u16,
    pub alias: Option<String>,
    uuid: String,
    log: VecDeque<Rc<Entry>>,
    base: usize,
    // Position and GTID numbers can be reused after RESET BINARY LOGS.
    // Only a reseed can establish a shared history across this boundary.
    epoch: Option<[u8; 16]>,
    ids: BTreeMap<String, u64>,
    source: Option<usize>,
    running: bool,
    receiver: bool,
    received: usize,
    received_set: String,
    error: Option<String>,
    delay: Duration,
    pub online: bool,
    isolated: bool,
}
impl Node {
    pub fn new(mut db: Database, port: u16, id: usize, dual: bool) -> Result<Self> {
        let source = if id > 0 {
            Some(0)
        } else if dual {
            Some(1)
        } else {
            None
        };
        if id > 0 && !(dual && id == 1) {
            db.set_replica_role(true);
        }
        let mut b = [0u8; 16];
        getrandom::fill(&mut b).map_err(|_| "UUID initialization failed")?;
        b[6] = (b[6] & 15) | 64;
        b[8] = (b[8] & 63) | 128;
        let h = format!("{:032x}", u128::from_be_bytes(b));
        let uuid = format!(
            "{}-{}-{}-{}-{}",
            &h[..8],
            &h[8..12],
            &h[12..16],
            &h[16..20],
            &h[20..]
        );
        db.set_instance_id(&uuid);
        db.session()?;
        Ok(Self {
            peers: vec![],
            remote: None,
            subscribers: BTreeMap::new(),
            local_admin: String::new(),
            db,
            port,
            alias: None,
            uuid,
            source,
            running: source.is_some(),
            receiver: source.is_some(),
            received: 4,
            received_set: String::new(),
            base: 4,
            epoch: None,
            log: VecDeque::new(),
            ids: BTreeMap::new(),
            error: None,
            delay: Duration::ZERO,
            online: true,
            isolated: false,
        })
    }
    fn prefix(&self, other: &Self) -> bool {
        self.epoch == other.epoch && self.base == other.base && self.log.back().is_none_or(|last| {
            other
                .log
                .get(self.log.len() - 1)
                .is_some_and(|e| Rc::ptr_eq(e, last))
        })
    }
    pub fn position(&self) -> usize {
        self.base + self.log.len()
    }
    fn advertised(&self) -> (&str, u16) {
        self.alias
            .as_deref()
            .map_or(("127.0.0.1", self.port), |host| (host, 3306))
    }
    pub fn detach(&mut self) {
        self.source = None;
        self.receiver = false;
        self.running = false;
        self.db.set_replica_role(false)
    }
    fn executed(&self) -> String {
        Self::format_ids(&self.ids)
    }
    fn format_ids(ids: &BTreeMap<String, u64>) -> String {
        ids.iter()
            .map(|(id, seq)| {
                if *seq == 1 {
                    format!("{id}:1")
                } else {
                    format!("{id}:1-{seq}")
                }
            })
            .collect::<Vec<_>>()
            .join(",")
    }
    fn append(&mut self, event: Rc<Entry>) {
        self.ids.insert(event.origin.clone(), event.seq);
        self.log.push_back(event)
    }
    fn connected(&self, source: &Self) -> bool {
        self.online && source.online && self.receiver && !self.isolated && !source.isolated
    }
}
pub struct Cluster(pub Vec<Node>);
impl Cluster {
    pub fn commit(&mut self, id: usize) {
        let n = &mut self.0[id];
        let seq = n.ids.get(&n.uuid).copied().unwrap_or_default() + 1;
        if self.0.len() == 1 {
            let n = &mut self.0[id];
            n.base += 1;
            n.ids.insert(n.uuid.clone(), seq);
        } else {
            let n = &mut self.0[id];
            n.append(Rc::new(Entry {
                image: n.db.fork(),
                time: Instant::now(),
                origin: n.uuid.clone(),
                seq,
            }));
        }
        self.drain()
    }
    pub fn drain(&mut self) {
        for _ in 0..self.0.len() {
            let mut progress = false;
            for i in 0..self.0.len() {
                let Some(src) = self.0[i].source else {
                    continue;
                };
                if !self.0[i].online {
                    continue;
                }
                if self.0[i].connected(&self.0[src]) {
                    self.0[i].received = self.0[src].position();
                    self.0[i].received_set = self.0[src].executed();
                }
                let n = &self.0[i];
                if !n.running {
                    continue;
                }
                let source = &self.0[src];
                if !n.prefix(source) {
                    if source.source == Some(i) && source.prefix(n) {
                        continue;
                    }
                    let n = &mut self.0[i];
                    n.running = false;
                    n.receiver = false;
                    n.error = Some("Replica history diverged".into());
                    continue;
                }
                while self.0[i].position() < self.0[i].received {
                    let Some(event) = self.0[src].log.get(self.0[i].log.len()).cloned() else {
                        break;
                    };
                    let n = &mut self.0[i];
                    if event.time.elapsed() < n.delay {
                        break;
                    }
                    if let Err(e) = n.db.apply_commit(&event.image) {
                        n.running = false;
                        n.error = Some(e);
                        break;
                    }
                    n.append(event);
                    progress = true;
                }
            }
            if !progress {
                break;
            }
        }
        // Once every node has the same prefix, no future catch-up can reference it.
        while let Some(first) = self.0[0].log.front() {
            if !self
                .0
                .iter()
                .all(|n| n.log.front().is_some_and(|e| Rc::ptr_eq(e, first)))
            {
                break;
            }
            for n in &mut self.0 {
                n.base += 1;
                n.log.pop_front();
            }
        }
        for n in &self.0 {
            if let Some(remote) = &n.remote {
                n.db.replication_status(
                    Some(&remote.uuid),
                    remote.connected,
                    n.running,
                    n.error.as_deref().unwrap_or(""),
                    n.executed(),
                    n.received_set.clone(),
                );
                continue;
            }
            let src = n.source.map(|i| &self.0[i]);
            n.db.replication_status(
                src.map(|s| s.uuid.as_str()),
                src.is_some_and(|s| n.connected(s)),
                n.running,
                n.error.as_deref().unwrap_or(""),
                n.executed(),
                n.received_set.clone(),
            );
        }
    }
    pub fn tick(&mut self) {
        if self.0.len() == 1 && self.0[0].remote.is_some() {
            self.0[0].poll_remote();
            self.drain();
            return;
        }
        if self
            .0
            .iter()
            .any(|n| n.online && n.running && n.position() < n.received)
        {
            self.drain()
        }
    }
    pub fn reset(&mut self, seed: &Database, dual: bool, auto: bool) -> Result<()> {
        let mut fresh = vec![];
        for (i, old) in self.0.iter().enumerate() {
            let db = seed.fork();
            db.set_endpoint(old.port, i + 1);
            if let Some(alias) = &old.alias {
                db.set_hostname(alias)
            }
            let mut node = Node::new(db, old.port, i, dual)?;
            node.alias = old.alias.clone();
            if !auto {
                node.detach()
            }
            fresh.push(node)
        }
        self.0 = fresh;
        self.drain();
        Ok(())
    }
    pub fn topology(&mut self, dual: bool) -> Result<()> {
        if self
            .0
            .iter()
            .any(|n| !n.online || !n.prefix(&self.0[0]) || n.base != self.0[0].base)
        {
            return Err("Cannot restore topology with offline, ahead or divergent nodes".into());
        }
        for (i, n) in self.0.iter_mut().enumerate() {
            n.source = if i != 0 {
                Some(0)
            } else if dual {
                Some(1)
            } else {
                None
            };
            n.receiver = n.source.is_some();
            n.running = n.receiver;
            n.delay = Duration::ZERO;
            n.isolated = false;
            n.error = None;
            n.received = n.position();
            n.received_set.clear();
            n.db.set_replica_role(i > 0 && !(dual && i == 1));
        }
        self.drain();
        Ok(())
    }
    pub fn control(&mut self, id: usize, action: &str, value: u64) -> Result<()> {
        if action == "peers" {
            return Ok(());
        }
        if action == "reseed" {
            let src = usize::try_from(value).map_err(|_| "Invalid source")?;
            let source = self.0.get(src).ok_or("Invalid source")?;
            if id == src || !source.online || source.isolated {
                return Err("Source unavailable".into());
            }
            let image = source.db.fork();
            let epoch = source.epoch;
            let (ids, base, log) = (source.ids.clone(), source.base, source.log.clone());
            let n = self.0.get_mut(id).ok_or("Invalid replica")?;
            if n.online {
                return Err("Take the replica offline before replacing its data".into());
            }
            n.db.apply_commit(&image)?;
            n.db.set_replica_role(true);
            n.source = Some(src);
            n.ids = ids;
            n.base = base;
            n.epoch = epoch;
            n.log = log;
            n.received = n.position();
            n.received_set.clear();
            n.delay = Duration::ZERO;
            n.running = true;
            n.receiver = true;
            n.isolated = false;
            n.error = None;
            self.drain();
            return Ok(());
        }
        if action == "promote" {
            return self.promote(id);
        }
        let n = self.0.get_mut(id).ok_or("Invalid node")?;
        match action {
            "delay" if value <= 86400000 => n.delay = Duration::from_millis(value),
            "isolate" => n.isolated = true,
            "heal" => n.isolated = false,
            "crash" => n.online = false,
            "restart" => {
                n.db.reload_persisted();
                n.online = true
            }
            _ => return Err("Invalid node control".into()),
        }
        self.drain();
        Ok(())
    }
    fn promote(&mut self, id: usize) -> Result<()> {
        let target = self.0.get(id).ok_or("Invalid target")?;
        if !target.online || target.isolated {
            return Err("Target unavailable".into());
        }
        if self.0.iter().any(|n| !n.prefix(target)) {
            return Err("Cannot promote a stale or divergent node".into());
        }
        let pos = target.position();
        for (i, n) in self.0.iter_mut().enumerate() {
            n.source = (i != id).then_some(id);
            n.received_set.clear();
            n.running = i != id;
            n.receiver = i != id;
            n.received = if n.online && !n.isolated {
                pos
            } else {
                n.position()
            };
            n.error = None;
            n.db.set_replica_role(i != id);
        }
        self.drain();
        Ok(())
    }
    pub fn command(
        &mut self,
        i: usize,
        sql: &str,
        admin: bool,
        monitor: bool,
    ) -> Result<Option<Value>> {
        let upper = sql.trim().to_ascii_uppercase();
        if !matches!(
            upper.split_whitespace().next(),
            Some("SHOW" | "START" | "STOP" | "CHANGE" | "RESET")
        ) || (!upper.contains("REPLICA")
            && !upper.contains("BINARY LOG STATUS")
            && !upper.contains("GTIDS"))
        {
            return Ok(None);
        }
        let mut tokens = Tokenizer::new(&MySqlDialect {}, sql)
            .tokenize()
            .map_err(|_| "1064 42000 Invalid statement")?;
        tokens.retain(|t| !matches!(t, Token::Whitespace(_)));
        if tokens.last() == Some(&Token::SemiColon) {
            tokens.pop();
        }
        let parts: Vec<_> = tokens
            .iter()
            .map(|t| t.to_string().to_ascii_uppercase())
            .collect();
        let words = parts.join(" ");
        let change = words.starts_with("CHANGE REPLICATION SOURCE TO ");
        if !change
            && !matches!(
                words.as_str(),
                "SHOW REPLICA STATUS"
                    | "SHOW REPLICAS"
                    | "START REPLICA"
                    | "STOP REPLICA"
                    | "START REPLICA IO_THREAD"
                    | "STOP REPLICA IO_THREAD"
                    | "START REPLICA SQL_THREAD"
                    | "STOP REPLICA SQL_THREAD"
                    | "RESET BINARY LOGS AND GTIDS"
                    | "RESET REPLICA"
                    | "RESET REPLICA ALL"
                    | "SHOW BINARY LOG STATUS"
            )
        {
            return Ok(None);
        }
        if !(admin || monitor && words.starts_with("SHOW ")) {
            return Err("1227 42000 Access denied".into());
        }
        let node = &self.0[i];
        match words.as_str() {
            "RESET BINARY LOGS AND GTIDS" => {
                if self
                    .0
                    .iter()
                    .any(|n| n.source == Some(i) && n.connected(node))
                {
                    return Err("1186 HY000 Stop dependent replicas before resetting logs".into());
                }
                let n = &mut self.0[i];
                if !n.ids.is_empty() {
                    let mut epoch = [0; 16];
                    getrandom::fill(&mut epoch).map_err(|_| "Cannot initialize log epoch")?;
                    n.epoch = Some(epoch);
                }
                n.ids.clear();
                n.log.clear();
                n.base = 4;
                n.received = 4;
                n.received_set.clear();
                self.drain();
            }
            "SHOW BINARY LOG STATUS" => {
                return Ok(Some(
                    json!({"columns":["File","Position","Executed_Gtid_Set"],"rows":[["memory.000001",node.position(),node.executed()]]}),
                ))
            }
            "SHOW REPLICAS" => {
                let mut rows: Vec<_> = self
                    .0
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| n.source == Some(i) && n.connected(node))
                    .map(|(j, n)| {
                        json!([
                            j + 1,
                            n.advertised().0,
                            n.advertised().1,
                            i + 1,
                            n.uuid.clone()
                        ])
                    })
                    .collect();
                rows.extend(
                    node.subscribers
                        .iter()
                        .filter(|(_, (at, _, _))| at.elapsed() < Duration::from_millis(500))
                        .map(|(uuid, (_, name, port))| json!([*port, name, *port, i + 1, uuid])),
                );
                return Ok(Some(
                    json!({"columns":["Server_Id","Host","Port","Source_Id","Replica_UUID"],"rows":rows}),
                ));
            }
            "SHOW REPLICA STATUS" => {
                let mut rows = vec![];
                if let Some(link) = &node.remote {
                    let (host, port) = link.endpoint();
                    let io = if !node.receiver {
                        "No"
                    } else if link.connected {
                        "Yes"
                    } else {
                        "Connecting"
                    };
                    let error = node.error.as_deref().unwrap_or("");
                    let code = if error.is_empty() {
                        0
                    } else if error.contains("denied") {
                        1045
                    } else {
                        1236
                    };
                    rows.push(json!([
                        host,
                        port,
                        1,
                        io,
                        if node.running { "Yes" } else { "No" },
                        "memory.000001",
                        node.received,
                        node.position(),
                        (node.running && link.connected).then(|| link.lag()),
                        code,
                        error,
                        node.executed(),
                        node.received_set,
                        node.received.saturating_sub(node.position()),
                        link.uuid,
                        node.delay.as_secs(),
                        error,
                        code
                    ]));
                } else if let Some(src) = node.source {
                    let source = &self.0[src];
                    let io = if node.connected(source) {
                        "Yes"
                    } else if node.receiver {
                        "Connecting"
                    } else {
                        "No"
                    };
                    let sql = if node.running { "Yes" } else { "No" };
                    let lag = (node.running && node.connected(source)).then(|| {
                        source
                            .log
                            .get(node.log.len())
                            .map_or(0, |e| e.time.elapsed().as_secs())
                    });
                    let errno = if node.error.is_some() { 1236 } else { 0 };
                    rows.push(json!([
                        source.advertised().0,
                        source.advertised().1,
                        src + 1,
                        io,
                        sql,
                        "memory.000001",
                        node.received,
                        node.position(),
                        lag,
                        errno,
                        node.error.as_deref().unwrap_or(""),
                        node.executed(),
                        node.received_set,
                        source.position().saturating_sub(node.position()),
                        source.uuid,
                        node.delay.as_secs(),
                        node.error.as_deref().unwrap_or(""),
                        errno
                    ]));
                }
                return Ok(Some(
                    json!({"columns":["Source_Host","Source_Port","Source_Server_Id","Replica_IO_Running","Replica_SQL_Running","Source_Log_File","Read_Source_Log_Pos","Exec_Source_Log_Pos","Seconds_Behind_Source","Last_Errno","Last_Error","Executed_Gtid_Set","Retrieved_Gtid_Set","Pending_Transactions","Source_UUID","SQL_Delay","Last_SQL_Error","Last_SQL_Errno"],"rows":rows}),
                ));
            }
            cmd if cmd.starts_with("START REPLICA") || cmd.starts_with("STOP REPLICA") => {
                if node.source.is_none() && node.remote.is_none() {
                    return Err("1200 HY000 Replica is not configured".into());
                }
                let start = cmd.starts_with("START");
                if !cmd.ends_with("IO_THREAD") {
                    self.0[i].running = start;
                }
                if !cmd.ends_with("SQL_THREAD") {
                    self.0[i].receiver = start;
                }
                self.0[i].error = None;
                self.drain();
            }
            _ => {
                if node.running || node.receiver {
                    return Err("3081 HY000 Stop replica first".into());
                }
                let mut delay = node.delay;
                let mut port = node
                    .source
                    .map(|s| self.0[s].port)
                    .or_else(|| node.remote.as_ref().map(|r| r.endpoint().1));
                if change {
                    let (mut user, mut password, mut host) = (None, None, None);
                    for segment in tokens[4..].split(|t| *t == Token::Comma) {
                        let [key, Token::Eq, v] = segment else {
                            return Err("1064 42000 Invalid source option".into());
                        };
                        let value = match v {
                            Token::SingleQuotedString(x)
                            | Token::DoubleQuotedString(x)
                            | Token::Number(x, _) => x.as_str(),
                            _ => return Err("1064 42000 Invalid source option".into()),
                        };
                        match key.to_string().to_ascii_uppercase().as_str() {
                            "SOURCE_HOST" => host = Some(value),
                            "SOURCE_PORT" => {
                                port = Some(
                                    value
                                        .parse()
                                        .map_err(|_| "1231 42000 Invalid source port")?,
                                )
                            }
                            "SOURCE_DELAY" => {
                                delay = Duration::from_secs(
                                    value
                                        .parse::<u32>()
                                        .map_err(|_| "1231 42000 Invalid delay")?
                                        .into(),
                                )
                            }
                            "SOURCE_USER" => user = Some(value),
                            "SOURCE_PASSWORD" => password = Some(value),
                            "SOURCE_AUTO_POSITION" | "GET_SOURCE_PUBLIC_KEY" if value == "1" => {}
                            _ => return Err("1235 42000 Unsupported source option".into()),
                        }
                    }
                    if self.0.len() == 1 {
                        let host = host.or_else(|| node.remote.as_ref().map(|r| r.endpoint().0));
                        let peer = node
                            .peers
                            .iter()
                            .find(|p| match host {
                                Some("localhost" | "127.0.0.1") | None => port == Some(p.port),
                                Some(alias) => {
                                    alias.eq_ignore_ascii_case(&p.name)
                                        && (port == Some(3306)
                                            || port == Some(p.port)
                                            || port.is_none())
                                }
                            })
                            .ok_or("1200 HY000 Unknown local source")?
                            .clone();
                        let auth = match (user, password) {
                            (Some(u), Some(p)) => Some((u.to_owned(), p.to_owned())),
                            (None, None) => node.remote.as_ref().and_then(|r| r.auth.clone()),
                            _ => return Err("1064 42000 Supply both source credentials".into()),
                        };
                        let named = host.is_some_and(|h| h.eq_ignore_ascii_case(&peer.name));
                        let n = &mut self.0[i];
                        n.remote = Some(peer::Remote::new(peer, auth, named));
                        n.delay = delay;
                        n.error = None;
                        n.received = n.position();
                        n.received_set.clear();
                        self.drain();
                        return Ok(Some(json!({"affectedRows":0})));
                    }
                    let id = self
                        .0
                        .iter()
                        .enumerate()
                        .position(|(j, n)| {
                            if i == j {
                                return false;
                            }
                            match host {
                                Some("127.0.0.1" | "localhost") | None => Some(n.port) == port,
                                Some(alias) => {
                                    n.alias
                                        .as_ref()
                                        .is_some_and(|a| a.eq_ignore_ascii_case(alias))
                                        && (port == Some(3306)
                                            || port == Some(n.port)
                                            || port.is_none())
                                }
                            }
                        })
                        .ok_or("1200 HY000 Unknown cluster source")?;
                    match (user, password) {
                        (Some(name), Some(p)) => self.0[id].db.source_login(name, p)?,
                        (None, None) => {}
                        _ => {
                            return Err(
                                "1064 42000 Provide both replication user and password".into()
                            )
                        }
                    }
                    self.0[i].delay = delay;
                    self.0[i].received = self.0[i].position();
                    self.0[i].received_set.clear();
                    self.0[i].source = Some(id);
                } else {
                    // Discard relay state without rewinding committed rows or GTIDs.
                    let node = &mut self.0[i];
                    node.received = node.position();
                    node.received_set.clear();
                    node.delay = Duration::ZERO;
                    if words == "RESET REPLICA ALL" {
                        node.remote = None;
                        node.source = None;
                    } else if let Some(link) = &mut node.remote {
                        link.reset_relay();
                    }
                }
                self.0[i].error = None;
                self.drain();
            }
        }
        Ok(Some(json!({"affectedRows":0})))
    }
}
