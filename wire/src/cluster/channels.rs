// A single-source replica can share the source's full committed image. With
// multiple inputs, each channel needs its own base image and source position.
// Applying a full image here would erase changes made by the other source.
use super::*;

impl Until {
    pub(super) fn parse(tokens: &[Token]) -> Result<Self> {
        const INVALID: &str =
            "1277 HY000 Incorrect parameter or combination of parameters for START REPLICA UNTIL";
        const SYNTAX: &str = "1064 42000 Invalid UNTIL clause";
        let (mut file, mut offset) = (None, None);
        for clause in tokens.split(|t| *t == Token::Comma) {
            let [key, Token::Eq, value] = clause else {
                return Err(SYNTAX.into());
            };
            match key.to_string().to_ascii_uppercase().as_str() {
                "SQL_BEFORE_GTIDS" | "SQL_AFTER_GTIDS" => {
                    if tokens.len() != 3 {
                        return Err(INVALID.into());
                    }
                    let set = History::parse(binlog::literal(Some(value))?)?;
                    return Ok(
                        if key.to_string().eq_ignore_ascii_case("SQL_BEFORE_GTIDS") {
                            Self::Before(set)
                        } else {
                            Self::After(set)
                        },
                    );
                }
                "SOURCE_LOG_FILE" if file.is_none() => {
                    let name = binlog::literal(Some(value))?;
                    file = Some(
                        name.strip_prefix("binlog.")
                            .filter(|v| v.bytes().all(|b| b.is_ascii_digit()))
                            .and_then(|n| n.parse().ok())
                            .ok_or(INVALID)?,
                    );
                }
                "SOURCE_LOG_POS" if offset.is_none() => {
                    let Token::Number(pos, _) = value else {
                        return Err(SYNTAX.into());
                    };
                    offset = Some(pos.parse().map_err(|_| SYNTAX)?);
                }
                "SOURCE_LOG_FILE" | "SOURCE_LOG_POS" => return Err(INVALID.into()),
                _ => return Err(SYNTAX.into()),
            }
        }
        Ok(Self::Position(binlog::Coordinate {
            file: file.ok_or(INVALID)?,
            offset: offset.ok_or(INVALID)?,
        }))
    }

    fn reached(
        &self,
        ids: &History,
        src: &Node,
        pos: usize,
        read: Option<binlog::Coordinate>,
    ) -> Option<binlog::Coordinate> {
        match self {
            Self::After(set) if set.subset(ids) => Some(src.binlog.borrow().coordinate(pos)),
            Self::Position(target) if read.is_some_and(|r| r >= *target) => {
                let at = src.binlog.borrow().boundary(pos, *target);
                (at >= *target).then_some(at)
            }
            _ => None,
        }
    }
}

impl Channel {
    pub(super) fn applied(&self, n: &Node) -> usize {
        self.cursor
            .as_ref()
            .map_or_else(|| n.position(), |(pos, _)| *pos)
    }
    pub(super) fn connected(&self, n: &Node, src: &Node) -> bool {
        self.receiver && n.online && src.online && !n.isolated && !src.isolated
    }
    fn matches(&self, name: Option<&str>) -> bool {
        name.is_none_or(|name| name == self.options.channel)
    }
    fn advance(&mut self, n: &mut Node, src: &Node) -> Result<bool> {
        let replayed = self.replay_pending(n)?;
        if self.connected(n, src) {
            if src.binlog.borrow().missing_history(self.received) || !self.has_history(n, src) {
                self.receiver = false;
                self.io_error = Some(
                    "The source has purged binary logs containing GTIDs that the replica requires.",
                );
            } else {
                self.received = src.position();
                self.received_set = src.executed();
                self.read_coord = Some(src.binlog.borrow().coordinate(self.received));
            }
        }
        if !self.relay.is_empty() {
            return Ok(replayed);
        }
        let (pos, base) = self.cursor.as_mut().unwrap();
        let start = *pos;
        while self.running {
            if let Some(at) = self
                .until
                .as_ref()
                .and_then(|u| u.reached(&n.ids, src, *pos, self.read_coord))
            {
                self.exec_coord = Some(at);
                self.running = false;
                break;
            }
            if *pos >= self.received {
                break;
            }
            let event = pos
                .checked_sub(src.base)
                .and_then(|idx| src.log.get(idx))
                .ok_or("Missing channel history")?;
            if matches!(&self.until,Some(Until::Before(set)) if set.covers(&event.origin,event.seq,event.seq))
            {
                self.running = false;
                break;
            }
            if event.time.elapsed() < self.delay {
                break;
            }
            let image = event.image.as_ref().map_err(Clone::clone)?;
            if !n.ids.covers(&event.origin, event.seq, event.seq) {
                let (merged, ddl) = self.filters.project(
                    image,
                    base,
                    n.published()?,
                    event.ddl.clone(),
                    n.standalone || n.db.has_table_store(),
                )?;
                n.apply_event(Rc::new(Entry {
                    image: Ok(merged),
                    ddl,
                    time: event.time,
                    origin: event.origin.clone(),
                    seq: event.seq,
                }))?;
            }
            *base = image.clone();
            *pos += 1;
            self.exec_coord = Some(src.binlog.borrow().coordinate(*pos));
        }
        Ok(replayed || start != *pos)
    }
}

