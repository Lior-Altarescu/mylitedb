mod channels;
mod filters;
mod group;
mod purged;
mod relay;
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
#[derive(Clone)]
enum Until {
    Before(History),
    After(History),
    Position(binlog::Coordinate),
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
#[derive(Default)]
struct Channel {
    relay: VecDeque<relay::Pending>,
    filters: filters::Filters,
    cursor: Option<(usize, Database)>,
    read_coord: Option<binlog::Coordinate>,
    exec_coord: Option<binlog::Coordinate>,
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
}
pub struct Node {
    global_filters: filters::Filters,
    link: Channel,
    extra: Vec<Channel>,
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
    base: usize,
    ids: History,
    restored: History,
    // GTID equality alone cannot detect unlogged local writes after restart.
    pub recovery_group: usize,
    group_primary: Option<usize>,
    group_resume: Option<usize>,
    group_boot: Option<(usize, Box<Database>)>,
    group_retry: Option<group::Rejoin>,
    next_event_check: Instant,
    pub online: bool,
    isolated: bool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CoPrimary {
    Off,
    Writable,
    ReadOnly,
}

impl CoPrimary {
    fn read_only(self, index: usize) -> bool {
        index > 0 && !(self == Self::Writable && index == 1)
    }
}

impl Node {
    pub fn new(mut db: Database, port: u16, id: usize, mode: CoPrimary) -> Result<Self> {
        let source = if id > 0 {
            Some(0)
        } else if mode != CoPrimary::Off {
            Some(1)
        } else {
            None
        };
        if mode.read_only(id) {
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
        } else {
            // Retain DDL context for replicas even without stream export.
            db.enable_ddl_capture(false);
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
            group_boot: None,
            group_retry: None,
            standalone: false,
            removed: false,
            listener: None,
            uuid,
            global_filters: Default::default(),
            extra: vec![],
            link: Channel {
                relay: Default::default(),
                filters: Default::default(),
                cursor: None,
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
                read_coord: None,
                exec_coord: None,
                error: None,
                io_error: None,
                delay: Duration::ZERO,
            },
            base: 4,
            log: VecDeque::new(),
            registered: BTreeMap::new(),
            checkpoints,
            binlog,
            restored: ids.clone(),
            recovery_group: 0,
            ids,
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
            let base = p.published.as_ref().map_err(Clone::clone)?;
            let next = if (self.group_primary.is_some() || self.group_resume.is_some())
                && image.account_revision() != base.account_revision()
            {
                // Group members have independent local accounts and revision
                // counters. Merge only changes to the affected principals.
                p.physical
                    .replay_channel_metadata(&image.relay_metadata(base)?, |_, _| true, &[])?
                    .0
            } else {
                image.project_commit(base, &p.physical)?
            };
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
        self.link.connected(self, source)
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
        let single = single && n.group_boot.is_none();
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
        n.db.group_committed(&sid, seq, false, image.as_ref());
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
                if self.0[i].link.cursor.is_some() {
                    progress |= self.drain_channels(i);
                    continue;
                }
                let Some(src) = self.0[i].link.source else {
                    continue;
                };
                if !self.0[i].online {
                    continue;
                }
                if self.0[i].connected(&self.0[src])
                    && (self.0[src]
                        .binlog
                        .borrow()
                        .missing_history(self.0[i].link.received)
                        || !self.0[src].restored.subset(&self.0[i].ids))
                {
                    // Do not recover purged events from the simulator's snapshots.
                    // Previously received events may still be applied locally.
                    self.0[i].link.receiver = false;
                    self.0[i].link.io_error = Some("The source has purged binary logs containing GTIDs that the replica requires.");
                }
                if self.0[i].connected(&self.0[src]) {
                    let coord = self.0[src]
                        .binlog
                        .borrow()
                        .coordinate(self.0[src].position());
                    self.0[i].link.read_coord = Some(coord);
                    self.0[i].link.received = self.0[src].position();
                    self.0[i].link.received_set = self.0[src].executed();
                }
                let n = &self.0[i];
                if !n.link.running {
                    continue;
                }
                if self.stop_at_boundary(i, src) {
                    continue;
                }
                let n = &self.0[i];
                let source = &self.0[src];
                if !n.prefix(source) {
                    if source.link.source == Some(i) && source.prefix(n) {
                        continue;
                    }
                    let n = &mut self.0[i];
                    n.link.running = false;
                    n.link.receiver = false;
                    n.link.error = Some("Replica history diverged".into());
                    continue;
                }
                // A standalone source may have compacted its history before
                // this replica existed. Bootstrap it from the committed image.
                if n.standalone && n.position() < source.base && n.connected(source) {
                    if n.link.until.is_some() {
                        // An image cannot be applied partway through its history.
                        self.0[i].link.running = false;
                        self.0[i].link.error =
                            Some("UNTIL requires retained transaction history".into());
                        continue;
                    }
                    let image = source.published();
                    let ids = source.ids.clone();
                    let position = source.position();
                    let n = &mut self.0[i];
                    if let Err(e) = image.and_then(|img| n.apply_image(&img, &ids, None)) {
                        n.link.running = false;
                        n.link.error = Some(e);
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
                while self.0[i].position() < self.0[i].link.received {
                    let Some(event) = self.0[src]
                        .log
                        .get(self.0[i].position().saturating_sub(self.0[src].base))
                        .cloned()
                    else {
                        break;
                    };
                    let n = &mut self.0[i];
                    if matches!(&n.link.until, Some(Until::Before(set)) if set.covers(&event.origin, event.seq, event.seq))
                    {
                        n.link.running = false;
                        break;
                    }
                    if event.time.elapsed() < n.link.delay {
                        break;
                    }
                    if let Err(e) = n.apply_event(event) {
                        n.link.running = false;
                        n.link.error = Some(e);
                        break;
                    }
                    progress = true;
                    if self.stop_at_boundary(i, src) {
                        break;
                    }
                }
            }
            if !progress {
                break;
            }
        }
        self.save_relays();
        // Receiver and applier can pause independently across file boundaries.
        for i in 0..self.0.len() {
            let n = &self.0[i];
            if let Some(src) = n
                .link
                .source
                .filter(|_| n.link.cursor.is_none() && n.link.running && n.online)
            {
                self.0[i].link.exec_coord = if n.position() == n.link.received {
                    n.link.read_coord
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
                for c in n.channels() {
                    let src = c.source.unwrap();
                    applied[src] = applied[src].min(c.applied(n));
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
            for (n, mut through) in self.0.iter_mut().zip(applied) {
                if let Some((start, _)) = &n.group_boot {
                    if n.db.group_online()
                        && n.position().saturating_sub(*start) <= group::RECOVERY_LIMIT
                    {
                        through = through.min(*start);
                    } else {
                        n.group_boot = None;
                    }
                }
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
            let status = n.channels().map(|c| {
                let i = c.source.unwrap();
                let source = &self.0[i];
                ReplicationStatus {
                    filters: c.filters.rows(),
                    options: c.options.clone(),
                    host: source.host.clone(),
                    port: source.advertised_port,
                    uuid: source.uuid.clone(),
                    delay: c.delay.as_secs(),
                    receiver: c.connected(n, source),
                    running: c.running,
                    error: c.io_error.unwrap_or_default().into(),
                    io_errno: c.io_errno(),
                    received: c.received_set.clone(),
                }
            });
            n.db.replication_status(status, n.executed(), n.binlog.borrow().purged());
        }
    }
    pub fn scheduling(&self) -> bool {
        self.0.iter().any(|n| {
            n.online
                && (n.group_retry.is_some()
                    || (n.link.source.is_none() && n.db.event_scheduler_enabled()))
        })
    }
    pub fn tick(&mut self) {
        let now = Instant::now();
        self.retry_groups(now);
        for id in 0..self.0.len() {
            let node = &mut self.0[id];
            if !node.online
                || node.link.source.is_some()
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
        if self.0.iter().any(|n| {
            n.online
                && n.channels()
                    .any(|c| c.running && (!c.relay.is_empty() || c.applied(n) < c.received))
        }) {
            self.drain()
        }
    }
    pub fn control(&mut self, id: usize, action: &str, value: u64) -> Result<()> {
        if matches!(action, "remove" | "crash" | "restart") {
            if let Some(node) = self.0.get_mut(id) {
                node.group_retry = None;
                node.group_boot = None;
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
            n.link = Channel::default();
            n.extra.clear();
            n.log.clear();
            n.ids.clear();
            n.restored.clear();
            n.checkpoints.clear();
            n.db = Database::new();
            for child in &mut self.0 {
                child.retain_channels(|c| c.source != Some(id));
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
            // Downstream relay cursors still refer to the old source log.
            // Replacing it could orphan transactions and prevent reopening.
            if self.1.is_some()
                && self.0.iter().any(|node| {
                    node.channels().any(|c| {
                        c.source == Some(id)
                            && (!c.relay.is_empty() || c.applied(node) < c.received)
                    })
                })
            {
                return Err(
                    "Apply or reset pending downstream relay transactions before reseeding".into(),
                );
            }
            let n = &mut self.0[id];
            let mut binlog = n.binlog.borrow().clone();
            binlog.reset(&image, 1, ids.text(), base + log.len());
            if let Some(storage) = &mut self.1 {
                n.db.apply_cluster_seed(&image, &ids, binlog.archive(&ids), |alternate| {
                    storage.update(|t| {
                        let link = &mut t.links[id];
                        link.alternate = alternate;
                        link.follow(Some(src));
                        link.first.delay = Duration::ZERO;
                    })
                })?;
                n.restored = ids.clone();
            } else {
                n.db.apply_commit_with_history(&image, &ids)?;
            }
            *n.binlog.borrow_mut() = binlog;
            n.recovery_group = recovery_group;
            n.projection = source_projection;
            n.checkpoints.clear();
            n.db.set_replica_role(true);
            n.extra.clear();
            n.link.relay.clear();
            n.link.cursor = None;
            n.link.filters = Default::default();
            n.global_filters = Default::default();
            n.link.source = Some(src);
            n.link.options = SourceOptions {
                auto_position: true,
                ..Default::default()
            };
            n.ids = ids;
            n.base = base;
            n.log = log;
            n.link.read_coord = None;
            n.link.exec_coord = None;
            n.link.received = n.position();
            n.link.received_set.clear();
            n.link.delay = Duration::ZERO;
            n.link.until = None;
            n.link.running = true;
            n.link.receiver = true;
            n.isolated = false;
            n.link.io_error = None;
            n.link.error = None;
            self.drain();
            return Ok(());
        }
        if action == "promote" {
            return self.promote(id);
        }
        if action == "delay" && value <= 86400000 && id < self.0.len() {
            self.persist_links(|t| t.links[id].first.delay = Duration::from_millis(value))?;
        }
        let n = self.0.get_mut(id).ok_or("Invalid node")?;
        match action {
            "delay" if value <= 86400000 => n.link.delay = Duration::from_millis(value),
            "isolate" => n.isolated = true,
            "heal" => {
                if n.isolated {
                    n.isolated = false;
                    self.heal_group(id);
                }
            }
            "crash" => n.online = false,
            "restart" => {
                n.global_filters = Default::default();
                for channel in n.channels_mut() {
                    channel.filters = Default::default();
                }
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
        if self.0.iter().any(|n| n.link.cursor.is_some()) {
            return Err("1235 42000 Reset multi-source channels before promotion".into());
        }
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
            n.link.source = (i != id).then_some(id);
            n.link.options = SourceOptions {
                auto_position: n.link.source.is_some(),
                ..Default::default()
            };
            n.link.received_set.clear();
            n.link.until = None;
            n.link.running = i != id;
            n.link.receiver = i != id;
            n.link.received = if n.online && !n.isolated {
                pos
            } else {
                n.position()
            };
            n.link.io_error = None;
            n.link.error = None;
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
                && !upper.contains("SLAVE")
                && !upper.contains("MASTER")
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
        // Translate legacy replication syntax without modifying quoted
        // option values. Both spellings use the same privilege and host checks.
        let keyword = |t: &Token, name: &str| matches!(t, Token::Word(w) if w.quote_style.is_none() && w.value.eq_ignore_ascii_case(name));
        if matches!(tokens.as_slice(), [a,b,c,..] if keyword(a,"CHANGE") && keyword(b,"MASTER") && keyword(c,"TO"))
        {
            tokens.splice(
                1..2,
                [
                    Token::make_keyword("REPLICATION"),
                    Token::make_keyword("SOURCE"),
                ],
            );
            for option in tokens[4..].split_mut(|t| *t == Token::Comma) {
                if let Some(Token::Word(w)) = option.first_mut() {
                    if let Some(suffix) = w.value.to_ascii_uppercase().strip_prefix("MASTER_") {
                        if w.quote_style.is_none() {
                            w.value = format!("SOURCE_{suffix}");
                        }
                    }
                }
            }
        }
        let parts: Vec<_> = tokens
            .iter()
            .map(|t| t.to_string().to_ascii_uppercase())
            .collect();
        let mut words = parts.join(" ");
        if words == "SHOW MASTER STATUS" {
            words = "SHOW BINARY LOG STATUS".into();
        }
        if matches!(
            parts.first().map(String::as_str),
            Some("START" | "STOP" | "RESET")
        ) && parts.get(1).is_some_and(|s| s == "SLAVE")
        {
            words = words.replacen("SLAVE", "REPLICA", 1);
        }
        if matches!(
            words.as_str(),
            "STOP REPLICA IO_THREAD , SQL_THREAD" | "STOP REPLICA SQL_THREAD , IO_THREAD"
        ) {
            words = "STOP REPLICA".into();
        }
        if matches!(
            words.as_str(),
            "START REPLICA IO_THREAD , SQL_THREAD" | "START REPLICA SQL_THREAD , IO_THREAD"
        ) {
            words = "START REPLICA".into();
        }
        let legacy_hosts = words == "SHOW SLAVE HOSTS";
        if legacy_hosts {
            words = "SHOW REPLICAS".into();
        }
        let legacy_status = words == "SHOW SLAVE STATUS";
        if legacy_status {
            words = "SHOW REPLICA STATUS".into();
        }
        let mut until = None;
        if words.starts_with("START REPLICA UNTIL ")
            || words.starts_with("START REPLICA SQL_THREAD UNTIL ")
        {
            let pos = if parts[2] == "SQL_THREAD" { 3 } else { 2 };
            until = Some(Until::parse(&tokens[pos + 1..])?);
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
        let filter = words.starts_with("CHANGE REPLICATION FILTER ");
        let change = words.starts_with("CHANGE REPLICATION SOURCE TO ");
        let events = words == "SHOW BINLOG EVENTS" || words.starts_with("SHOW BINLOG EVENTS ");
        let purge = words.starts_with("PURGE BINARY LOGS TO ");
        let reset_to = words.starts_with("RESET BINARY LOGS AND GTIDS TO ");
        if !change
            && !filter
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
        if channel.is_some()
            && !change
            && !filter
            && !words.split_whitespace().any(|word| word == "REPLICA")
        {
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
        if filter {
            self.change_filters(i, channel.as_deref(), &tokens[3..])?;
            return Ok(Some(json!({"affectedRows":0})));
        }
        let selected = channel.as_deref().unwrap_or("");
        if session.group_online()
            && (change || words.starts_with("RESET BINARY LOGS") || words == "RESET MASTER")
        {
            return Err("1235 42000 Unsupported while Group Replication is running".into());
        }
        let chosen = node.channels().find(|c| c.options.channel == selected);
        let configured = chosen.is_some();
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
        if change && channel.is_none() && !node.extra.is_empty() {
            return Err("3079 HY000 Multiple channels exist on the replica. Please provide channel name as an argument.".into());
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
                    .events(
                        &tokens[3..],
                        node.db.release_name(),
                        node.db.server_id() as usize,
                    )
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
                if node.channels().any(|c| {
                    c.running
                        || c.receiver
                        || c.cursor.is_some()
                        || (self.1.is_some() && c.received > c.applied(node))
                }) || self.0.iter().any(|n| {
                    n.channels().any(|c| {
                        c.source == Some(i)
                            && (c.receiver
                                || c.running
                                || c.cursor.is_some()
                                || (self.1.is_some() && c.received > c.applied(n)))
                    })
                }) {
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
                n.link.received = 4;
                n.link.received_set.clear();
                n.link.io_error = None;
                n.link.error = None;
                self.drain();
            }
            "SHOW REPLICAS" => {
                let rows: Vec<_> = self
                    .0
                    .iter()
                    .filter(|n| {
                        n.channels()
                            .any(|c| c.source == Some(i) && c.connected(n, node))
                    })
                    .map(|n| {
                        json!([
                            n.db.server_id(),
                            n.host,
                            n.advertised_port,
                            node.db.server_id(),
                            n.uuid.clone()
                        ])
                    })
                    .chain(
                        node.registered
                            .values()
                            .filter_map(|r| r.upgrade().map(|v| (*v).clone())),
                    )
                    .collect();
                let columns = if legacy_hosts {
                    ["Server_Id", "Host", "Port", "Master_Id", "Slave_UUID"]
                } else {
                    ["Server_Id", "Host", "Port", "Source_Id", "Replica_UUID"]
                };
                return Ok(Some(json!({"columns":columns,"rows":rows})));
            }
            "SHOW REPLICA STATUS" => {
                let mut rows = vec![];
                for c in node
                    .channels()
                    .filter(|c| channel.is_none() || c.options.channel == selected)
                {
                    let src = c.source.unwrap();
                    let source = &self.0[src];
                    let io = if c.connected(node, source) {
                        "Yes"
                    } else if c.receiver {
                        "Connecting"
                    } else {
                        "No"
                    };
                    let sql = if c.running { "Yes" } else { "No" };
                    // A recovered relay can predate the retained source log.
                    // Delay describes the oldest pending event, not a permanent
                    // lag floor once that event has been applied.
                    let age = c.relay.front().map(relay::Pending::age).or_else(|| {
                        source.log.get(c.applied(node).checked_sub(source.base)?)
                            .map(|e| e.time.elapsed())
                    });
                    let lag = (c.running && c.connected(node, source))
                        .then(|| age.map_or(0, |elapsed| elapsed.as_secs().max(1)));
                    let remaining = age
                        .filter(|elapsed| c.running && *elapsed < c.delay)
                        .map(|elapsed| c.delay.as_secs().saturating_sub(elapsed.as_secs()));
                    let read = c
                        .read_coord
                        .unwrap_or_else(|| source.binlog.borrow().coordinate(c.received));
                    let applied = c
                        .exec_coord
                        .unwrap_or_else(|| source.binlog.borrow().coordinate(c.applied(node)));
                    let (condition, file, pos) = match &c.until {
                        None => ("None", String::new(), 0),
                        Some(Until::Before(_)) => ("SQL_BEFORE_GTIDS", String::new(), 0),
                        Some(Until::After(_)) => ("SQL_AFTER_GTIDS", String::new(), 0),
                        Some(Until::Position(at)) => ("Source", at.name(), at.offset),
                    };
                    let errno = if c.error.is_some() { 1236 } else { 0 };
                    rows.push(json!([
                        source.host,
                        source.advertised_port,
                        source.db.server_id(),
                        io,
                        sql,
                        read.name(),
                        read.offset,
                        applied.offset,
                        lag,
                        errno,
                        c.error.as_deref().unwrap_or(""),
                        node.executed(),
                        c.received_set,
                        source.position().saturating_sub(c.applied(node)) + c.relay.len(),
                        source.uuid,
                        c.delay.as_secs(),
                        c.error.as_deref().unwrap_or(""),
                        errno,
                        c.options.channel,
                        c.options.user,
                        u8::from(c.options.auto_position),
                        c.options.connect_retry,
                        c.options.retry_count,
                        applied.name(),
                        c.io_errno(),
                        c.io_error.unwrap_or_default(),
                        condition,
                        file,
                        pos,
                        c.filters.list("REPLICATE_DO_TABLE"),
                        c.filters.list("REPLICATE_IGNORE_TABLE"),
                        c.filters.list("REPLICATE_WILD_DO_TABLE"),
                        c.filters.list("REPLICATE_WILD_IGNORE_TABLE"),
                        c.filters.list("REPLICATE_DO_DB"),
                        c.filters.list("REPLICATE_IGNORE_DB"),
                        c.filters.list("REPLICATE_REWRITE_DB"),
                        remaining
                    ]));
                }
                let columns = [
                    "Source_Host",
                    "Source_Port",
                    "Source_Server_Id",
                    "Replica_IO_Running",
                    "Replica_SQL_Running",
                    "Source_Log_File",
                    "Read_Source_Log_Pos",
                    "Exec_Source_Log_Pos",
                    "Seconds_Behind_Source",
                    "Last_Errno",
                    "Last_Error",
                    "Executed_Gtid_Set",
                    "Retrieved_Gtid_Set",
                    "Pending_Transactions",
                    "Source_UUID",
                    "SQL_Delay",
                    "Last_SQL_Error",
                    "Last_SQL_Errno",
                    "Channel_Name",
                    "Source_User",
                    "Auto_Position",
                    "Connect_Retry",
                    "Source_Retry_Count",
                    "Relay_Source_Log_File",
                    "Last_IO_Errno",
                    "Last_IO_Error",
                    "Until_Condition",
                    "Until_Log_File",
                    "Until_Log_Pos",
                    "Replicate_Do_Table",
                    "Replicate_Ignore_Table",
                    "Replicate_Wild_Do_Table",
                    "Replicate_Wild_Ignore_Table",
                    "Replicate_Do_DB",
                    "Replicate_Ignore_DB",
                    "Replicate_Rewrite_DB",
                    "SQL_Remaining_Delay",
                ];
                let columns = if legacy_status {
                    json!(columns.map(|name| name
                        .replace("Source", "Master")
                        .replace("Replica_", "Slave_")).as_slice())
                } else {
                    json!(columns.as_slice())
                };
                return Ok(Some(json!({"columns":columns,"rows":rows})));
            }
            cmd if cmd.starts_with("START REPLICA") || cmd.starts_with("STOP REPLICA") => {
                self.control_channels(i, channel.as_deref(), cmd, until, session)?;
            }
            _ => {
                if !change && !applies {
                    return Ok(Some(json!({"affectedRows":0})));
                }
                if !change {
                    self.reset_channels(i, channel.as_deref(), words == "RESET REPLICA ALL")?;
                    return Ok(Some(json!({"affectedRows":0})));
                }
                let empty = Channel::default();
                let c = chosen.unwrap_or(&empty);
                if c.running || c.receiver {
                    return Err("3081 HY000 Stop replica first".into());
                }
                let mut delay = c.delay;
                let mut options = c.options.clone();
                let mut heartbeat = None;
                if c.source.is_none() {
                    options.heartbeat_ms = session
                        .replica_net_timeout()
                        .saturating_mul(500)
                        .min(4_294_967_000);
                }
                let mut host = None;
                let mut port: Option<u16> = None;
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
                            Some(h) if !h.eq_ignore_ascii_case("localhost") && h != "127.0.0.1" => {
                                h.eq_ignore_ascii_case(&n.host)
                                    && port.is_none_or(|p| p == n.advertised_port || p == n.port)
                            }
                            _ => port.map_or(c.source == Some(idx), |p| p == n.port),
                        };
                        matched.then_some(idx)
                    })
                    .ok_or("1200 HY000 Unknown cluster source")?;
                match (user, password) {
                    (Some(name), Some(p)) => self.0[id].db.source_login(name, p)?,
                    (None, None) if node.standalone && c.source != Some(id) => {
                        return Err("1045 28000 Replication source credentials required".into())
                    }
                    (None, None) => {}
                    _ => return Err("1064 42000 Provide both replication user and password".into()),
                }
                if let Some(seconds) = heartbeat {
                    session.heartbeat_warning(seconds);
                }
                options.channel = selected.to_owned();
                if let Some(name) = user {
                    options.user = name.to_owned();
                }
                if node.link.cursor.is_some()
                    || node.global_filters.configured()
                    || (!configured && node.link.source.is_some())
                {
                    self.configure_channel(i, id, options, delay)?;
                    return Ok(Some(json!({"affectedRows":0})));
                }
                // Independently initialized servers may have identical data
                // under different GTIDs. Track the source position separately
                // without rewriting local history or replacing local rows.
                let source = &self.0[id];
                let reciprocal = source.link.source == Some(i);
                let cursor = if node.standalone
                    && c.source.is_none()
                    && !node.db.has_table_store()
                    && !source.db.has_table_store()
                    && !node.prefix(source)
                    // A reciprocal peer with its own source cursor can also
                    // have independent setup GTIDs. Keep both cursors so
                    // returning transactions are skipped by GTID.
                    && (!reciprocal || source.link.cursor.is_some())
                {
                    let base = source.published()?;
                    ((!reciprocal && source.ids.subset(&node.ids))
                        || node.published()?.same_replication_image(&base).unwrap_or(false))
                        .then_some((source.position(), base))
                } else {
                    None
                };
                self.persist_links(|t| {
                    let link = &mut t.links[i].first;
                    link.source = Some(id);
                    link.relay.clear();
                    link.projected = false;
                    link.delay = delay;
                    link.options = options.clone();
                })?;
                self.0[i].link.cursor = cursor;
                self.0[i].link.options = options;
                self.0[i].link.delay = delay;
                self.0[i].link.read_coord = None;
                self.0[i].link.exec_coord = None;
                self.0[i].link.received = self.0[i].link.applied(&self.0[i]);
                self.0[i].link.received_set.clear();
                self.0[i].link.source = Some(id);
                self.0[i].link.io_error = None;
                self.0[i].link.error = None;
                self.drain();
            }
        }
        Ok(Some(json!({"affectedRows":0})))
    }
}
