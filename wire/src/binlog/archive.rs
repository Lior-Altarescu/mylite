// The table snapshot checksums the archive and its GTID set together.
// Keep original event bytes, including timestamps, positions and CRC trailers.
use super::*;
use mylite::History;
use stream::Event;

const BAD: &str = "Invalid binary log snapshot";
fn hex(data: &[u8]) -> String {
    const DIGITS: &[u8] = b"0123456789abcdef";
    let mut out = String::with_capacity(data.len() * 2);
    for &v in data {
        out.push(DIGITS[(v >> 4) as usize] as char);
        out.push(DIGITS[(v & 15) as usize] as char);
    }
    out
}

fn event(value: &Value, pos: usize) -> Result<Event> {
    let encoded = value[0].as_str().ok_or(BAD)?;
    if !encoded.is_ascii() || encoded.len() % 2 != 0 || encoded.len() < 46 {
        return Err(BAD.into());
    }
    let data = (0..encoded.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&encoded[i..i + 2], 16).map_err(|_| BAD))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let u32_at = |i| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
    if u32_at(9) as usize != data.len()
        || u32_at(13) as usize != pos + data.len()
        || u32_at(data.len() - 4) != crc32fast::hash(&data[..data.len() - 4])
    {
        return Err(BAD.into());
    }
    let kind = match data[4] {
        15 => "Format_desc",
        35 => "Previous_gtids",
        4 => "Rotate",
        33 if data.len() >= 48 => "Gtid",
        42 => "Gtid",
        2 => "Query",
        19 => "Table_map",
        30 => "Write_rows",
        31 => "Update_rows",
        32 => "Delete_rows",
        16 => "Xid",
        _ => return Err(BAD.into()),
    };
    let tagged = if data[4] == 42 {
        let (key, seq): (Vec<u8>, u64) =
            serde_json::from_value(value[2].clone()).map_err(|_| BAD)?;
        if !(17..=48).contains(&key.len()) || seq == 0 {
            return Err(BAD.into());
        }
        Some(Box::new((key, seq)))
    } else {
        None
    };
    Ok(Event {
        pos,
        data,
        kind,
        info: value[1].as_str().ok_or(BAD)?.to_owned(),
        tagged,
    })
}

impl File {
    fn archive(&self) -> Value {
        let runs = self
            .runs
            .iter()
            .map(|r| (&r.origin, r.first, r.last))
            .collect::<Vec<_>>();
        let events = self.stream.as_ref().map(|s| {
            s.events
                .iter()
                .map(|e| json!([hex(&e.data), e.info, e.tagged]))
                .collect::<Vec<_>>()
        });
        json!({"index":self.index,"previous":self.previous,"runs":runs,"events":events})
    }
    fn reopen(value: &Value, server: u32, release: &str) -> Result<Self> {
        let index = serde_json::from_value::<u32>(value["index"].clone()).map_err(|_| BAD)?;
        let previous = value["previous"].as_str().ok_or(BAD)?;
        if index == 0 || History::parse(previous)?.text() != previous {
            return Err(BAD.into());
        }
        // All recovered files precede the current simulator's in-memory queue.
        let mut file = Self::new(index, previous.into(), 0);
        for r in value["runs"].as_array().ok_or(BAD)? {
            let (origin, first, last): (String, u64, u64) =
                serde_json::from_value(r.clone()).map_err(|_| BAD)?;
            if first == 0 || first > last || last >= i64::MAX as u64 {
                return Err(BAD.into());
            }
            file.commits = file
                .commits
                .checked_add((last - first + 1) as usize)
                .filter(|v| *v <= u32::MAX as usize)
                .ok_or(BAD)?;
            file.runs.push(Run {
                origin,
                first,
                last,
            });
        }
        if !value["events"].is_null() {
            let mut stream = Stream::new(server, release, previous);
            stream.events.clear();
            let mut pos = 4;
            for entry in value["events"].as_array().ok_or(BAD)? {
                let e = event(entry, pos)?;
                pos = e.end();
                if e.kind == "Xid" || e.kind == "Query" && e.info != "BEGIN" {
                    stream.ends.push(pos);
                }
                stream.events.push(e);
            }
            if stream.ends.len() != file.commits
                || stream.events.first().map(|e| e.kind) != Some("Format_desc")
                || stream.events.get(1).map(|e| e.kind) != Some("Previous_gtids")
            {
                return Err(BAD.into());
            }
            file.stream = Some(stream);
        }
        Ok(file)
    }
}

