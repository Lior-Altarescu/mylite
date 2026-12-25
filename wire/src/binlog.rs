// SQL-visible file index. Replication snapshots can be compacted independently
// of log rotation. Keep GTID ranges here, never SQL text or account secrets.
mod archive;
mod executed;
mod stream;
mod tagged;
use super::*;
use executed::Executed;
use sqlparser::tokenizer::Token;
use std::{collections::VecDeque, rc::Rc};
use stream::Stream;

const INVALID: &str = "1064 42000 Invalid binary log syntax";
const FORMAT_END: usize = 127;
const GTID_SIZE: usize = 77;

#[derive(Clone)]
struct Run {
    origin: String,
    first: u64,
    last: u64,
}

pub struct Follower {
    file: u32,
    identity: Rc<()>,
    next: usize,
    executed: Executed,
    skipping: bool,
    finite: bool,
    heartbeat: std::time::Duration,
    last_send: std::time::Instant,
}

#[derive(Clone)]
struct File {
    identity: Rc<()>,
    stream: Option<Stream>,
    purged_before: usize,
    index: u32,
    header_size: usize,
    previous: String,
    first_commit: usize,
    commits: usize,
    runs: Vec<Run>,
}

impl File {
    fn new(index: u32, previous: String, first_commit: usize) -> Self {
        Self {
            identity: Rc::new(()),
            stream: None,
            purged_before: 0,
            index,
            header_size: FORMAT_END + 23 + previous_data(&previous).len(),
            previous,
            first_commit,
            commits: 0,
            runs: Vec::new(),
        }
    }
    fn name(&self) -> String {
        format!("binlog.{:06}", self.index)
    }
    fn header(&self) -> usize {
        self.header_size
    }
    fn end(&self) -> usize {
        self.stream
            .as_ref()
            .and_then(|s| s.ends.last().copied())
            .unwrap_or_else(|| self.header() + self.commits * GTID_SIZE)
    }
    fn size(&self, next: Option<&File>) -> usize {
        self.end() + next.map_or(0, |file| 31 + file.name().len())
    }
}

#[derive(Clone, Copy)]
pub struct Coordinate {
    pub file: u32,
    pub offset: usize,
}
impl Coordinate {
    pub fn name(self) -> String {
        format!("binlog.{:06}", self.file)
    }
}

#[derive(Clone)]
struct Capture {
    accounts: bool,
    server: u32,
    previous: Database,
}
#[derive(Clone)]
pub struct Binlog {
    // Core commits can publish several groups before wire dispatch resumes.
    pub published: VecDeque<(String, u64)>,
    files: VecDeque<File>,
    capture: Option<Capture>,
    pub(super) seeded: String,
    purged: String,
}
impl Binlog {
    pub fn new(index: u32, previous: String, position: usize) -> Self {
        Self {
            published: VecDeque::new(),
            purged: previous.clone(),
            files: VecDeque::from([File::new(index, previous, position)]),
            capture: None,
            seeded: String::new(),
        }
    }
    pub fn enable(&mut self, db: &Database, server: u32, accounts: bool) {
        db.enable_ddl_capture(accounts);
        let f = self.files.back_mut().unwrap();
        f.stream = Some(Stream::new(server, db.release_name(), &f.previous));
        self.capture = Some(Capture {
            accounts,
            server,
            previous: db.fork(),
        });
    }
    pub fn reset(&mut self, db: &Database, index: u32, previous: String, position: usize) {
        let server = self.capture.as_ref().map(|c| (c.server, c.accounts));
        *self = Self::new(index, previous, position);
        if let Some((id, accounts)) = server {
            self.enable(db, id, accounts);
        }
    }
    pub fn dump(
        &self,
        mut input: Reader<'_>,
        checksum: bool,
        heartbeat_ns: u64,
    ) -> Result<(Packets, Option<Follower>)> {
        let from = input.number(4)? as usize;
        let flags = input.number(2)?;
        let id = input.number(4)?;
        // BINLOG_DUMP_NON_BLOCK and BINLOG_THROUGH_POSITION.
        if flags & !3 != 0 {
            return Err(format!("1235 42000 Unsupported dump flags {flags}"));
        }
        let name = input.text()?;
        let file = self
            .files
            .iter()
            .find(|f| name.is_empty() || f.name() == name)
            .ok_or("1236 HY000 Could not find requested log")?;
        let stream = file
            .stream
            .as_ref()
            .ok_or("1236 HY000 Binary capture disabled or file contains unsupported changes")?;
        let mut packets = stream.packets(&file.name(), from, checksum)?;
        // A nonblocking dump still crosses rotation until the current file.
        let finite = flags & 1 != 0 || id == 0;
        let follower = if !finite || file.index != self.current().index {
            Some(Follower {
                file: file.index,
                identity: file.identity.clone(),
                next: stream.events.len(),
                executed: Executed::default(),
                skipping: false,
                finite,
                heartbeat: std::time::Duration::from_nanos(heartbeat_ns),
                last_send: std::time::Instant::now(),
            })
        } else {
            packets.push(vec![0xfe, 0, 0, 0, 0]);
            None
        };
        Ok((packets, follower))
    }