impl Node {
    pub(super) fn channels(&self) -> impl Iterator<Item = &Channel> {
        std::iter::once(&self.link)
            .chain(&self.extra)
            .filter(|c| c.source.is_some())
    }
    pub(super) fn channels_mut(&mut self) -> impl Iterator<Item = &mut Channel> {
        std::iter::once(&mut self.link)
            .chain(&mut self.extra)
            .filter(|c| c.source.is_some())
    }
    pub(super) fn retain_channels(&mut self, keep: impl Fn(&Channel) -> bool) {
        self.extra.retain(&keep);
        if !keep(&self.link) {
            self.link = self.extra.pop().unwrap_or_default();
        }
    }
}

impl Cluster {
    pub(super) fn stop_at_boundary(&mut self, i: usize, src: usize) -> bool {
        let n = &self.0[i];
        let Some(at) = n
            .link
            .until
            .as_ref()
            .and_then(|u| u.reached(&n.ids, &self.0[src], n.position(), n.link.read_coord))
        else {
            return false;
        };
        self.0[i].link.exec_coord = Some(at);
        self.0[i].link.running = false;
        true
    }

    pub(super) fn configure_channel(
        &mut self,
        i: usize,
        id: usize,
        options: SourceOptions,
        delay: Duration,
    ) -> Result<()> {
        let n = &self.0[i];
        let old = n.channels().find(|c| c.options.channel == options.channel);
        if old.is_some_and(|c| !c.relay.is_empty()) {
            return Err(
                "1235 42000 Apply or reset pending relay transactions before changing source"
                    .into(),
            );
        }
        let src = &self.0[id];
        // A compacted snapshot from an unrelated history cannot be merged
        // safely. Require a common starting point for a new input.
        let cursor = if let Some(c) = old.filter(|c| c.source == Some(id)) {
            c.cursor.clone().unwrap()
        } else if src.ids.subset(&n.ids) {
            (src.position(), src.published()?)
        } else {
            return Err(
                "1235 42000 Configure multi-source channels before writing to the new source"
                    .into(),
            );
        };
        let link = Channel {
            filters: old.map_or(&n.global_filters, |c| &c.filters).clone(),
            source: Some(id),
            received: cursor.0,
            cursor: Some(cursor),
            options,
            delay,
            ..Default::default()
        };
        let first_cursor = if let Some(source) = n.link.source.filter(|_| n.link.cursor.is_none()) {
            let first = &self.0[source];
            if !n.prefix(first) || n.position() < first.base {
                return Err("1235 42000 Existing replica needs a common source history".into());
            }
            Some((n.position(), n.published()?))
        } else {
            None
        };
        self.persist_links(|t| {
            let saved = &mut t.links[i];
            let next = topology::SavedChannel::capture(&link);
            saved.first.projected = true;
            if saved.first.source.is_none() || saved.first.options.channel == next.options.channel {
                saved.first = next;
            } else if let Some(c) = saved
                .extra
                .iter_mut()
                .find(|c| c.options.channel == next.options.channel)
            {
                *c = next;
            } else {
                saved.extra.push(next);
            }
        })?;
        let n = &mut self.0[i];
        if n.link.source.is_none() {
            n.link = link;
            self.drain();
            return Ok(());
        }
        if first_cursor.is_some() {
            n.link.cursor = first_cursor;
        }
        let current = n
            .channels_mut()
            .find(|c| c.options.channel == link.options.channel);
        if let Some(c) = current {
            *c = link;
        } else {
            n.extra.push(link);
        }
        self.drain();
        Ok(())
    }