impl Binlog {
    pub(crate) fn archive(&self, ids: &History) -> Option<Value> {
        let c = self.capture.as_ref()?;
        let files = self.files.iter().map(File::archive).collect::<Vec<_>>();
        Some(json!({"executed":ids.text(),"accounts":c.accounts,
            "next":u64::from(self.current().index)+1,"files":files,"seeded":self.seeded,"purged":self.purged}))
    }
    pub fn save(&self, db: &Database, ids: &History) -> Result<()> {
        if !db.has_table_store() {
            return Ok(());
        }
        match self.archive(ids) {
            Some(archive) => db.persist_binlog(ids, archive),
            None => db.persist_history(ids),
        }
    }

    pub fn encoder(log: &Rc<std::cell::RefCell<Self>>) -> Box<mylite::LogEncoder> {
        let weak = Rc::downgrade(log);
        Box::new(move |image, ids, sid, seq, ddl| {
            let live = weak.upgrade().ok_or("Binary log closed")?;
            let mut draft = live.borrow().clone();
            draft.record(sid, seq, image, ddl);
            draft.published.push_back((sid.to_owned(), seq));
            let archive = draft.archive(ids).unwrap_or(Value::Null);
            Ok(mylite::PreparedLog {
                archive,
                publish: Box::new(move || *live.borrow_mut() = draft),
            })
        })
    }

    pub fn reopen(
        &mut self,
        db: &Database,
        server: u32,
        accounts: bool,
        ids: &History,
    ) -> Result<()> {
        let saved = db.saved_binlog();
        if saved.is_null() {
            self.enable(db, server, accounts);
        } else if saved.get("files").is_none() {
            // Interrupted capture. Never reuse an old cursor for a new file.
            let index = serde_json::from_value::<u32>(saved["next"].clone()).map_err(|_| BAD)?;
            *self = Self::new(index, ids.text(), 4);
            self.enable(db, server, accounts);
        } else {
            if saved["accounts"] != accounts {
                return Err("Reopen dataDir with the same binlogAccounts setting".into());
            }
            if saved["executed"] != ids.text() {
                return Err(BAD.into());
            }
            self.seeded = saved["seeded"].as_str().ok_or(BAD)?.into();
            self.purged = saved["purged"].as_str().ok_or(BAD)?.into();
            if !History::parse(&self.seeded)?.subset(ids)
                || !History::parse(&self.purged)?.subset(ids)
            {
                return Err(BAD.into());
            }
            self.files.clear();
            for entry in saved["files"].as_array().ok_or(BAD)? {
                let file = File::reopen(entry, server, db.release_name())?;
                if self
                    .files
                    .back()
                    .is_some_and(|prior| prior.index.checked_add(1) != Some(file.index))
                {
                    return Err(BAD.into());
                }
                self.files.push_back(file);
            }
            if self.files.is_empty() {
                return Err(BAD.into());
            }
            db.enable_ddl_capture(accounts);
            self.capture = Some(Capture {
                accounts,
                server,
                previous: db.fork(),
            });
            self.rotate(ids.text(), 4)?;
        }
        self.save(db, ids)?;
        db.replication_status(None, ids.text(), self.purged());
        Ok(())
    }

    pub fn change(
        &mut self,
        db: &Database,
        ids: &History,
        change: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        if !db.has_table_store() {
            return change(self);
        }
        let mut draft = self.clone();
        change(&mut draft)?;
        draft.save(db, ids)?;
        *self = draft;
        Ok(())
    }
}
