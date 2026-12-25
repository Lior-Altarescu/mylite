use super::*;
use mylite::ClusterStore;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Link {
    pub uuid: String,
    pub source: Option<usize>,
    pub options: SourceOptions,
    pub delay: Duration,
    pub receiver: bool,
    pub running: bool,
    pub read_only: bool,
}
impl Link {
    pub fn follow(&mut self, source: Option<usize>) {
        self.source = source;
        self.options = SourceOptions {
            auto_position: source.is_some(),
            ..Default::default()
        };
        self.receiver = source.is_some();
        self.running = source.is_some();
        self.read_only = source.is_some();
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Topology {
    shape: Value,
    pub primary: usize,
    pub links: Vec<Link>,
}

pub(crate) struct Storage {
    store: ClusterStore,
    topology: Topology,
}
impl Storage {
    pub(crate) fn open(config: &Value) -> io::Result<Option<Self>> {
        let Some(path) = config["clusterDir"].as_str() else {
            return Ok(None);
        };
        let (store, saved) = ClusterStore::open(path)?;
        let shape = json!({"nodes":config["nodes"],"dual":config["coPrimary"]==true,
            "version":config["version"],"database":config["database"],"user":config["user"]});
        let count = config["replicas"].as_u64().unwrap_or(0) as usize + 1;
        if count < 2 || config["nodes"].as_array().map(Vec::len) != Some(count) {
            return Err(io::Error::other("Expected cluster node identities"));
        }
        let topology = if let Some(value) = saved {
            let saved: Topology = serde_json::from_value(value)
                .map_err(|_| io::Error::other("Invalid cluster topology"))?;
            if saved.shape != shape
                || saved.primary >= count
                || saved.links.len() != count
                || saved
                    .links
                    .iter()
                    .enumerate()
                    .any(|(i, l)| l.source.is_some_and(|id| id >= count || id == i))
            {
                return Err(io::Error::other("Incompatible cluster topology"));
            }
            saved
        } else {
            Topology {
                shape,
                primary: 0,
                links: vec![],
            }
        };
        Ok(Some(Self { store, topology }))
    }
    pub(crate) fn restored(&self) -> bool {
        !self.topology.links.is_empty()
    }
    pub(crate) fn load_node(&self, index: usize, db: &mut Database) -> io::Result<()> {
        let path = self.store.node_dir(index)?;
        let exists = db.open_table_store(&path)?;
        if exists != self.restored()
            || exists
                && db.node_identity().map_err(io::Error::other)?.0
                    != self.topology.links[index].uuid
        {
            return Err(io::Error::other(
                "Missing or mismatched cluster node snapshot",
            ));
        }
        if !exists {
            db.save_initial_tables()?;
        }
        Ok(())
    }
    pub(crate) fn install(mut self, cluster: &mut Cluster, dual: bool) -> io::Result<usize> {
        if self.restored() {
            for (node, link) in cluster.0.iter_mut().zip(&self.topology.links) {
                node.source = link.source;
                node.options = link.options.clone();
                node.delay = link.delay;
                node.receiver = link.receiver;
                node.running = link.running;
                node.db.set_replica_role(link.read_only);
            }
        } else {
            self.topology.links = cluster
                .0
                .iter()
                .enumerate()
                .map(|(i, n)| Link {
                    uuid: n.uuid.clone(),
                    source: n.source,
                    options: n.options.clone(),
                    delay: n.delay,
                    receiver: n.receiver,
                    running: n.running && n.until.is_none(),
                    read_only: i != 0 && !(dual && i == 1),
                })
                .collect();
            self.store.save(&json!(self.topology))?;
        }
        let primary = self.topology.primary;
        cluster.1 = Some(self);
        Ok(primary)
    }
}
impl Cluster {
    pub(super) fn persist_links(&mut self, change: impl FnOnce(&mut Topology)) -> Result<()> {
        if let Some(storage) = &mut self.1 {
            let mut next = storage.topology.clone();
            change(&mut next);
            storage
                .store
                .save(&json!(next))
                .map_err(|_| "1105 HY000 Failed to save cluster topology")?;
            storage.topology = next;
        }
        Ok(())
    }
}