    pub(super) fn drain_channels(&mut self, i: usize) -> bool {
        let (left, rest) = self.0.split_at_mut(i);
        let (n, right) = rest.split_first_mut().unwrap();
        if !n.online {
            return false;
        }
        let mut progress = false;
        let mut first = std::mem::take(&mut n.link);
        let mut extra = std::mem::take(&mut n.extra);
        for c in std::iter::once(&mut first).chain(&mut extra) {
            let id = c.source.unwrap();
            let src = if id < i {
                &left[id]
            } else {
                &right[id - i - 1]
            };
            match c.advance(n, src) {
                Ok(moved) => progress |= moved,
                Err(error) => {
                    c.running = false;
                    c.error = Some(error);
                }
            }
        }
        n.link = first;
        n.extra = extra;
        progress
    }

    pub(super) fn control_channels(
        &mut self,
        i: usize,
        name: Option<&str>,
        cmd: &str,
        until: Option<Until>,
        session: &mut Database,
    ) -> Result<()> {
        let start = cmd.starts_with("START");
        let io = !cmd.ends_with("SQL_THREAD");
        let sql = !cmd.ends_with("IO_THREAD");
        let mut notes = vec![];
        if name.is_none() && until.is_some() && !self.0[i].extra.is_empty() {
            return Err("3079 HY000 Multiple channels exist on the replica. Please provide channel name as an argument.".into());
        }
        if !self.0[i].channels().any(|c| c.matches(name)) {
            if start {
                return Err("1200 HY000 Replica is not configured".into());
            }
            let name = name.unwrap_or_default();
            session.replication_diagnostics(Some((
                3084,
                format!("Replication thread(s) for channel '{name}' are already stopped."),
            )));
            return Ok(());
        }
        if self.0[i].channels().any(|c| {
            c.matches(name) && ((io && c.receiver != start) || (sql && c.running != start))
        }) {
            self.persist_links(|t| {
                let saved = &mut t.links[i];
                for c in std::iter::once(&mut saved.first).chain(&mut saved.extra) {
                    if name.is_some_and(|v| v != c.options.channel) {
                        continue;
                    }
                    if sql {
                        // A bounded applier must never resume unbounded after restart.
                        c.running = start && until.is_none();
                    }
                    if io {
                        c.receiver = start;
                    }
                }
            })?;
        }
        for c in self.0[i].channels_mut().filter(|c| c.matches(name)) {
            if (!io || c.receiver == start) && (!sql || c.running == start) {
                // MySQL spells the state with three consecutive n characters.
                let (code, state) = if start {
                    (3083, "runnning")
                } else {
                    (3084, "stopped")
                };
                notes.push((
                    code,
                    format!(
                        "Replication thread(s) for channel '{}' are already {state}.",
                        c.options.channel
                    ),
                ));
                continue;
            }
            if io {
                c.receiver = start;
                if start {
                    c.io_error = None;
                }
            }
            if sql {
                c.running = start;
                c.until = until.clone();
                if start {
                    c.error = None;
                }
            }
        }
        session.replication_diagnostics(notes);
        self.drain();
        Ok(())
    }

