mod group;
mod purged;
pub(crate) mod topology;
use super::*;
pub(super) use mylite::History;
use mylite::{ReplicationStatus, SourceOptions};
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
enum Until {
    Before(History),
    After(History),
}

struct Entry {
    image: Result<Database>,
    ddl: Option<mylite::LoggedQuery>,
    time: Instant,
    origin: String,
    seq: u64,
}
struct Projection {
    physical: Database,
    published: Result<Database>,
}
pub struct Node {
    projection: Option<Box<Projection>>,
    pub db: Database,
    pub port: u16,
    pub host: String,
    pub advertised_port: u16,
    pub standalone: bool,
    pub removed: bool,
    pub listener: Option<(mpsc::Sender<()>, thread::JoinHandle<()>)>,
    uuid: String,
    log: VecDeque<Rc<Entry>>,
    pub binlog: Rc<std::cell::RefCell<binlog::Binlog>>,
    pub checkpoints: HashMap<String, Value>,
    pub registered: BTreeMap<u32, std::rc::Weak<Value>>,
    read_coord: Option<binlog::Coordinate>,
    exec_coord: Option<binlog::Coordinate>,
    base: usize,
    ids: History,
    restored: History,
    // GTID equality alone cannot detect unlogged local writes after restart.
    pub recovery_group: usize,
    group_primary: Option<usize>,
    group_resume: Option<usize>,
    group_retry: Option<group::Rejoin>,
    source: Option<usize>,
    options: SourceOptions,
    running: bool,
    until: Option<Until>,
    receiver: bool,
    received: usize,
    received_set: String,
    error: Option<String>,
    io_error: Option<&'static str>,
    delay: Duration,
    next_event_check: Instant,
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
        let (uuid, ids) = db.node_identity()?;
        let previous = ids.text();
        db.replication_status(None, previous.clone(), &previous);
        db.set_instance_id(&uuid);
        db.start_statistics();
        db.session()?;
        let binlog = Rc::new(std::cell::RefCell::new(binlog::Binlog::new(1, previous, 4)));
        if db.has_table_store() {
            // Even without binary capture, wire dispatch must use the exact
            // GTID allocated by the durable commit, including reserved blocks.
            db.install_log_encoder(binlog::Binlog::encoder(&binlog))?;
            // Keep the implicit pre-DDL commit and the DDL in separate GTIDs.
            db.enable_ddl_capture(true);
        }
        let checkpoints = db.saved_checkpoints();
        Ok(Self {
            db,
            port,
            host: "127.0.0.1".into(),
            advertised_port: port,
            projection: None,
            group_primary: None,
            group_resume: None,
            group_retry: None,
            standalone: false,
            removed: false,
            listener: None,
            uuid,
            source,
            options: SourceOptions {
                auto_position: source.is_some(),
                ..Default::default()
            },
            running: source.is_some(),
            until: None,
            receiver: source.is_some(),
            received: 4,
            received_set: String::new(),
            base: 4,
            log: VecDeque::new(),
            registered: BTreeMap::new(),
            checkpoints,
            binlog,
            read_coord: None,
            exec_coord: None,
            restored: ids.clone(),
            recovery_group: 0,
            ids,
            error: None,
            io_error: None,
            delay: Duration::ZERO,
            next_event_check: Instant::now(),
            online: true,
            isolated: false,
        })
    }
    pub fn open_binlog(&mut self, server: u32, accounts: bool) -> Result<()> {
        self.binlog
            .borrow_mut()
            .reopen(&self.db, server, accounts, &self.ids)?;
        Ok(())
    }
    fn prefix(&self, other: &Self) -> bool {
        if self.standalone {
            return self.ids.subset(&other.ids);
        }
        (!self.db.has_table_store() || self.ids.subset(&other.ids))
            && self.recovery_group == other.recovery_group
            && self.base == other.base
            && self.log.back().is_none_or(|last| {
                other
                    .log
                    .get(self.log.len() - 1)
                    .is_some_and(|e| Rc::ptr_eq(e, last))
            })
    }
    // Installing an empty donor snapshot advances the database revision
    // without moving the log position. It must not create a local GTID.
    pub fn publication_marker(&self) -> (usize, Option<usize>) {
        (self.position(), self.group_primary)
    }
    pub fn position(&self) -> usize {
        self.base + self.log.len()
    }
    pub fn local_gtid(&self) -> (&str, u64) {
        (&self.uuid, self.ids.last(&self.uuid))
    }
    pub fn accepts_origin(&self, sid: &str, seq: u64) -> bool {
        sid.split(':').next() != Some(self.uuid.as_str()) && !self.ids.covers(sid, seq, seq)
    }
    fn executed(&self) -> String {
        self.ids.text()
    }
    pub fn before_unlogged(&self, session: &Database) -> Option<Database> {
        (!session.sql_log_bin() && self.projection.is_none()).then(|| self.db.fork())
    }
    fn skip(&mut self, prior: Option<Database>) {
        self.group_resume = None;
        self.db.take_committed_ddl();
        self.binlog.borrow_mut().skip(&self.db);
        if let Some(p) = &mut self.projection {
            p.physical = self.db.fork();
        } else if let Some(published) = prior {
            self.projection = Some(Box::new(Projection {
                physical: self.db.fork(),
                published: Ok(published),
            }));
        }
    }
    fn published(&self) -> Result<Database> {
        self.projection
            .as_ref()
            .map_or_else(|| Ok(self.db.fork()), |p| p.published.clone())
    }
    fn apply_image(
        &mut self,
        image: &Database,
        ids: &History,
        event: Option<&Entry>,
    ) -> Result<()> {
        let origin = event.map(|e| (e.origin.as_str(), e.seq, e.ddl.as_ref()));
        if let Some(p) = &mut self.projection {
            let next =
                image.project_commit(p.published.as_ref().map_err(Clone::clone)?, &p.physical)?;
            self.db.apply_logged_commit(&next, ids, origin)?;
            p.physical = next;
            p.published = Ok(image.clone());
            Ok(())
        } else {
            self.db.apply_logged_commit(image, ids, origin)
        }
    }
    fn apply_event(&mut self, event: Rc<Entry>) -> Result<()> {
        let image = event.image.as_ref().map_err(Clone::clone)?;
        let mut ids = History::default();
        if self.db.has_table_store() {
            ids = self.ids.clone();
            ids.insert(event.origin.clone(), event.seq);
        }
        self.apply_image(image, &ids, Some(&event))?;
        let physical = self.projection.as_ref().map_or(image, |p| &p.physical);
        let mut log = self.binlog.borrow_mut();
        if log.published.pop_front().is_none() {
            log.record(&event.origin, event.seq, physical, event.ddl.as_ref());
        }
        self.ids.insert(event.origin.clone(), event.seq);
        self.log.push_back(event);
        Ok(())
    }
    fn connected(&self, source: &Self) -> bool {
        self.online && source.online && self.receiver && !self.isolated && !source.isolated
    }
}
pub struct Cluster(pub Vec<Node>, pub Option<topology::Storage>);
impl Cluster {
    pub fn record_call_commits(&mut self, node: usize, session: &mut Database) -> Result<()> {
        let single = self.0.len() == 1;
        for image in session.take_call_commits() {
            Self::record(
                &mut self.0[node],
                single,
                Some(image),
                None,
                None,
                session.gtid_tag(),
            )?;
        }
        Ok(())
    }
    pub fn finish_write(
        &mut self,
        node: usize,
        session: &Database,
        prior: Option<Database>,
        origin: Option<(String, u64)>,
    ) -> Result<()> {
        if !session.sql_log_bin() {
            self.0[node].skip(prior);
            // Explicit COMMIT publishes the assigned GTID with no row events.
            if origin.is_none() {
                return Ok(());
            }
        }
        let tag = session.gtid_tag();
        let single = self.0.len() == 1;
        let n = &mut self.0[node];
        let ddl = if let Some((query, prior)) = n.db.take_committed_ddl() {
            // MySQL implicitly commits pending writes before the DDL query.
            if let Some(image) = prior {
                Self::record(n, single, Some(*image), None, None, tag)?;
            }
            query
        } else {
            None
        };
        Self::record(n, single, None, ddl, origin, tag)?;
        self.drain();
        Ok(())
    }
    fn record(
        n: &mut Node,
        single: bool,
        image: Option<Database>,
        ddl: Option<mylite::LoggedQuery>,
        origin: Option<(String, u64)>,
        tag: Option<&str>,
    ) -> Result<()> {
        n.group_resume = None;
        let published = n.binlog.borrow_mut().published.pop_front();
        let (sid, seq) = if let Some(pair) = published {
            pair
        } else {
            let (sid, seq) = origin.unwrap_or_else(|| {
                let sid = n.db.automatic_sid(&n.uuid, tag);
                let claimed = |seq| n.db.gtid_claimed(&sid, seq);
                let seq = match n.db.group_gtid_block_size(&sid) {
                    Some(size) => {
                        n.db.allocate_group_sequence(&n.ids, &sid, &n.uuid, size, claimed)
                    }
                    None => n.ids.next_free(&sid, claimed),
                };
                (sid, seq)
            });
            // Empty explicit commits and account commands have no staged
            // table image. Persist their log and history before publishing.
            let mut log = n.binlog.borrow_mut();
            let record = |draft: &mut binlog::Binlog| {
                draft.record(&sid, seq, image.as_ref().unwrap_or(&n.db), ddl.as_ref());
                Ok(())
            };
            if n.db.has_table_store() {
                let mut ids = n.ids.clone();
                ids.insert(sid.clone(), seq);
                if n.db.history_saved(&ids) {
                    record(&mut log)?;
                } else {
                    log.change(&n.db, &ids, record)?;
                }
            } else {
                record(&mut log)?;
            }
            (sid, seq)
        };
        n.ids.insert(sid.clone(), seq);
        n.db.group_committed(&sid, seq, false);
        let published = if let Some(p) = &mut n.projection {
            let physical = image.unwrap_or_else(|| n.db.fork());
            p.published = p
                .published
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|prev| physical.project_commit(&p.physical, prev));
            p.physical = physical;
            p.published.clone()
        } else if single {
            n.base += 1;
            return Ok(());
        } else {
            Ok(image.unwrap_or_else(|| n.db.fork()))
        };
        if single {
            n.base += 1;
        } else {
            n.log.push_back(Rc::new(Entry {
                image: published,
                ddl,
                time: Instant::now(),
                origin: sid,
                seq,
            }));
        }
        Ok(())
    }
    pub fn drain(&mut self) {
        self.drain_groups();
        for _ in 0..self.0.len() {
            let mut progress = false;
            for i in 0..self.0.len() {
                let Some(src) = self.0[i].source else {
                    continue;
                };
                if !self.0[i].online {
                    continue;
                }
                if self.0[i].connected(&self.0[src])
                    && (self.0[src]
                        .binlog
                        .borrow()
                        .missing_history(self.0[i].received)
                        || !self.0[src].restored.subset(&self.0[i].ids))
                {
                    // Do not recover purged events from the simulator's snapshots.
                    // Previously received events may still be applied locally.
                    self.0[i].receiver = false;
                    self.0[i].io_error = Some("The source has purged binary logs containing GTIDs that the replica requires.");
                }
                if self.0[i].connected(&self.0[src]) {
                    let coord = self.0[src]
                        .binlog
                        .borrow()
                        .coordinate(self.0[src].position());
                    self.0[i].read_coord = Some(coord);
                    self.0[i].received = self.0[src].position();
                    self.0[i].received_set = self.0[src].executed();
                }
                let n = &self.0[i];
                if !n.running {
                    continue;
                }
                if matches!(&n.until, Some(Until::After(set)) if set.subset(&n.ids)) {
                    self.0[i].running = false;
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
                // A standalone source may have compacted its history before
                // this replica existed. Bootstrap it from the committed image.
                if n.standalone && n.position() < source.base && n.connected(source) {
                    if n.until.is_some() {
                        // An image cannot be applied partway through its history.
                        self.0[i].running = false;
                        self.0[i].error =
                            Some("UNTIL requires retained transaction history".into());
                        continue;
                    }
                    let image = source.published();
                    let ids = source.ids.clone();
                    let position = source.position();
                    let n = &mut self.0[i];
                    if let Err(e) = image.and_then(|img| n.apply_image(&img, &ids, None)) {
                        n.running = false;
                        n.error = Some(e);
                        continue;
                    }
                    n.checkpoints.clear();
                    n.ids = ids;
                    n.base = position;
                    n.binlog
                        .borrow_mut()
                        .reset(&n.db, 1, n.executed(), position);
                    n.log.clear();
                    progress = true;
                }
                while self.0[i].position() < self.0[i].received {
                    let Some(event) = self.0[src]
                        .log
                        .get(self.0[i].position().saturating_sub(self.0[src].base))
                        .cloned()
                    else {
                        break;
                    };
                    let n = &mut self.0[i];
                    if matches!(&n.until, Some(Until::Before(set)) if set.covers(&event.origin, event.seq, event.seq))
                    {
                        n.running = false;
                        break;
                    }
                    if event.time.elapsed() < n.delay {
                        break;
                    }
                    if let Err(e) = n.apply_event(event) {
                        n.running = false;
                        n.error = Some(e);
                        break;
                    }
                    progress = true;
                    if matches!(&n.until, Some(Until::After(set)) if set.subset(&n.ids)) {
                        n.running = false;
                        break;
                    }
                }
            }
            if !progress {
                break;
            }
        }
        // Receiver and applier can pause independently across file boundaries.
        for i in 0..self.0.len() {
            let n = &self.0[i];
            if let Some(src) = n.source.filter(|_| n.running && n.online) {
                self.0[i].exec_coord = if n.position() == n.received {
                    n.read_coord
                } else {
                    Some(self.0[src].binlog.borrow().coordinate(n.position()))
                };
            }
        }
        // Retain images only until direct downstream replicas have applied them.
        // Standalone nodes can form unrelated topologies in one process.
        if self.0[0].standalone {
            let mut applied: Vec<_> = self.0.iter().map(Node::position).collect();
            let mut resume = BTreeMap::new();
            for n in &self.0 {
                if let Some(src) = n.source {
                    applied[src] = applied[src].min(n.position());
                }
                // Leave a bounded replay window for a cleanly stopped member.
                if let Some(src) = n.group_resume {
                    let pos = n.position();
                    if self.0[src].position().saturating_sub(pos) <= group::RECOVERY_LIMIT {
                        let oldest = resume.entry(src).or_insert(pos);
                        *oldest = (*oldest).min(pos);
                    }
                }
            }
            // Active secondaries share the same Rc<Entry> images. Keep a
            // reference on each eligible successor until the cursor expires.
            for (i, n) in self.0.iter().enumerate() {
                if let Some(&pos) = resume.get(&n.group_primary.unwrap_or(i)) {
                    applied[i] = applied[i].min(pos);
                }
            }
            for (n, through) in self.0.iter_mut().zip(applied) {
                while n.base < through {
                    n.log.pop_front();
                    n.base += 1;
                }
            }
        }
        // Once every node has the same prefix, no future catch-up can reference it.
        while let Some(first) = self.0[0].log.front().filter(|_| !self.0[0].standalone) {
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
            let status = n.source.map(|i| {
                let source = &self.0[i];
                ReplicationStatus {
                    options: n.options.clone(),
                    host: source.host.clone(),
                    port: source.advertised_port,
                    uuid: source.uuid.clone(),
                    delay: n.delay.as_secs(),
                    receiver: n.connected(source),
                    running: n.running,
                    error: n.io_error.unwrap_or_default().into(),
                    io_errno: if n.io_error.is_some() { 13114 } else { 0 },
                    received: n.received_set.clone(),
                }
            });
            n.db.replication_status(status, n.executed(), n.binlog.borrow().purged());
        }
    }
    pub fn scheduling(&self) -> bool {
        self.0.iter().any(|n| {
            n.online
                && (n.group_retry.is_some()
                    || (n.source.is_none() && n.db.event_scheduler_enabled()))
        })
    }
    pub fn tick(&mut self) {
        let now = Instant::now();
        self.retry_groups(now);
        for id in 0..self.0.len() {
            let node = &mut self.0[id];
            if !node.online
                || node.source.is_some()
                || node.next_event_check > now
                || !node.db.event_scheduler_enabled()
            {
                continue;
            }
            node.next_event_check = now + Duration::from_millis(100);
            // Bound the work per tick so a busy schedule cannot starve clients.
            for _ in 0..16 {
                let before = self.0[id].db.committed_revision();
                let Some(mut worker) = self.0[id].db.run_due_event() else {
                    break;
                };
                if self.0[id].db.committed_revision() != before {
                    if let Err(e) = self
                        .record_call_commits(id, &mut worker)
                        .and_then(|_| self.finish_write(id, &worker, None, None))
                    {
                        eprintln!("Event commit failed: {e}");
                        break;
                    }
                }
            }
        }
        if self
            .0
            .iter()
            .any(|n| n.online && n.running && n.position() < n.received)
        {
            self.drain()
        }
    }
    pub fn control(&mut self, id: usize, action: &str, value: u64) -> Result<()> {
        if matches!(action, "remove" | "crash" | "restart") {
            if let Some(node) = self.0.get_mut(id) {
                node.group_retry = None;
            }
        }
        if matches!(action, "remove" | "crash" | "isolate" | "restart")
            && self.0.get(id).is_some_and(|n| n.db.group_online())
        {
            if action == "isolate" {
                self.0[id].isolated = true;
            }
            self.leave_group(id, action == "restart");
        }
        if action == "remove" {
            let n = self.0.get_mut(id).ok_or("Invalid node")?;
            if !n.standalone || n.removed {
                return Err("Invalid standalone node".into());
            }
            if let Some((stop, listener)) = n.listener.take() {
                let _ = stop.send(());
                let _ = listener.join();
            }
            n.online = false;
            n.group_resume = None;
            n.removed = true;
            n.source = None;
            n.log.clear();
            n.ids.clear();
            n.restored.clear();
            n.checkpoints.clear();
            n.db = Database::new();
            for child in self.0.iter_mut().filter(|n| n.source == Some(id)) {
                child.running = false;
                child.receiver = false;
                child.source = None;
                child.options = SourceOptions {
                    auto_position: false,
                    ..Default::default()
                };
                child.io_error = None;
                child.error = Some("Source stopped".into());
            }
            self.drain();
            return Ok(());
        }
        if action == "reseed" {
            let src = usize::try_from(value).map_err(|_| "Invalid source")?;
            let source = self.0.get(src).ok_or("Invalid source")?;
            if id == src || !source.online || source.isolated {
                return Err("Source unavailable".into());
            }
            let recovery_group = source.recovery_group;
            let image = source.db.fork();
            let source_projection = source.projection.as_ref().map(|p| {
                Box::new(Projection {
                    physical: image.clone(),
                    published: p.published.clone(),
                })
            });
            let (ids, base, log) = (source.ids.clone(), source.base, source.log.clone());
            if self.0.get(id).ok_or("Invalid replica")?.online {
                return Err("Take the replica offline before replacing its data".into());
            }
            self.0[id].db.apply_commit_with_history(&image, &ids)?;
            self.persist_links(|t| {
                t.links[id].follow(Some(src));
                t.links[id].delay = Duration::ZERO;
            })?;
            let n = &mut self.0[id];
            if n.db.has_table_store() {
                n.restored = ids.clone();
            }
            n.recovery_group = recovery_group;
            n.projection = source_projection;
            n.checkpoints.clear();
            n.db.set_replica_role(true);
            n.source = Some(src);
            n.options = SourceOptions {
                auto_position: true,
                ..Default::default()
            };
            n.ids = ids;
            n.base = base;
            n.log = log;
            n.binlog
                .borrow_mut()
                .reset(&n.db, 1, n.executed(), n.position());
            if n.db.has_table_store() {
                n.binlog.borrow().save(&n.db, &n.ids)?;
            }
            n.received = n.position();
            n.received_set.clear();
            n.delay = Duration::ZERO;
            n.until = None;
            n.running = true;
            n.receiver = true;
            n.isolated = false;
            n.io_error = None;
            n.error = None;
            self.drain();
            return Ok(());
        }
        if action == "promote" {
            return self.promote(id);
        }
        if action == "delay" && value <= 86400000 && id < self.0.len() {
            self.persist_links(|t| t.links[id].delay = Duration::from_millis(value))?;
        }
        let n = self.0.get_mut(id).ok_or("Invalid node")?;
        match action {
            "delay" if value <= 86400000 => n.delay = Duration::from_millis(value),
            "isolate" => n.isolated = true,
            "heal" => {
                if n.isolated {
                    n.isolated = false;
                    self.heal_group(id);
                }
            }
            "crash" => n.online = false,
            "restart" => {
                n.db.restart_globals();
                n.db.start_statistics();
                n.online = true;
                self.start_group_on_boot(id);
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
        self.persist_links(|t| {
            t.primary = id;
            for (i, link) in t.links.iter_mut().enumerate() {
                link.follow((i != id).then_some(id));
            }
        })?;
        for (i, n) in self.0.iter_mut().enumerate() {
            n.source = (i != id).then_some(id);
            n.options = SourceOptions {
                auto_position: n.source.is_some(),
                ..Default::default()
            };
            n.received_set.clear();
            n.until = None;
            n.running = i != id;
            n.receiver = i != id;
            n.received = if n.online && !n.isolated {
                pos
            } else {
                n.position()
            };
            n.io_error = None;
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
        session: &mut Database,
    ) -> Result<Option<Value>> {
        let upper = sql.trim().to_ascii_uppercase();
        let setting = upper.starts_with("SET") && upper.contains("GTID_PURGED");
        let switch =
            upper.starts_with("SELECT") && upper.contains("GROUP_REPLICATION_SET_AS_PRIMARY");
        if !setting
            && !switch
            && (!matches!(
                upper.split_whitespace().next(),
                Some("SHOW" | "START" | "STOP" | "CHANGE" | "RESET" | "FLUSH" | "PURGE")
            ) || (!upper.contains("REPLICA")
                && !upper.contains("BINARY")
                && !upper.contains("BINLOG")
                && !upper.starts_with("FLUSH")
                && !upper.starts_with("RESET")))
        {
            return Ok(None);
        }
        let mut tokens = Tokenizer::new(&MySqlDialect {}, sql)
            .tokenize()
            .map_err(|_| "1064 42000 Invalid statement")?;
        if setting {
            // mysqldump emits its additive prefix in a versioned comment.
            for token in &mut tokens {
                if matches!(token,Token::Whitespace(sqlparser::tokenizer::Whitespace::MultiLineComment(s)) if s.trim()=="!80000 '+'")
                {
                    *token = Token::SingleQuotedString("+".into());
                }
            }
        }
        tokens.retain(|t| !matches!(t, Token::Whitespace(_)));
        if tokens.last() == Some(&Token::SemiColon) {
            tokens.pop();
        }
        if switch {
            if let [select, fun, Token::LParen, Token::SingleQuotedString(uuid), Token::RParen, rest @ ..] =
                tokens.as_slice()
            {
                if select.to_string().eq_ignore_ascii_case("SELECT")
                    && fun
                        .to_string()
                        .eq_ignore_ascii_case("GROUP_REPLICATION_SET_AS_PRIMARY")
                {
                    let label = match rest {
                        [] => sql.trim().trim_end_matches(';')[6..].trim().to_owned(),
                        [a, Token::Word(alias)] if a.to_string().eq_ignore_ascii_case("AS") => {
                            alias.value.clone()
                        }
                        _ => return Ok(None),
                    };
                    return self.group_switch(i, session, uuid, &label).map(Some);
                }
            }
            return Ok(None);
        }
        if setting && self.0[i].set_purged(session, &tokens)? {
            self.drain();
            return Ok(Some(json!({"affectedRows":0})));
        }
        let mut channel = None;
        if let [.., f, c, Token::SingleQuotedString(name) | Token::DoubleQuotedString(name)] =
            tokens.as_slice()
        {
            if f.to_string().eq_ignore_ascii_case("FOR")
                && c.to_string().eq_ignore_ascii_case("CHANNEL")
            {
                channel = Some(name.to_ascii_lowercase());
                tokens.truncate(tokens.len() - 3);
            }
        }
        let parts: Vec<_> = tokens
            .iter()
            .map(|t| t.to_string().to_ascii_uppercase())
            .collect();
        let mut words = parts.join(" ");
        let mut until = None;
        if words.starts_with("START REPLICA UNTIL ")
            || words.starts_with("START REPLICA SQL_THREAD UNTIL ")
        {
            let pos = parts.len().saturating_sub(4);
            if parts[pos] != "UNTIL" || parts[pos + 2] != "=" {
                return Err("1064 42000 Invalid UNTIL clause".into());
            }
            let set = History::parse(binlog::literal(tokens.last())?)?;
            until = Some(match parts[pos + 1].as_str() {
                "SQL_BEFORE_GTIDS" => Until::Before(set),
                "SQL_AFTER_GTIDS" => Until::After(set),
                _ => return Err("1064 42000 Invalid UNTIL condition".into()),
            });
            words = parts[..pos].join(" ");
        }
        if channel.is_none() && words == "START GROUP_REPLICATION" && session.group_join_requested()
        {
            return self.join_group(i, session).map(Some);
        }
        if channel.is_none() && words == "STOP GROUP_REPLICATION" && session.group_online() {
            if !session.has_global_privilege("GROUP_REPLICATION_ADMIN") {
                return Err("1227 42000 Access denied".into());
            }
            self.leave_group(i, true);
            return Ok(Some(json!({"affectedRows":0})));
        }
        let change = words.starts_with("CHANGE REPLICATION SOURCE TO ");
        let events = words == "SHOW BINLOG EVENTS" || words.starts_with("SHOW BINLOG EVENTS ");
        let purge = words.starts_with("PURGE BINARY LOGS TO ");
        let reset_to = words.starts_with("RESET BINARY LOGS AND GTIDS TO ");
        if !change
            && !events
            && !purge
            && !reset_to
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
                    | "RESET MASTER"
                    | "RESET BINARY LOGS AND GTIDS"
                    | "RESET REPLICA"
                    | "RESET REPLICA ALL"
                    | "SHOW BINARY LOGS"
                    | "FLUSH LOGS"
                    | "FLUSH BINARY LOGS"
                    | "SHOW BINARY LOG STATUS"
            )
        {
            return Ok(None);
        }
        if channel.is_some() && !change && !words.split_whitespace().any(|word| word == "REPLICA") {
            return Err("1064 42000 Invalid FOR CHANNEL clause".into());
        }
        session.replication_diagnostics(None);
        let privilege = match words.as_str() {
            _ if events => "REPLICATION SLAVE",
            _ if purge => "BINLOG_ADMIN",
            "FLUSH BINARY LOGS" | "FLUSH LOGS" => "RELOAD",
            "SHOW REPLICAS" => "REPLICATION SLAVE",
            "SHOW REPLICA STATUS" | "SHOW BINARY LOG STATUS" | "SHOW BINARY LOGS" => {
                "REPLICATION CLIENT"
            }
            cmd if cmd.starts_with("RESET ") => "RELOAD",
            _ => "REPLICATION_SLAVE_ADMIN",
        };
        if !session.has_global_privilege(privilege) {
            return Err("1227 42000 Access denied".into());
        }
        let node = &self.0[i];
        let selected = channel.as_deref().unwrap_or("");
        if session.group_online()
            && (change || words.starts_with("RESET BINARY LOGS") || words == "RESET MASTER")
        {
            return Err("1235 42000 Unsupported while Group Replication is running".into());
        }
        let configured = node.source.is_some() && node.options.channel == selected;
        if change && selected.chars().count() > 64 {
            return Err("3076 HY000 Channel name is invalid or too long".into());
        }
        if change && selected == "group_replication_recovery" && session.group_installed() {
            let (mut user, mut password) = (None, None);
            for segment in tokens[4..].split(|t| *t == Token::Comma) {
                let [key, Token::Eq, Token::SingleQuotedString(value) | Token::DoubleQuotedString(value)] =
                    segment
                else {
                    return Err("1064 42000 Invalid recovery option".into());
                };
                match key.to_string().to_ascii_uppercase().as_str() {
                    "SOURCE_USER" if user.is_none() => user = Some(value),
                    "SOURCE_PASSWORD" if password.is_none() => password = Some(value),
                    _ => {
                        return Err("3139 HY000 Cannot configure a Group Replication channel".into())
                    }
                }
            }
            session.set_group_recovery(
                user.ok_or("1064 42000 Missing recovery user")?,
                password.ok_or("1064 42000 Missing recovery password")?,
            )?;
            return Ok(Some(json!({"affectedRows":0})));
        }
        if change
            && matches!(
                selected,
                "group_replication_applier" | "group_replication_recovery"
            )
        {
            return Err("3139 HY000 Cannot configure a Group Replication channel".into());
        }
        if change && node.source.is_some() && !configured {
            return Err(
                "1235 42000 Multiple simultaneous replication channels are unsupported".into(),
            );
        }
        if !change && !selected.is_empty() && !configured {
            return Err(format!(
                "3074 HY000 Replica channel '{selected}' does not exist."
            ));
        }
        let applies = channel.is_none() || configured;
        match words.as_str() {
            _ if events => {
                return node
                    .binlog
                    .borrow()
                    .events(&tokens[3..], node.db.release_name(), i + 1)
                    .map(Some)
            }
            _ if purge => {
                if tokens.len() != 5 {
                    return Err("1064 42000 Invalid purge syntax".into());
                }
                let target = binlog::literal(tokens.get(4))?;
                let n = &mut self.0[i];
                n.binlog
                    .borrow_mut()
                    .change(&n.db, &n.ids, |log| log.purge(target))?;
                self.drain();
            }
            "FLUSH BINARY LOGS" | "FLUSH LOGS" => {
                let executed = node.executed();
                let position = node.position();
                let n = &mut self.0[i];
                n.binlog
                    .borrow_mut()
                    .change(&n.db, &n.ids, |log| log.rotate(executed, position))?;
                self.drain();
            }
            "SHOW BINARY LOGS" => return Ok(Some(node.binlog.borrow().list())),
            "SHOW BINARY LOG STATUS" => {
                return Ok(Some(node.binlog.borrow().status(node.executed())))
            }
            cmd if cmd.starts_with("RESET BINARY LOGS AND GTIDS") || cmd == "RESET MASTER" => {
                let index = if reset_to {
                    binlog::reset_index(&tokens[5..])?
                } else {
                    1
                };
                if node.running
                    || node.receiver
                    || self
                        .0
                        .iter()
                        .any(|n| n.source == Some(i) && (n.receiver || n.running))
                {
                    return Err("3081 HY000 Stop replication before resetting binary logs".into());
                }
                let n = &mut self.0[i];
                n.binlog
                    .borrow_mut()
                    .change(&n.db, &History::default(), |log| {
                        log.reset(&n.db, index, String::new(), 4);
                        Ok(())
                    })?;
                n.group_resume = None;
                n.base = 4;
                n.ids.clear();
                n.restored.clear();
                n.log.clear();
                n.received = 4;
                n.received_set.clear();
                n.io_error = None;
                n.error = None;
                self.drain();
            }
            "SHOW REPLICAS" => {
                let rows: Vec<_> = self
                    .0
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| n.source == Some(i) && n.connected(node))
                    .map(|(j, n)| json!([j + 1, n.host, n.advertised_port, i + 1, n.uuid.clone()]))
                    .chain(
                        node.registered
                            .values()
                            .filter_map(|r| r.upgrade().map(|v| (*v).clone())),
                    )
                    .collect();
                return Ok(Some(
                    json!({"columns":["Server_Id","Host","Port","Source_Id","Replica_UUID"],"rows":rows}),
                ));
            }
            "SHOW REPLICA STATUS" => {
                let mut rows = vec![];
                if let Some(src) = node.source.filter(|_| applies) {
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
                            .get(node.position().saturating_sub(source.base))
                            .map_or(0, |e| e.time.elapsed().as_secs())
                    });
                    let read = node
                        .read_coord
                        .unwrap_or_else(|| source.binlog.borrow().coordinate(node.received));
                    let applied = node
                        .exec_coord
                        .unwrap_or_else(|| source.binlog.borrow().coordinate(node.position()));
                    let errno = if node.error.is_some() { 1236 } else { 0 };
                    rows.push(json!([
                        source.host,
                        source.advertised_port,
                        src + 1,
                        io,
                        sql,
                        read.name(),
                        read.offset,
                        applied.offset,
                        lag,
                        errno,
                        node.error.as_deref().unwrap_or(""),
                        node.executed(),
                        node.received_set,
                        source.position().saturating_sub(node.position()),
                        source.uuid,
                        node.delay.as_secs(),
                        node.error.as_deref().unwrap_or(""),
                        errno,
                        node.options.channel,
                        node.options.user,
                        u8::from(node.options.auto_position),
                        node.options.connect_retry,
                        node.options.retry_count,
                        applied.name(),
                        if node.io_error.is_some() { 13114 } else { 0 },
                        node.io_error.unwrap_or_default()
                    ]));
                }
                return Ok(Some(
                    json!({"columns":["Source_Host","Source_Port","Source_Server_Id","Replica_IO_Running","Replica_SQL_Running","Source_Log_File","Read_Source_Log_Pos","Exec_Source_Log_Pos","Seconds_Behind_Source","Last_Errno","Last_Error","Executed_Gtid_Set","Retrieved_Gtid_Set","Pending_Transactions","Source_UUID","SQL_Delay","Last_SQL_Error","Last_SQL_Errno","Channel_Name","Source_User","Auto_Position","Connect_Retry","Source_Retry_Count","Relay_Source_Log_File","Last_IO_Errno","Last_IO_Error"],"rows":rows}),
                ));
            }
            cmd if cmd.starts_with("START REPLICA") || cmd.starts_with("STOP REPLICA") => {
                let start = cmd.starts_with("START");
                let io = !cmd.ends_with("SQL_THREAD");
                let sql = !cmd.ends_with("IO_THREAD");
                if (!io || (applies && node.receiver) == start)
                    && (!sql || (applies && node.running) == start)
                {
                    let name = channel.as_ref().unwrap_or(&node.options.channel);
                    // The reference message for ER_REPLICA_CHANNEL_WAS_RUNNING
                    // uses three consecutive n characters.
                    let (code, state) = if start {
                        (3083, "runnning")
                    } else {
                        (3084, "stopped")
                    };
                    session.replication_diagnostics(Some((
                        code,
                        format!("Replication thread(s) for channel '{name}' are already {state}."),
                    )));
                    return Ok(Some(json!({"affectedRows":0})));
                }
                if !applies || node.source.is_none() {
                    return Err("1200 HY000 Replica is not configured".into());
                }
                self.persist_links(|t| {
                    if sql {
                        // A bounded applier must never resume unbounded after restart.
                        t.links[i].running = start && until.is_none();
                    }
                    if io {
                        t.links[i].receiver = start;
                    }
                })?;
                if sql {
                    self.0[i].running = start;
                    self.0[i].until = until;
                }
                if io {
                    if start {
                        self.0[i].io_error = None;
                    }
                    self.0[i].receiver = start;
                }
                self.0[i].error = None;
                self.drain();
            }
            _ => {
                if !change && !applies {
                    return Ok(Some(json!({"affectedRows":0})));
                }
                if node.running || node.receiver {
                    return Err("3081 HY000 Stop replica first".into());
                }
                let mut delay = node.delay;
                let mut options = node.options.clone();
                let mut heartbeat = None;
                if node.source.is_none() {
                    options.heartbeat_ms = session
                        .replica_net_timeout()
                        .saturating_mul(500)
                        .min(4_294_967_000);
                }
                let mut host = None;
                let mut port: Option<u16> = None;
                if change {
                    let (mut user, mut password) = (None, None);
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
                                let seconds = value
                                    .parse::<u64>()
                                    .map_err(|_| "1231 42000 Invalid delay")?;
                                if seconds > i32::MAX as u64 {
                                    return Err("1729 HY000 Source delay exceeds maximum".into());
                                }
                                delay = Duration::from_secs(seconds);
                            }
                            "SOURCE_CONNECT_RETRY" => {
                                let seconds = value
                                    .parse::<u32>()
                                    .map_err(|_| "1231 42000 Invalid connect retry")?;
                                if seconds != 0 {
                                    options.connect_retry = seconds;
                                }
                            }
                            "SOURCE_RETRY_COUNT" => {
                                options.retry_count = value
                                    .parse()
                                    .map_err(|_| "1231 42000 Invalid retry count")?;
                            }
                            "SOURCE_HEARTBEAT_PERIOD" => {
                                let seconds = value
                                    .parse::<f32>()
                                    .map_err(|_| "1624 HY000 Invalid heartbeat period")?;
                                if !(0.0..=4294967.0).contains(&seconds) {
                                    return Err("1624 HY000 Invalid heartbeat period".into());
                                }
                                heartbeat = Some(seconds);
                                options.heartbeat_ms = if seconds < 0.001 {
                                    0
                                } else {
                                    (f64::from(seconds) * 1000.0).round() as u32
                                };
                            }
                            "GET_SOURCE_PUBLIC_KEY" => {
                                options.get_public_key = value
                                    .parse::<u64>()
                                    .map_err(|_| "1231 42000 Invalid public key setting")?
                                    != 0
                            }
                            "SOURCE_SSL" => {
                                options.ssl = Some(
                                    value
                                        .parse::<u64>()
                                        .map_err(|_| "1231 42000 Invalid SSL setting")?
                                        != 0,
                                )
                            }
                            "SOURCE_USER" => user = Some(value),
                            "SOURCE_PASSWORD" => password = Some(value),
                            "SOURCE_AUTO_POSITION" if matches!(value, "0" | "1") => {
                                options.auto_position = value == "1"
                            }
                            _ => return Err("1235 42000 Unsupported source option".into()),
                        }
                    }
                    // Resolve only registered endpoints. Never perform DNS or
                    // open a network connection for user-provided hostnames.
                    let id = self
                        .0
                        .iter()
                        .enumerate()
                        .find_map(|(idx, n)| {
                            if idx == i || n.removed {
                                return None;
                            }
                            let matched = match host {
                                Some(h)
                                    if !h.eq_ignore_ascii_case("localhost") && h != "127.0.0.1" =>
                                {
                                    h.eq_ignore_ascii_case(&n.host)
                                        && port
                                            .is_none_or(|p| p == n.advertised_port || p == n.port)
                                }
                                _ => port.map_or(node.source == Some(idx), |p| p == n.port),
                            };
                            matched.then_some(idx)
                        })
                        .ok_or("1200 HY000 Unknown cluster source")?;
                    match (user, password) {
                        (Some(name), Some(p)) => self.0[id].db.source_login(name, p)?,
                        (None, None) if node.standalone && node.source != Some(id) => {
                            return Err("1045 28000 Replication source credentials required".into())
                        }
                        (None, None) => {}
                        _ => {
                            return Err(
                                "1064 42000 Provide both replication user and password".into()
                            )
                        }
                    }
                    if let Some(seconds) = heartbeat {
                        session.heartbeat_warning(seconds);
                    }
                    options.channel = selected.to_owned();
                    if let Some(name) = user {
                        options.user = name.to_owned();
                    }
                    self.persist_links(|t| {
                        let link = &mut t.links[i];
                        link.source = Some(id);
                        link.delay = delay;
                        link.options = options.clone();
                    })?;
                    self.0[i].options = options;
                    self.0[i].delay = delay;
                    self.0[i].read_coord = None;
                    self.0[i].exec_coord = None;
                    self.0[i].received = self.0[i].position();
                    self.0[i].received_set.clear();
                    self.0[i].source = Some(id);
                } else {
                    self.persist_links(|t| {
                        let link = &mut t.links[i];
                        link.delay = Duration::ZERO;
                        if words == "RESET REPLICA ALL" {
                            link.source = None;
                            link.options = SourceOptions::default();
                        }
                    })?;
                    self.0[i].delay = Duration::ZERO;
                    self.0[i].read_coord = None;
                    self.0[i].exec_coord = None;
                    self.0[i].received = self.0[i].position();
                    self.0[i].received_set.clear();
                    if words == "RESET REPLICA ALL" {
                        self.0[i].source = None;
                        self.0[i].options = SourceOptions {
                            auto_position: false,
                            ..Default::default()
                        };
                    }
                }
                self.0[i].io_error = None;
                self.0[i].error = None;
                self.drain();
            }
        }
        Ok(Some(json!({"affectedRows":0})))
    }
}