    pub fn auto_dump(
        &self,
        mut input: Reader<'_>,
        checksum: bool,
        heartbeat_ns: u64,
        source: (&str, u64),
    ) -> Result<(Packets, Option<Follower>)> {
        let flags = input.number(2)?;
        let id = input.number(4)?;
        let name_len = input.number(4)?;
        let name = input.take(name_len as usize)?;
        let pos = input.number(8)?;
        if flags & !3 != 0 || !name.is_empty() || pos != 4 {
            return Err("1235 42000 Expected GTID auto-position request".into());
        }
        let size = input.number(4)?;
        if size != input.0.len() as u64 {
            return Err("1835 HY000 Incorrect GTID set size".into());
        }
        let executed = Executed::decode(input)?;
        if !executed.covers(&self.seeded) {
            return Err("1236 HY000 Source has purged required binary logs".into());
        }
        if executed.ahead(source.0, source.1) {
            return Err("1236 HY000 Replica has more GTIDs than the source".into());
        }
        let file = self
            .files
            .iter()
            .rev()
            .find(|f| executed.covers(&f.previous))
            .ok_or("1236 HY000 Source has purged required binary logs")?;
        let stream = file
            .stream
            .as_ref()
            .ok_or("1236 HY000 Binary capture disabled or file contains unsupported changes")?;
        let cursor = Follower {
            file: file.index,
            identity: file.identity.clone(),
            next: 0,
            executed,
            skipping: false,
            finite: flags & 1 != 0 || id == 0,
            heartbeat: std::time::Duration::from_nanos(heartbeat_ns),
            last_send: std::time::Instant::now(),
        };
        Ok((
            vec![stream.initial_rotate(&file.name(), 4, checksum)],
            Some(cursor),
        ))
    }

