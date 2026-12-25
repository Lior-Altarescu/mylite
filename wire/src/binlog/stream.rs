// Binlog v4 common event header and CRC32 trailer. The file magic is
// prepended by mysqlbinlog --raw, never sent in COM_BINLOG_DUMP packets.
use super::*;
use mylite::RowChanges;
use std::time::{SystemTime, UNIX_EPOCH};

type Record = (u8, u16, &'static str, String, Vec<u8>);
const MAX_CAPTURE: usize = 64 * 1024 * 1024;
const HEADER: usize = 19;
const TRAILER: usize = 4;
const SIZE: usize = HEADER + TRAILER;
const POST_HEADERS: [u8; 42] = [
    0, 13, 0, 8, 0, 0, 0, 0, 4, 0, 4, 0, 0, 0, 99, 0, 4, 26, 8, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 10,
    10, 10, 42, 42, 0, 18, 52, 0, 10, 40, 0, 0,
];

// Rows events use bits 1 and 2. Query events carry the same options in
// Q_FLAGS2_CODE at bits 26 and 27, before any other status variables.
fn query_header(schema_len: u8, flags: u16, extra: u8) -> Vec<u8> {
    let mut body = vec![0; 13];
    body[8] = schema_len;
    body[11] = extra + 5;
    body.push(0);
    body.extend((u32::from(flags) << 25).to_le_bytes());
    body
}

#[derive(Clone)]
pub(super) struct Event {
    pub(super) tagged: Option<Box<(Vec<u8>, u64)>>,
    pub pos: usize,
    pub kind: &'static str,
    pub info: String,
    pub data: Vec<u8>,
}
impl Event {
    // Only called on locally generated events. The GTID body starts with
    // flags, the 16-byte source UUID and an 8-byte sequence number.
    pub fn skip(&self, executed: &Executed, skipping: &mut bool) -> bool {
        match self.data[4] {
            42 => {
                let (key, seq) = self.tagged.as_deref().unwrap();
                *skipping = executed.contains(key, *seq);
            }
            33 => {
                let body = &self.data[HEADER + 1..];
                *skipping = executed.contains(
                    &body[..16],
                    u64::from_le_bytes(body[16..24].try_into().unwrap()),
                );
            }
            16 => return std::mem::take(skipping),
            // A standalone DDL Query ends its GTID group without an Xid.
            2 if self.info != "BEGIN" => return std::mem::take(skipping),
            _ => {}
        }
        *skipping
    }
    pub fn end(&self) -> usize {
        self.pos + self.data.len()
    }
}

#[derive(Clone)]
pub(super) struct Stream {
    pub events: Vec<Event>,
    pub ends: Vec<usize>,
    server: u32,
    version: u32,
}

pub(super) fn uuid(id: &str) -> Vec<u8> {
    let hex = id.replace('-', "");
    (0..32)
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn rotate_body(name: &str, pos: u64) -> Vec<u8> {
    let mut body = pos.to_le_bytes().to_vec();
    body.extend(name.as_bytes());
    body
}

impl Stream {
    pub fn new(server: u32, version: &str, previous: &str) -> Self {
        let mut stream = Self {
            server,
            version: version
                .split('.')
                .fold(0, |v, n| v * 100 + n.parse::<u32>().unwrap()),
            events: Vec::new(),
            ends: Vec::new(),
        };
        let mut desc = 4u16.to_le_bytes().to_vec();
        desc.extend(version.as_bytes());
        desc.resize(52, 0);
        desc.extend(0u32.to_le_bytes());
        desc.push(HEADER as u8);
        desc.extend(POST_HEADERS);
        desc.push(1); // BINLOG_CHECKSUM_ALG_CRC32
        stream.push(
            15,
            0,
            "Format_desc",
            format!("Server ver: {version}, Binlog ver: 4"),
            desc,
        );
        let prev = super::previous_data(previous);
        stream.push(35, 128, "Previous_gtids", previous.into(), prev);
        stream
    }

    fn push(&mut self, code: u8, flags: u16, kind: &'static str, info: String, body: Vec<u8>) {
        let pos = self.events.last().map_or(4, Event::end);
        let size = SIZE + body.len();
        let mut data = Vec::with_capacity(size);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        data.extend((now.as_secs() as u32).to_le_bytes());
        data.push(code);
        data.extend(self.server.to_le_bytes());
        data.extend((size as u32).to_le_bytes());
        data.extend(((pos + size) as u32).to_le_bytes());
        data.extend(flags.to_le_bytes());
        data.extend(body);
        data.extend(crc32fast::hash(&data).to_le_bytes());
        self.events.push(Event {
            tagged: None,
            pos,
            kind,
            info,
            data,
        });
    }

    pub fn rotate(&mut self, next: &str) {
        self.push(
            4,
            0,
            "Rotate",
            format!("{next};pos=4"),
            rotate_body(next, 4),
        );
    }

    pub fn transaction(
        &mut self,
        sid: &str,
        seq: u64,
        changes: Vec<std::rc::Rc<RowChanges>>,
    ) -> bool {
        let mut records = vec![];
        let initial = changes
            .iter()
            .find(|s| s.flags & 1 != 0)
            .map_or(0, |s| s.flags & 6);
        let mut begin = query_header(0, initial, 0);
        begin.push(0);
        begin.extend(b"BEGIN");
        records.push((2, 8, "Query", "BEGIN".into(), begin));
        let mut pending = vec![];
        for (i, t) in changes.into_iter().enumerate() {
            let table_id = (i + 1) as u64;
            let width = t.types.len();
            let mut map = table_id.to_le_bytes()[..6].to_vec();
            map.extend(1u16.to_le_bytes());
            for name in [&t.schema, &t.name] {
                map.push(name.len() as u8);
                map.extend(name.as_bytes());
                map.push(0);
            }
            codec::len(&mut map, width as u64);
            map.extend_from_slice(&t.types);
            codec::len(&mut map, t.metadata.len() as u64);
            map.extend_from_slice(&t.metadata);
            map.extend_from_slice(&t.nullable);
            if !t.signedness.is_empty() {
                map.push(1);
                codec::len(&mut map, t.signedness.len() as u64);
                map.extend_from_slice(&t.signedness);
            }
            records.push((
                19,
                0,
                "Table_map",
                format!("table_id: {table_id} ({}.{})", t.schema, t.name),
                map,
            ));
            let mut batches = t.rows.chunk_by(|a, b| a.0 == b.0).peekable();
            while let Some(batch) = batches.next() {
                let ty = batch[0].0;
                let kind = match ty {
                    30 => "Write_rows",
                    31 => "Update_rows",
                    32 => "Delete_rows",
                    _ => return false,
                };
                let mut flags = t.flags;
                if batches.peek().is_some() {
                    flags &= !1;
                }
                if self.version >= 90700 {
                    flags |= 16;
                }
                let labels = [
                    (1, "STMT_END_F"),
                    (2, "NO_FOREIGN_KEY_CHECKS_F"),
                    (4, "RELAXED_UNIQUE_CHECKS_F"),
                    (16, "USE_SQL_FOREIGN_KEY_F"),
                ]
                .into_iter()
                .filter_map(|(bit, label)| (flags & bit != 0).then_some(label))
                .collect::<Vec<_>>()
                .join(" ");
                let mut body = table_id.to_le_bytes()[..6].to_vec();
                body.extend(flags.to_le_bytes());
                body.extend(2u16.to_le_bytes()); // no extra row data
                codec::len(&mut body, width as u64);
                body.resize(
                    body.len() + width.div_ceil(8) * if ty == 31 { 2 } else { 1 },
                    255,
                );
                for (_, row) in batch {
                    if body.len() + row.len() > MAX_CAPTURE {
                        return false;
                    }
                    body.extend_from_slice(row);
                }
                pending.push((
                    ty,
                    0,
                    kind,
                    format!("table_id: {table_id} flags: {labels}"),
                    body,
                ));
            }
            if t.flags & 1 != 0 {
                records.append(&mut pending);
            }
        }
        if !pending.is_empty() {
            return false;
        }
        let xid = self.ends.len() as u64 + 1;
        records.push((
            16,
            0,
            "Xid",
            format!("COMMIT /* xid={xid} */"),
            xid.to_le_bytes().to_vec(),
        ));
        self.group(sid, seq, records, false)
    }

    pub fn ddl(&mut self, sid: &str, seq: u64, query: &mylite::LoggedQuery) -> bool {
        let schema = &query.schema;
        let sql = &query.sql;
        if schema.len() > 255 || sql.is_empty() || sql.len() > MAX_CAPTURE {
            return false;
        }
        // Always emit Q_SQL_MODE_CODE, even for an empty or default mode.
        // Otherwise a replica may reuse the previous DDL’s creation mode.
        let mut body = query_header(schema.len() as u8, query.check_flags, 9 + 7);
        body.push(1);
        body.extend(query.sql_mode.to_le_bytes());
        body.push(4); // Q_CHARSET_CODE
        for charset in [255u16, 255, 255] {
            body.extend(charset.to_le_bytes());
        }
        body.extend(schema.as_bytes());
        body.push(0);
        body.extend(sql.as_bytes());
        self.group(
            sid,
            seq,
            vec![(
                2,
                0,
                "Query",
                if query.account && sql.contains(" IDENTIFIED WITH caching_sha2_password AS ") {
                    "Account authentication change (redacted)".to_owned()
                } else {
                    format!("use `{}`; {sql}", schema.replace('`', "``"))
                },
                body,
            )],
            true,
        )
    }

    fn group(&mut self, sid: &str, seq: u64, records: Vec<Record>, statement: bool) -> bool {
        let xid = self.ends.len() as u64 + 1;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros() as u64;
        let other_bytes = SIZE + records.iter().map(|r| SIZE + r.4.len()).sum::<usize>();
        let (id, tag) = sid.split_once(':').unwrap_or((sid, ""));
        let mut key = uuid(id);
        let gtid = if !tag.is_empty() {
            tagged::encode(
                &key,
                tag,
                seq,
                statement,
                xid,
                now,
                self.version,
                other_bytes,
            )
        } else {
            let mut gtid = vec![u8::from(statement)];
            gtid.extend(&key);
            gtid.extend(seq.to_le_bytes());
            gtid.push(2);
            gtid.extend((xid - 1).to_le_bytes());
            gtid.extend(xid.to_le_bytes());
            gtid.extend(&now.to_le_bytes()[..7]);
            let base = other_bytes + gtid.len() + 4;
            let total = base
                + if base < 250 {
                    1
                } else if base <= 65532 {
                    3
                } else if base <= 0xff_ffff - 4 {
                    4
                } else {
                    9
                };
            codec::len(&mut gtid, total as u64);
            gtid.extend(self.version.to_le_bytes());
            gtid
        };
        if self.events.last().unwrap().end() + other_bytes + gtid.len() > MAX_CAPTURE {
            return false;
        }
        self.push(
            if tag.is_empty() { 33 } else { 42 },
            0,
            "Gtid",
            format!("SET @@SESSION.GTID_NEXT= '{sid}:{seq}'"),
            gtid,
        );
        if !tag.is_empty() {
            key.extend(tag.as_bytes());
            self.events.last_mut().unwrap().tagged = Some(Box::new((key, seq)));
        }
        for (code, flags, kind, info, body) in records {
            self.push(code, flags, kind, info, body);
        }
        self.ends.push(self.events.last().unwrap().end());
        true
    }

    pub fn heartbeat(&self, name: &str, pos: usize) -> Vec<u8> {
        let mut p = vec![0; 1 + HEADER];
        p[5] = 27;
        p[6..10].copy_from_slice(&self.server.to_le_bytes());
        p[10..14].copy_from_slice(&((SIZE + name.len()) as u32).to_le_bytes());
        p[14..18].copy_from_slice(&(pos as u32).to_le_bytes());
        p.extend(name.as_bytes());
        p.extend(crc32fast::hash(&p[1..]).to_le_bytes());
        p
    }

    pub fn packets(&self, name: &str, from: usize, checksum: bool) -> Result<Packets> {
        if from != 4 && !self.events.iter().any(|e| e.end() == from) {
            return Err("1236 HY000 Invalid binlog position".into());
        }
        let rotate = self.initial_rotate(name, from, checksum);
        let mut packets = vec![rotate];
        for e in &self.events {
            if e.pos < from && e.pos != 4 {
                continue;
            }
            let mut packet = vec![0];
            packet.extend(&e.data);
            if e.pos == 4 && from > 4 {
                packet[1..5].fill(0);
                packet[14..18].fill(0);
                let n = packet.len() - 4;
                let crc = crc32fast::hash(&packet[1..n]);
                packet[n..].copy_from_slice(&crc.to_le_bytes());
            }
            packets.push(packet);
        }
        Ok(packets)
    }
}

impl Stream {
    pub fn initial_rotate(&self, name: &str, from: usize, checksum: bool) -> Vec<u8> {
        // Artificial Rotate precedes the description event on a dump connection.
        let body = rotate_body(name, from as u64);
        let mut rotate = vec![0; 1 + HEADER];
        rotate[5] = 4;
        rotate[6..10].copy_from_slice(&self.server.to_le_bytes());
        rotate[10..14].copy_from_slice(
            &((body.len() + if checksum { SIZE } else { HEADER }) as u32).to_le_bytes(),
        );
        rotate[18] = 0x20;
        rotate.extend(body);
        if checksum {
            rotate.extend(crc32fast::hash(&rotate[1..]).to_le_bytes());
        }
        rotate
    }
}
