use super::*;
use mylite::ClusterStore;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Link {
    pub uuid: String,
    #[serde(default)]
    pub alternate: bool,
    pub read_only: bool,
    // Keep the original channel fields at the top level for older snapshots.
    #[serde(flatten)]
    pub first: SavedChannel,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra: Vec<SavedChannel>,
}

#[derive(Clone, Serialize, Deserialize, Default)]
pub(super) struct SavedChannel {
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    pub relay: VecDeque<relay::Pending>,
    pub source: Option<usize>,
    pub options: SourceOptions,
    pub delay: Duration,
    pub receiver: bool,
    pub running: bool,
    // Filter rules are runtime-only. A filtered replica must continue to
    // apply deltas after restart, even when its GTIDs equal the source's.
    #[serde(default)]
    pub projected: bool,
}
impl SavedChannel {
    pub fn capture(c: &Channel) -> Self {
        Self {
            source: c.source,
            options: c.options.clone(),
            delay: c.delay,
            receiver: c.receiver,
            running: c.running && c.until.is_none(),
            projected: c.cursor.is_some(),
            relay: c.relay.clone(),
        }
    }

    fn restore(&self, cluster: &Cluster) -> io::Result<Channel> {
        let mut c = Channel {
            source: self.source,
            options: self.options.clone(),
            delay: self.delay,
            receiver: self.receiver,
            running: self.running,
            received: 4,
            ..Default::default()
        };
        if self.projected || !self.relay.is_empty() {
            let src = &cluster.0[self
                .source
                .ok_or_else(|| io::Error::other("Missing source"))?];
            c.relay = self.relay.clone();
            c.exec_coord = c
                .relay
                .front()
                .and_then(|e| e.prior.or_else(|| e.span.map(|(start, _)| start)));
            c.read_coord = c.relay.back().and_then(|e| e.span).map(|(_, end)| end);
            let mut received = History::default();
            for event in &c.relay {
                if !src.ids.covers(&event.origin, event.seq, event.seq) {
                    return Err(io::Error::other(
                        "Relay transaction absent from source history",
                    ));
                }
                received.insert(event.origin.clone(), event.seq);
            }
            c.received_set = received.text();
            c.received = src.position();
            c.cursor = Some((c.received, src.published().map_err(io::Error::other)?));
        }
        Ok(c)
    }
}

impl Link {
    pub fn follow(&mut self, source: Option<usize>) {
        self.extra.clear();
        self.first = SavedChannel {
            source,
            options: SourceOptions {
                auto_position: source.is_some(),
                ..Default::default()
            },
            receiver: source.is_some(),
            running: source.is_some(),
            delay: self.first.delay,
            ..Default::default()
        };
        self.read_only = source.is_some();
    }

