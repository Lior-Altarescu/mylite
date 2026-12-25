// An opt-in private directory for one native server. Keep the lock separate
// from the replaced file so it survives atomic renames.
use super::*;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;

type Records = BTreeMap<String, String>;
const LIMIT: usize = 1024 * 1024;
const FILE: &str = "mylitedb-globals-v1.json";

pub(crate) struct Store {
    dir: PathBuf,
    _lock: File,
}

fn private_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

fn valid(key: &str, value: &str) -> bool {
    match key {
        _ if key.starts_with("group_replication_") => group::stored_value(key, value).is_some(),
        "time_zone" => true, // PERSIST_ONLY permits unknown names
        "event_scheduler" => matches!(value, "ON" | "OFF"),
        _ => match restart::bounds(key, true) {
            Some((_, 1)) => matches!(value, "ON" | "OFF"),
            Some((min, max)) => value.parse::<i64>().is_ok_and(|v| (min..=max).contains(&v)),
            None => false,
        },
    }
}

impl Store {
    pub(crate) fn open(path: &str, name: &str) -> io::Result<Self> {
        let dir = fs::canonicalize(path)?;
        let lock = private_file()
            .create(true)
            .truncate(false)
            .open(dir.join(format!(".mylitedb-{name}.lock")))?;
        lock.try_lock()
            .map_err(|_| io::Error::other(format!("Cannot lock {name} directory")))?;
        Ok(Store { dir, _lock: lock })
    }

    fn load(&self) -> io::Result<Records> {
        let Some(bytes) = self.read(FILE, LIMIT)? else {
            return Ok(Records::new());
        };
        let records: Records = serde_json::from_slice(&bytes)?;
        if !records.iter().all(|(k, v)| valid(k, v)) {
            return Err(io::Error::other("Invalid persisted variable"));
        }
        Ok(records)
    }
    pub(crate) fn read(&self, name: &str, limit: usize) -> io::Result<Option<Vec<u8>>> {
        let path = self.dir.join(name);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Ok(meta) if meta.is_file() && meta.len() <= limit as u64 => (),
            _ => return Err(io::Error::other("Invalid storage file")),
        }
        Ok(Some(fs::read(path)?))
    }

    pub(super) fn save(&self, records: &Records) -> io::Result<()> {
        let data = serde_json::to_vec(records)?;
        if data.len() > LIMIT {
            return Err(io::Error::other("Persisted settings too large"));
        }
        self.replace(FILE, &data)
    }
    pub(crate) fn replace(&self, name: &str, data: &[u8]) -> io::Result<()> {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce)
            .map_err(|_| io::Error::other("Temporary file name unavailable"))?;
        let tmp = self
            .dir
            .join(format!(".{name}-{:032x}.tmp", u128::from_be_bytes(nonce)));
        let mut file = private_file().create_new(true).open(&tmp)?;
        let result = (|| {
            file.write_all(data)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, self.dir.join(name))
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        } else {
            // Rename is the commit point. Directory sync is best effort.
            #[cfg(unix)]
            let _ = File::open(&self.dir).and_then(|dir| dir.sync_all());
        }
        result
    }
}

impl Database {
    pub fn open_persisted_globals(&mut self, path: &str) -> io::Result<()> {
        let store = Store::open(path, "globals")?;
        let records = store
            .load()
            .map_err(|_| io::Error::other("Cannot load persisted globals"))?;
        let mut state = self.server.state.borrow_mut();
        state.persisted = records;
        state.store = Some(store);
        drop(state);
        self.restart_globals();
        Ok(())
    }
}

// Keep one cluster lock while independent node stores replace their snapshots.
pub struct ClusterStore(Store);
const TOPOLOGY: &str = "mylitedb-cluster-v1.json";
impl ClusterStore {
    pub fn open(path: &str) -> io::Result<(Self, Option<Value>)> {
        use sha2::{Digest, Sha256};
        let store = Store::open(path, "cluster")?;
        let saved = store
            .read(TOPOLOGY, LIMIT)?
            .map(|data| -> io::Result<Value> {
                let invalid = || io::Error::other("Invalid cluster topology");
                let (sum, body) = std::str::from_utf8(&data)
                    .map_err(|_| invalid())?
                    .split_once('\n')
                    .ok_or_else(invalid)?;
                if sum != format!("{:x}", Sha256::digest(body.as_bytes())) {
                    return Err(invalid());
                }
                serde_json::from_str(body).map_err(|_| invalid())
            })
            .transpose()?;
        Ok((Self(store), saved))
    }
    pub fn node_dir(&self, index: usize) -> io::Result<String> {
        let dir = self.0.dir.join(format!("node-{index}"));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&dir) {
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    && fs::symlink_metadata(&dir)?.is_dir() => {}
            other => other?,
        }
        dir.into_os_string()
            .into_string()
            .map_err(|_| io::Error::other("Invalid cluster path"))
    }
    pub fn save(&self, topology: &Value) -> io::Result<()> {
        use sha2::{Digest, Sha256};
        let body = topology.to_string();
        let bytes = format!("{:x}\n{body}", Sha256::digest(body.as_bytes()));
        if bytes.len() > LIMIT {
            return Err(io::Error::other("Cluster topology too large"));
        }
        self.0.replace(TOPOLOGY, bytes.as_bytes())
    }
}