    // The worker pulls one batch at a time. A slow reader never blocks the
    // database thread or pins log contents after a purge.
    pub fn follow(&self, cursor: &mut Follower) -> Result<Packets> {
        let missing = "1236 HY000 Binary log was purged or reset";
        let invalid = "1236 HY000 Binary log contains unsupported changes";
        let idx = cursor
            .file
            .checked_sub(self.files[0].index)
            .ok_or(missing)? as usize;
        let file = self
            .files
            .get(idx)
            .filter(|f| Rc::ptr_eq(&cursor.identity, &f.identity))
            .ok_or(missing)?;
        let stream = file.stream.as_ref().ok_or(invalid)?;
        let mut packets = vec![];
        let mut bytes = 0;
        for event in &stream.events[cursor.next..] {
            cursor.next += 1;
            if event.skip(&cursor.executed, &mut cursor.skipping) {
                continue;
            }
            let mut packet = Vec::with_capacity(event.data.len() + 1);
            packet.push(0);
            packet.extend(&event.data);
            bytes += packet.len();
            packets.push(packet);
            if bytes >= 1024 * 1024 {
                cursor.last_send = std::time::Instant::now();
                return Ok(packets);
            }
        }
        if let Some(next) = self.files.get(idx + 1) {
            next.stream.as_ref().ok_or(invalid)?;
            cursor.file = next.index;
            cursor.identity = next.identity.clone();
            cursor.next = 0;
        } else if cursor.finite {
            packets.push(vec![0xfe, 0, 0, 0, 0]);
        } else if packets.is_empty()
            && !cursor.heartbeat.is_zero()
            && cursor.last_send.elapsed() >= cursor.heartbeat
        {
            packets.push(stream.heartbeat(&file.name(), file.end()));
        }
        if !packets.is_empty() {
            cursor.last_send = std::time::Instant::now();
        }
        Ok(packets)
    }
    fn current(&self) -> &File {
        self.files.back().unwrap()
    }
    pub fn coordinate(&self, position: usize) -> Coordinate {
        let f = self
            .files
            .iter()
            .rev()
            .find(|f| f.first_commit <= position)
            .unwrap_or(&self.files[0]);
        let count = position.saturating_sub(f.first_commit).min(f.commits);
        Coordinate {
            file: f.index,
            offset: f
                .stream
                .as_ref()
                .and_then(|s| count.checked_sub(1).map(|i| s.ends[i]))
                .unwrap_or_else(|| f.header() + count * GTID_SIZE),
        }
    }
    pub fn skip(&mut self, db: &Database) {
        if let Some(c) = &mut self.capture {
            c.previous = db.fork();
        }
    }
    pub fn record(
        &mut self,
        origin: &str,
        seq: u64,
        db: &Database,
        ddl: Option<&mylite::LoggedQuery>,
    ) {
        let file = self.files.back_mut().unwrap();
        if let Some(c) = &mut self.capture {
            let current = db.fork();
            if let Some(stream) = &mut file.stream {
                let captured = match ddl {
                    Some(query) => (!query.account || c.accounts) && stream.ddl(origin, seq, query),
                    None => current
                        .committed_row_changes(&c.previous)
                        .is_some_and(|changes| stream.transaction(origin, seq, changes)),
                };
                if !captured {
                    file.stream = None;
                }
            }
            c.previous = current;
        }
        file.commits += 1;
        match file.runs.last_mut() {
            Some(run) if run.origin == origin && run.last + 1 == seq => run.last = seq,
            _ => file.runs.push(Run {
                origin: origin.into(),
                first: seq,
                last: seq,
            }),
        }
    }
    pub fn rotate(&mut self, executed: String, position: usize) -> Result<()> {
        let index = self
            .current()
            .index
            .checked_add(1)
            .ok_or("1374 HY000 Binary log index exhausted")?;
        let logged = if self.seeded.is_empty() {
            executed
        } else {
            mylite::subtract_gtid_sets(executed, self.seeded.clone())?.replace(",\n", ",")
        };
        let mut next = File::new(index, logged, position);
        if let Some(c) = &self.capture {
            if let Some(stream) = &mut self.files.back_mut().unwrap().stream {
                stream.rotate(&next.name());
            }
            next.stream = Some(Stream::new(
                c.server,
                c.previous.release_name(),
                &next.previous,
            ));
        }
        self.files.push_back(next);
        Ok(())
    }
    pub fn purge(&mut self, target: &str) -> Result<()> {
        let count = self
            .files
            .iter()
            .position(|f| f.name() == target)
            .ok_or("1373 HY000 Target log not found in binlog index")?;
        if count > 0 {
            let previous = &self.files[count].previous;
            self.purged = if self.seeded.is_empty() {
                previous.clone()
            } else {
                cluster::History::parse(previous)?
                    .union(&cluster::History::parse(&self.seeded)?)?
                    .text()
            };
            self.files.drain(..count);
            self.files[0].purged_before = self.files[0].first_commit;
        }
        Ok(())
    }
    pub fn missing_history(&self, received: usize) -> bool {
        received < self.files[0].purged_before
    }
    pub fn purged(&self) -> &str {
        &self.purged
    }
    pub fn set_seeded(&mut self, seeded: String, purged: String) {
        self.seeded = seeded;
        self.purged = purged;
    }
    pub fn status(&self, executed: String) -> Value {
        let file = self.current();
        json!({"columns":["File","Position","Binlog_Do_DB","Binlog_Ignore_DB","Executed_Gtid_Set"],
            "rows":[[file.name(),file.end(),"","",executed]]})
    }
    pub fn list(&self) -> Value {
        let rows: Vec<_> = self
            .files
            .iter()
            .enumerate()
            .map(|(i, f)| json!([f.name(), f.size(self.files.get(i + 1)), "No"]))
            .collect();
        json!({"columns":["Log_name","File_size","Encrypted"],"rows":rows})
    }
    pub fn events(&self, args: &[Token], version: &str, server: usize) -> Result<Value> {
        let mut input = args.iter().peekable();
        let mut keyword = |word: &str| {
            input
                .next_if(|t| t.to_string().eq_ignore_ascii_case(word))
                .is_some()
        };
        let target = if keyword("IN") {
            Some(literal(input.next())?)
        } else {
            None
        };
        let from = if input
            .next_if(|t| t.to_string().eq_ignore_ascii_case("FROM"))
            .is_some()
        {
            number(input.next())?
        } else {
            4
        };
        let mut skip = 0;
        let mut limit = usize::MAX;
        if input
            .next_if(|t| t.to_string().eq_ignore_ascii_case("LIMIT"))
            .is_some()
        {
            limit = number(input.next())?;
            if input.next_if_eq(&&Token::Comma).is_some() {
                skip = limit;
                limit = number(input.next())?;
            }
        }
        if input.next().is_some() {
            return Err(INVALID.into());
        }
        let idx = match target {
            None => 0,
            Some(name) => self.files.iter().position(|f| f.name() == name)
                .ok_or("1220 HY000 Error when executing command SHOW BINLOG EVENTS: Could not find target log")?,
        };
        let file = &self.files[idx];
        let name = file.name();
        let mut rows = Vec::new();
        let mut emit = |pos: usize, end: usize, kind: &str, info: String| {
            if pos >= from {
                if skip != 0 {
                    skip -= 1;
                } else if rows.len() < limit {
                    rows.push(json!([name, pos, kind, server, end, info]));
                }
            }
            rows.len() < limit
        };
        if let Some(stream) = &file.stream {
            for e in &stream.events {
                if !emit(e.pos, e.end(), e.kind, e.info.clone()) {
                    break;
                }
            }
        } else {
            emit(
                4,
                FORMAT_END,
                "Format_desc",
                format!("Server ver: {version}, Binlog ver: 4"),
            );
            emit(
                FORMAT_END,
                file.header(),
                "Previous_gtids",
                file.previous.clone(),
            );
            let mut pos = file.header();
            'runs: for run in &file.runs {
                for seq in run.first..=run.last {
                    let info = format!("SET @@SESSION.GTID_NEXT= '{}:{seq}'", run.origin);
                    if !emit(pos, pos + GTID_SIZE, "Gtid", info) {
                        break 'runs;
                    }
                    pos += GTID_SIZE;
                }
            }
            if let Some(next) = self.files.get(idx + 1) {
                emit(
                    file.end(),
                    file.size(Some(next)),
                    "Rotate",
                    format!("{};pos=4", next.name()),
                );
            }
        }
        Ok(
            json!({"columns":["Log_name","Pos","Event_type","Server_id","End_log_pos","Info"],"rows":rows}),
        )
    }
}