    fn valid(&self, i: usize, count: usize) -> bool {
        let mut names = std::collections::HashSet::new();
        std::iter::once(&self.first).chain(&self.extra).all(|c| {
            (self.extra.is_empty() || c.projected)
                && (!c.projected || c.source.is_some())
                && c.source.is_none_or(|id| id < count && id != i)
                && names.insert(&c.options.channel)
        })
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Initialization {
    uuids: Vec<String>,
    image: Value,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Topology {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    initializing: Option<Initialization>,
    shape: Value,
    pub primary: usize,
    pub links: Vec<Link>,
}

pub(crate) struct Storage {
    store: ClusterStore,
    pub(super) topology: Topology,
}
impl Storage {
    pub(crate) fn open(config: &Value) -> io::Result<Option<Self>> {
        let Some(path) = config["clusterDir"].as_str() else {
            return Ok(None);
        };
        let (store, saved) = ClusterStore::open(path)?;
        // Keep the boolean shape of existing snapshots and distinguish read-only pairs.
        let mode = config.get("coPrimary").cloned().unwrap_or(Value::Bool(false));
        let shape = json!({"nodes":config["nodes"],"dual":mode,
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
                || match &saved.initializing {
                    Some(init) => {
                        !saved.links.is_empty()
                            || saved.primary != 0
                            || init.uuids.len() != count
                            || !init.image.is_object()
                            || init
                                .uuids
                                .iter()
                                .collect::<std::collections::HashSet<_>>()
                                .len()
                                != count
                    }
                    None => saved.links.len() != count,
                }
                || saved
                    .links
                    .iter()
                    .enumerate()
                    .any(|(i, l)| !l.valid(i, count))
            {
                return Err(io::Error::other("Incompatible cluster topology"));
            }
            saved
        } else {
            Topology {
                shape,
                primary: 0,
                links: vec![],
                initializing: None,
            }
        };
        Ok(Some(Self { store, topology }))
    }
    pub(crate) fn reopening(&self) -> bool {
        !self.topology.links.is_empty() || self.topology.initializing.is_some()
    }

    pub(crate) fn prepare(&mut self, seed: &Database) -> io::Result<Vec<Database>> {
        let mut nodes = vec![];
        let mut missing = vec![];
        let count = self.topology.shape["nodes"]
            .as_array()
            .ok_or_else(|| io::Error::other("Expected cluster node identities"))?
            .len();
        for index in 0..count {
            let mut db = seed.fork();
            let path = self.store.node_dir(index)?;
            if let Some(link) = self.topology.links.get(index) {
                if !db.open_table_slot(&path, link.alternate)?
                    || db.node_identity().map_err(io::Error::other)?.0 != link.uuid
                {
                    return Err(io::Error::other(
                        "Missing or mismatched cluster node snapshot",
                    ));
                }
            } else {
                let resume = self
                    .topology
                    .initializing
                    .as_ref()
                    .map(|init| (init.uuids[index].as_str(), &init.image));
                if !db.prepare_cluster_node(&path, resume)? {
                    missing.push(index);
                }
            }
            nodes.push(db);
        }
        if !self.reopening() {
            // Publish the evaluated seed, never initSql or the launcher password.
            // All destinations have been locked and checked before this write.
            let uuids = nodes
                .iter()
                .map(|db| db.node_identity().map(|(id, _)| id))
                .collect::<Result<_>>()
                .map_err(io::Error::other)?;
            self.topology.initializing = Some(Initialization {
                uuids,
                image: seed.cluster_seed_image().map_err(io::Error::other)?,
            });
            self.store.save(&json!(self.topology))?;
        }
        for i in missing {
            nodes[i].save_initial_tables()?;
        }
        Ok(nodes)
    }
    pub(crate) fn install(mut self, cluster: &mut Cluster, mode: CoPrimary) -> io::Result<usize> {
        if self.topology.initializing.take().is_none() {
            for (i, link) in self.topology.links.iter_mut().enumerate() {
                // Recovered queues use source cursors even after replay. The
                // local log positions restart independently on each node.
                link.first.projected |= !link.first.relay.is_empty();
                let first = link.first.restore(cluster)?;
                let extra = link
                    .extra
                    .iter()
                    .map(|c| c.restore(cluster))
                    .collect::<io::Result<_>>()?;
                let node = &mut cluster.0[i];
                node.link = first;
                node.extra = extra;
                node.db.set_replica_role(link.read_only);
            }
        } else {
            self.topology.links = cluster
                .0
                .iter()
                .enumerate()
                .map(|(i, n)| Link {
                    uuid: n.uuid.clone(),
                    alternate: false,
                    first: SavedChannel::capture(&n.link),
                    extra: vec![],
                    read_only: mode.read_only(i),
                })
                .collect();
            self.store.save(&json!(self.topology))?;
        }
        let primary = self.topology.primary;
        cluster.1 = Some(self);
        Ok(primary)
    }
}
impl Storage {
    pub(super) fn update(&mut self, change: impl FnOnce(&mut Topology)) -> Result<()> {
        let mut next = self.topology.clone();
        change(&mut next);
        self.store
            .save(&json!(next))
            .map_err(|_| "1105 HY000 Failed to save cluster topology")?;
        self.topology = next;
        Ok(())
    }
}

impl Cluster {
    pub(super) fn persist_links(&mut self, change: impl FnOnce(&mut Topology)) -> Result<()> {
        if let Some(storage) = &mut self.1 {
            storage.update(change)?;
        }
        Ok(())
    }
}