    pub(super) fn reset_channels(&mut self, i: usize, name: Option<&str>, all: bool) -> Result<()> {
        let n = &mut self.0[i];
        if n.channels()
            .any(|c| c.matches(name) && (c.running || c.receiver))
        {
            return Err("3081 HY000 Stop replica first".into());
        }
        let pos = n.position();
        self.persist_links(|t| {
            let link = &mut t.links[i];
            let selected = |c: &topology::SavedChannel| name.is_none_or(|v| v == c.options.channel);
            if all {
                link.extra.retain(|c| !selected(c));
                if selected(&link.first) {
                    link.first = link.extra.pop().unwrap_or_default();
                }
            } else {
                for c in std::iter::once(&mut link.first).chain(&mut link.extra) {
                    if selected(c) {
                        c.relay.clear();
                        c.delay = Duration::ZERO;
                    }
                }
            }
        })?;
        let n = &mut self.0[i];
        if all {
            n.retain_channels(|c| !c.matches(name));
        } else {
            for c in n.channels_mut().filter(|c| c.matches(name)) {
                c.delay = Duration::ZERO;
                c.relay.clear();
                c.received = c.cursor.as_ref().map_or(pos, |(p, _)| *p);
                c.received_set.clear();
                c.read_coord = None;
                c.exec_coord = None;
                c.io_error = None;
                c.error = None;
                c.until = None;
            }
        }
        self.drain();
        Ok(())
    }
}

impl filters::Filters {
    fn query_rewrites(&self, ddl: &mut Option<mylite::LoggedQuery>) -> &[(String, String)] {
        let mut rewrites = self.rewrites();
        if let Some(q) = ddl {
            // Query events change their default database, never the SQL
            // text. Only unqualified table names move with the default.
            let pair = rewrites.iter().find(|(from, _)| from == &q.schema);
            rewrites = &[];
            if let Some(pair) = pair.filter(|_| q.database_ddl.is_none()) {
                q.schema = pair.1.clone();
                if q.unqualified_table {
                    rewrites = std::slice::from_ref(pair);
                }
            }
        }

        rewrites
    }

    pub(super) fn replay_metadata(
        &self,
        target: &Database,
        metadata: &Value,
        mut ddl: Option<mylite::LoggedQuery>,
    ) -> Result<(Database, Option<mylite::LoggedQuery>)> {
        let rules = self.query_rewrites(&mut ddl);
        if ddl
            .as_ref()
            .is_some_and(|q| !self.accepts_database(q.database_ddl.as_deref().unwrap_or(&q.schema)))
        {
            return Ok((target.empty_relay_commit(), None));
        }
        let (image, skipped) = target.replay_channel_metadata(
            metadata,
            |db, table| self.accepts_table(db, table),
            rules,
        )?;
        Ok((image, if skipped { None } else { ddl }))
    }

    pub(super) fn project(
        &self,
        image: &Database,
        base: &Database,
        target: Database,
        mut ddl: Option<mylite::LoggedQuery>,
        independent_images: bool,
    ) -> Result<(Database, Option<mylite::LoggedQuery>)> {
        // Separate servers and restored tables can have different allocation
        // identities. Compare changed objects against the source before-image
        // instead of relying on shared pointers for subsequent live DDL.
        if independent_images
            && (ddl.is_some() || image.account_revision() != base.account_revision())
        {
            return self.replay_metadata(&target, &image.relay_metadata(base)?, ddl);
        }
        // Query events use their selected database. Row events use
        // the database in each table map, even in a mixed transaction.

        let rewrites = self.query_rewrites(&mut ddl);
        let (merged, omit_ddl) = if ddl
            .as_ref()
            .is_some_and(|q| !self.accepts_database(q.database_ddl.as_deref().unwrap_or(&q.schema)))
        {
            (target, true)
        } else {
            image.project_channel_commit(
                base,
                &target,
                |db, table| {
                    (ddl.is_some() || self.accepts_database(db)) && self.accepts_table(db, table)
                },
                ddl.is_some(),
                rewrites,
                independent_images,
            )?
        };

        Ok((merged, if omit_ddl { None } else { ddl }))
    }
}