pub fn literal(token: Option<&Token>) -> Result<&str> {
    match token {
        Some(Token::SingleQuotedString(s) | Token::DoubleQuotedString(s)) => Ok(s),
        _ => Err(INVALID.into()),
    }
}

fn number(token: Option<&Token>) -> Result<usize> {
    match token {
        Some(Token::Number(s, _)) => s.parse().map_err(|_| INVALID.into()),
        _ => Err(INVALID.into()),
    }
}

pub fn reset_index(args: &[Token]) -> Result<u32> {
    if args.is_empty() {
        return Ok(1);
    }
    if args.len() != 2 || !args[0].to_string().eq_ignore_ascii_case("TO") {
        return Err(INVALID.into());
    }
    match number(args.get(1))? {
        n @ 1..=2_000_000_000 => Ok(n as u32),
        _ => Err("3567 HY000 Binary log index out of range".into()),
    }
}

// Internal canonical history groups intervals under UUID and optional tag.
struct Previous<'a> {
    sid: &'a str,
    tag: &'a str,
    intervals: Vec<(u64, u64)>,
}

fn previous_groups(text: &str) -> Vec<Previous<'_>> {
    let mut groups = Vec::new();
    for group in text.split(',').filter(|s| !s.is_empty()) {
        let mut parts = group.split(':');
        let sid = parts.next().unwrap();
        let mut tag = "";
        let mut intervals = vec![];
        for part in parts {
            if !part.as_bytes()[0].is_ascii_digit() {
                if !intervals.is_empty() {
                    groups.push(Previous {
                        sid,
                        tag,
                        intervals: std::mem::take(&mut intervals),
                    });
                }
                tag = part;
            } else {
                let (a, b) = part.split_once('-').unwrap_or((part, part));
                intervals.push((a.parse().unwrap(), b.parse::<u64>().unwrap() + 1));
            }
        }
        groups.push(Previous {
            sid,
            tag,
            intervals,
        });
    }
    groups
}

fn previous_data(text: &str) -> Vec<u8> {
    let groups = previous_groups(text);
    let tagged = groups.iter().any(|g| !g.tag.is_empty());
    let count = groups.len() as u64;
    let header = if tagged {
        (1 << 56) | (count << 8) | 1
    } else {
        count
    };
    let mut data = header.to_le_bytes().to_vec();
    for g in groups {
        data.extend(stream::uuid(g.sid));
        if tagged {
            data.push((g.tag.len() * 2) as u8);
            data.extend(g.tag.as_bytes());
        }
        data.extend((g.intervals.len() as u64).to_le_bytes());
        for (a, b) in g.intervals {
            data.extend(a.to_le_bytes());
            data.extend(b.to_le_bytes());
        }
    }
    data
}
