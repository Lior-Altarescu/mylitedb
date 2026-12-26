use super::*;
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

fn now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct Pending {
    pub origin: String,
    pub seq: u64,
    committed: Duration,
    // A restart opens a new binlog. Never reconstruct old offsets from
    // the new file's transaction count. Older queues lack this field.
    #[serde(default)]
    pub span: Option<(binlog::Coordinate, binlog::Coordinate)>,
    // The previous commit can end in a different file from this event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior: Option<binlog::Coordinate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ddl: Option<mylite::LoggedQuery>,
    rows: Value,
}

const SAVE_ERROR: &str = "Failed to save relay transactions";

impl Channel {
    pub(super) fn io_errno(&self) -> u32 {
        match self.io_error {
            None => 0,
            Some(SAVE_ERROR) => 1105,
            Some(_) => 13114,
        }
    }

    pub(super) fn has_history(&self, n: &Node, src: &Node) -> bool {
        if src.restored.subset(&n.ids) {
            return true;
        }
        let mut known = n.ids.clone();
        for event in &self.relay {
            known.insert(event.origin.clone(), event.seq);
        }
        src.restored.subset(&known)
    }

    pub(super) fn replay_pending(&mut self, n: &mut Node) -> Result<bool> {
        let mut moved = false;
        while let Some(event) = self.relay.front() {
            // A node snapshot can commit before the topology is replaced.
            if !n.ids.covers(&event.origin, event.seq, event.seq) {
                if !self.running {
                    break;
                }
                match &self.until {
                    Some(Until::Before(set)) if set.covers(&event.origin, event.seq, event.seq) => {
                        self.running = false
                    }
                    Some(Until::After(set)) if set.subset(&n.ids) => self.running = false,
                    Some(Until::Position(target)) => {
                        let (before, _) = event
                            .span
                            .ok_or("Source coordinates unavailable for recovered relay")?;
                        if self.exec_coord.is_some_and(|at| at >= *target) {
                            self.running = false;
                        } else if before >= *target {
                            self.exec_coord = Some(before);
                            self.running = false;
                        }
                    }
                    _ => {}
                }
                if !self.running || now().saturating_sub(event.committed) < self.delay {
                    break;
                }
                let base = n.published()?;
                let (image, ddl) = if let Some(metadata) = event.rows.get("metadata") {
                    // Filter before matching the previous table definition.
                    // An excluded CREATE left no local object to match.
                    if self.filters.configured()
                        && self
                            .filters
                            .excludes_metadata(metadata, event.ddl.clone())?
                    {
                        (base.empty_relay_commit(), None)
                    } else {
                        let image = base.replay_metadata(metadata)?;
                        if self.filters.configured() {
                            self.filters.project(
                                &image,
                                &base,
                                base.fork(),
                                event.ddl.clone(),
                                true,
                            )?
                        } else {
                            (image, event.ddl.clone())
                        }
                    }
                } else {
                    // Check filters before opening a table. The applier may
                    // have already skipped the corresponding CREATE event.
                    let image = base.replay_channel_rows(
                        &event.rows,
                        |db, table| {
                            self.filters.accepts_database(db)
                                && self.filters.accepts_table(db, table)
                        },
                        self.filters.rewrites(),
                    )?;
                    (image, None)
                };
                n.apply_event(Rc::new(Entry {
                    image: Ok(image),
                    ddl,
                    time: Instant::now(),
                    origin: event.origin.clone(),
                    seq: event.seq,
                }))?;
            }
            self.exec_coord = event.span.map(|(_, end)| end);
            if let (Some(Until::Position(target)), Some(end)) = (&self.until, self.exec_coord) {
                if end >= *target {
                    self.running = false;
                }
            }
            self.relay.pop_front();
            moved = true;
        }
        Ok(moved)
    }

    fn pending(
        &self,
        n: &Node,
        src: &Node,
        saved: &VecDeque<Pending>,
    ) -> Result<VecDeque<Pending>> {
        let mut queue = self.relay.clone();
        let start = self.applied(n);
        if self.received <= start {
            return Ok(queue);
        }
        let mut base = match &self.cursor {
            Some((_, image)) => image.clone(),
            None if n.prefix(src) => n.published()?,
            None => return Ok(queue),
        };
        let mut previous = saved.iter().skip(self.relay.len()).peekable();
        for pos in start..self.received {
            let Some(entry) = pos.checked_sub(src.base).and_then(|idx| src.log.get(idx)) else {
                break;
            };
            let image = entry.image.as_ref().map_err(Clone::clone)?;
            // A partial apply can remove a prefix between saves. Reuse
            // already captured events, including their original timestamps.
            if pos == start {
                while previous
                    .peek()
                    .is_some_and(|e| e.origin != entry.origin || e.seq != entry.seq)
                {
                    previous.next();
                }
            }
            if let Some(event) =
                previous.next_if(|e| e.origin == entry.origin && e.seq == entry.seq)
            {
                queue.push_back(event.clone());
                base = image.clone();
                continue;
            }
            // Account query events come only from the verifier-based
            // binlog encoder. Account export can also be disabled entirely.
            let patch =
                if entry.ddl.is_some() || image.account_revision() != base.account_revision() {
                    image
                        .relay_metadata(&base)
                        .map(|metadata| json!({"metadata": metadata}))
                } else {
                    image.relay_rows(&base)
                };
            let Ok(rows) = patch else {
                break;
            };
            let log = src.binlog.borrow();
            let before = log.coordinate(pos);
            let end = log.boundary(pos + 1, before);
            queue.push_back(Pending {
                prior: queue
                    .back()
                    .and_then(|e| e.span)
                    .map(|(_, end)| end)
                    .filter(|end| *end != before),
                span: Some((before, end)),
                ddl: entry.ddl.clone(),
                origin: entry.origin.clone(),
                seq: entry.seq,
                committed: now().saturating_sub(entry.time.elapsed()),
                rows,
            });
            base = image.clone();
        }
        Ok(queue)
    }
}

impl Cluster {
    pub(super) fn save_relays(&mut self) {
        let Some(storage) = &self.1 else { return };
        let mut changes = vec![];
        for (i, n) in self.0.iter().enumerate() {
            let link = &storage.topology.links[i];
            for (c, saved) in n
                .channels()
                .zip(std::iter::once(&link.first).chain(&link.extra))
            {
                if c.relay.is_empty() && saved.relay.is_empty() && c.applied(n) >= c.received {
                    continue;
                }
                let Ok(queue) = c.pending(n, &self.0[c.source.unwrap()], &saved.relay) else {
                    continue;
                };
                if queue != saved.relay {
                    changes.push((i, c.options.channel.clone(), queue));
                }
            }
        }
        if changes.is_empty() {
            return;
        }
        let result = self.persist_links(|t| {
            for (i, name, queue) in &changes {
                let link = &mut t.links[*i];
                if let Some(c) = std::iter::once(&mut link.first)
                    .chain(&mut link.extra)
                    .find(|c| c.options.channel == *name)
                {
                    c.relay = queue.clone();
                }
            }
        });
        if result.is_err() {
            for (i, name, _) in changes {
                if let Some(c) = self.0[i].channels_mut().find(|c| c.options.channel == name) {
                    c.receiver = false;
                    c.io_error = Some(SAVE_ERROR);
                }
            }
        }
    }
}
