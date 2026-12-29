// Standalone native test servers only. Save the complete committed image,
// including the GTID history which identifies the committed rows.
use super::*;
mod credentials;
mod programs;
mod relay;
use crate::admin::storage::Store;
use crate::admin::views::{CheckOption, View};
use std::{cell::RefCell, collections::HashMap, io, rc::Rc};

const GROUP_PLUGIN: &str = "mylitedb-group-plugin-v1";

type Checkpoints = HashMap<String, Value>;
type Restored = (String, History, Value, Checkpoints);

// A checkpoint is armed only while the wire thread executes its exact SQL
// boundary. Errors, lock waits and early returns discard an unpublished draft.
pub struct CheckpointDraft(Rc<TableStore>);

impl Drop for CheckpointDraft {
    fn drop(&mut self) {
        self.0.pending.take();
    }
}

impl CheckpointDraft {
    pub fn finish(self, db: &Database) -> Result<()> {
        // An empty pull can advance a file cursor without committing rows.
        if self.0.pending.borrow().is_some() {
            let ids = self.0.ids.borrow().clone();
            db.fork().save_tables(&self.0, &ids)?;
        }
        Ok(())
    }
}

pub(crate) struct TableStore {
    file: Store,
    account_key: credentials::Identity,
    alternate: std::cell::Cell<bool>,
    checkpoints: RefCell<Checkpoints>,
    pending: RefCell<Option<Checkpoints>>,
    archive: std::cell::RefCell<Value>,
    pub(crate) uuid: String,
    pub(crate) ids: std::cell::RefCell<History>,
}
fn new_uuid() -> Result<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| "UUID initialization failed")?;
    b[6] = (b[6] & 15) | 64;
    b[8] = (b[8] & 63) | 128;
    let h = format!("{:032x}", u128::from_be_bytes(b));
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    ))
}

enum OpenMode {
    Standalone,
    Cluster,
    NewCluster,
}

const FILE: &str = "mylitedb-tables-v1.json";
fn snapshot_file(alternate: bool) -> &'static str {
    if alternate {
        "mylitedb-tables-alt-v1.json"
    } else {
        FILE
    }
}
const LIMIT: usize = 64 * 1024 * 1024;
const INVALID: &str = "Invalid table snapshot";
const UNSUPPORTED: &str = "1235 42000 Unsupported object in persistent table mode";

pub(super) fn encode(cell: &Cell) -> Result<Value> {
    Ok(match cell {
        Null => Value::Null,
        Num(n) => json!(["i", n]),
        Unsigned(n) => json!(["u", n]),
        Wide(n) => json!(["w", n.to_string()]),
        Fixed(n) => json!(["d", n.to_string()]),
        Real(n) => json!(["r", n.to_string()]),
        Point(x, y) => json!(["p", x.to_string(), y.to_string()]),
        Text(s) => json!(["s", s]),
        Collated(v) => json!(["c", v.raw, v.collation]),
        Bytes(b) => json!(["b", b]),
        Timestamp(t) => json!(["t", t]),
        Document(d) => json!(["j", d]),
        _ => return Err(UNSUPPORTED.into()),
    })
}

pub(super) fn decode(cell: &Value) -> Result<Cell> {
    if cell.is_null() {
        return Ok(Null);
    }
    let v = &cell[1];
    let text = || v.as_str().ok_or(INVALID);
    Ok(match cell[0].as_str().ok_or(INVALID)? {
        "i" => Num(v.as_i64().ok_or(INVALID)?),
        "u" => Unsigned(v.as_u64().ok_or(INVALID)?),
        "w" => Wide(text()?.parse().map_err(|_| INVALID)?),
        "d" => Fixed(text()?.parse().map_err(|_| INVALID)?),
        "r" => Real(text()?.parse().map_err(|_| INVALID)?),
        "p" => Point(
            text()?.parse().map_err(|_| INVALID)?,
            cell[2]
                .as_str()
                .ok_or(INVALID)?
                .parse()
                .map_err(|_| INVALID)?,
        ),
        "c" => collation::Label::make(text()?.into(), cell[2].as_str().ok_or(INVALID)?),
        "s" => Text(text()?.into()),
        "b" => Bytes(serde_json::from_value(v.clone()).map_err(|_| INVALID)?),
        "t" => Timestamp(text()?.into()),
        "j" => Document(text()?.into()),
        _ => return Err(INVALID.into()),
    })
}

// Parse only one base-table definition. Never execute the file as a SQL script.
fn definition(key: &str, sql: &str) -> Result<Table> {
    let mut commands = syntax::parse(sql)?;
    require(commands.len() == 1, INVALID)?;
    let Some(program::Command::Sql(Statement::CreateTable(c), opts)) = commands.pop() else {
        return Err(INVALID.into());
    };
    require(
        !c.temporary
            && c.query.is_none()
            && c.like.is_none()
            && schema::parent(schema::parts(key).0, &c.name)? == key,
        INVALID,
    )?;
    Table::create(c, opts)
}

// Reparse only a query. Dependencies can be invalid or appear later in the
// snapshot, so loading a view must never run it or recheck current grants.
fn view_query(sql: &str) -> Result<Box<Query>> {
    let mut commands = syntax::parse(sql)?;
    require(commands.len() == 1, INVALID)?;
    let Some(program::Command::Sql(Statement::Query(query), _)) = commands.pop() else {
        return Err(INVALID.into());
    };
    Ok(query)
}

impl Database {
    pub(crate) fn save_commit(
        &self,
        store: &TableStore,
        ids: &History,
        prepared: Option<PreparedLog>,
    ) -> Result<()> {
        let Some(log) = prepared else {
            return self.save_tables(store, ids);
        };
        // With capture off, save_tables invalidates any earlier archive
        // while retaining the next filename for a later reopen.
        let old = (!log.archive.is_null()).then(|| store.archive.replace(log.archive));
        if let Err(e) = self.save_tables(store, ids) {
            if let Some(old) = old {
                store.archive.replace(old);
            }
            return Err(e);
        }
        (log.publish)();
        Ok(())
    }

    pub fn history_saved(&self, ids: &History) -> bool {
        self.table_store
            .as_ref()
            .is_some_and(|store| *store.ids.borrow() == *ids)
    }
    // The row encoder uses shared definition identity to distinguish DML from
    // DDL. Reunite identical snapshots before opening sessions or binary logs.
    pub fn share_recovered_image(&mut self, other: &Self) -> Result<bool> {
        if !self.same_replication_image(other)? {
            return Ok(false);
        }
        self.schemas = other.schemas.clone();
        self.schema_defaults = other.schema_defaults.clone();
        self.tables = other.tables.clone();
        self.views = other.views.clone();
        self.events = other.events.clone();
        self.routines = other.routines.clone();
        self.procedures = other.procedures.clone();
        self.triggers = other.triggers.clone();
        Ok(true)
    }

    // Compare the full published state, including SQL-managed accounts.
    // Startup logins are local to each server and excluded from snapshots.
    pub fn same_replication_image(&self, other: &Self) -> Result<bool> {
        Ok(self.data_image()? == other.data_image()?)
    }

    fn data_image(&self) -> Result<Value> {
        require(self.temporary.is_empty(), UNSUPPORTED)?;
        let mut views = vec![];
        for (key, view) in self.views.iter() {
            let sql = view.query.to_string();
            // Reject lossy formatting before replacing the previous snapshot.
            require(
                view_query(&sql).map_err(|_| UNSUPPORTED)? == view.query,
                UNSUPPORTED,
            )?;
            views.push(json!({"key":key,"sql":sql,"definer":view.definer,
                "invoker":view.invoker,"check":view.check.label()}));
        }
        let mut tables = vec![];
        for (key, t) in self.tables.iter() {
            require(t.definition.is_some(), UNSUPPORTED)?;
            let sql = t.definition_sql();
            let rebuilt = definition(key, &sql).map_err(|_| UNSUPPORTED)?;
            require(
                rebuilt.columns.len() == t.columns.len()
                    && rebuilt.indexes.keys().eq(t.indexes.keys()),
                UNSUPPORTED,
            )?;
            let mut rows = vec![];
            for (id, row) in t.rows.iter() {
                let cells = row.iter().map(encode).collect::<Result<Vec<_>>>()?;
                rows.push(json!([id, cells]));
            }
            tables.push(json!({"key":key,"sql":sql,"next":t.next,"serial":t.serial,"rows":rows}));
        }
        Ok(
            json!({"events":self.event_snapshot(),"programs":self.program_snapshot()?,
            "accounts":self.server.account_snapshot(),"schemas":self.schemas.iter().collect::<Vec<_>>(),
            "defaults":self.schema_defaults.iter().collect::<Vec<_>>(),"tables":tables,"views":views}),
        )
    }

    pub(crate) fn save_tables(&self, store: &TableStore, ids: &History) -> Result<()> {
        self.save_snapshot(store, ids, None, None)
    }

    pub(crate) fn save_snapshot(
        &self,
        store: &TableStore,
        ids: &History,
        seed_archive: Option<Value>,
        select: Option<&mut dyn FnMut(bool) -> Result<()>>,
    ) -> Result<()> {
        let mut image = self.data_image()?;
        // When capture is disabled, keep only the next filename once the
        // saved log no longer describes the committed history.
        let executed = ids.text();
        let archive = store.archive.borrow();
        let saved = if let Some(seed) = seed_archive {
            seed
        } else if select.is_some() && !archive.is_null() {
            // An old archive is invalid after reseed even for equal GTIDs.
            json!({"next":archive["next"]})
        } else if archive.is_null() || archive["executed"] == executed {
            archive.clone()
        } else {
            json!({"next":archive["next"]})
        };
        let pending = store.pending.borrow();
        let committed = store.checkpoints.borrow();
        let checkpoints = pending.as_ref().unwrap_or(&committed);
        image["checkpoints"] = json!(checkpoints);
        image["binlog"] = saved.clone();
        image["uuid"] = json!(store.uuid);
        image["executed"] = json!(executed);
        image["release"] = json!(self.release_name());
        drop(pending);
        drop(committed);
        credentials::seal(store, &mut image)
            .map_err(|_| "1105 HY000 Failed to save table snapshot")?;
        let body = image.to_string();
        let data = format!("{}\n{body}", crate::binary::checksum(&body));
        require(
            data.len() <= LIMIT,
            "1114 HY000 Table snapshot exceeds 64 MiB",
        )?;
        let current = store.alternate.get();
        let slot = if select.is_some() { !current } else { current };
        store
            .file
            .replace(snapshot_file(slot), data.as_bytes())
            .map_err(|_| "1105 HY000 Failed to save table snapshot")?;
        if let Some(select) = select {
            // The atomic topology rename publishes the staged image and
            // source together. A crash on either side leaves a usable slot.
            if let Err(error) = select(slot) {
                store.file.discard(snapshot_file(slot));
                return Err(error);
            }
            store.alternate.set(slot);
            store.file.discard(snapshot_file(current));
        }
        // Keep the invalidation in memory too. A later reset can otherwise
        // recreate the same GTID interval for different rows.
        drop(archive);
        if let Some(next) = store.pending.take() {
            store.checkpoints.replace(next);
        }
        store.archive.replace(saved);
        *store.ids.borrow_mut() = ids.clone();
        Ok(())
    }

    fn restore_data(&mut self, image: &Value) -> Result<()> {
        let schemas: Vec<String> =
            serde_json::from_value(image["schemas"].clone()).map_err(|_| INVALID)?;
        let defaults: Vec<(String, (String, String))> =
            serde_json::from_value(image["defaults"].clone()).map_err(|_| INVALID)?;
        self.schemas = schemas.into_iter().collect();
        self.schema_defaults = defaults.into_iter().collect();
        for item in image["tables"].as_array().ok_or(INVALID)? {
            let key = item["key"].as_str().ok_or(INVALID)?;
            let mut table = definition(key, item["sql"].as_str().ok_or(INVALID)?)?;
            table.next = item["next"].as_i64().ok_or(INVALID)?;
            table.serial = item["serial"].as_u64().ok_or(INVALID)?;
            for entry in item["rows"].as_array().ok_or(INVALID)? {
                let id = entry[0].as_u64().ok_or(INVALID)?;
                let row = entry[1]
                    .as_array()
                    .ok_or(INVALID)?
                    .iter()
                    .map(decode)
                    .collect::<Result<Row>>()?;
                require(
                    row.len() == table.columns.len()
                        && id <= table.serial
                        && !table.rows.contains_key(&id),
                    INVALID,
                )?;
                table.store_row(id, row)?;
            }
            require(!self.tables.contains_key(key), INVALID)?;
            self.tables.insert_mut(key.to_owned(), table);
        }
        if let Some(views) = image.get("views") {
            for item in views.as_array().ok_or(INVALID)? {
                let key = item["key"].as_str().ok_or(INVALID)?;
                let (db, name) = schema::parts(key);
                require(
                    (db == schema::DEFAULT || self.schemas.contains(db))
                        && !name.is_empty()
                        && !name.contains('\0')
                        && schema::key(db, name) == key
                        && !self.tables.contains_key(key)
                        && !self.views.contains_key(key),
                    INVALID,
                )?;
                let view = View {
                    query: view_query(item["sql"].as_str().ok_or(INVALID)?)?,
                    definer: serde_json::from_value(item["definer"].clone())
                        .map_err(|_| INVALID)?,
                    invoker: item["invoker"].as_bool().ok_or(INVALID)?,
                    check: match item["check"].as_str() {
                        Some("NONE") => CheckOption::None,
                        Some("LOCAL") => CheckOption::Local,
                        Some("CASCADED") => CheckOption::Cascaded,
                        _ => return Err(INVALID.into()),
                    },
                };
                self.views.insert_mut(key.to_owned(), view);
            }
        }
        if let Some(events) = image.get("events") {
            self.restore_events(events)?;
        }
        if let Some(programs) = image.get("programs") {
            self.restore_programs(programs)?;
        }
        if let Some(accounts) = image.get("accounts") {
            self.server.load_accounts(accounts)?;
        }
        Ok(())
    }

    fn restore_tables(
        &mut self,
        store: &Store,
        account_key: &credentials::Identity,
        bytes: &[u8],
    ) -> Result<Option<Restored>> {
        let (sum, body) = std::str::from_utf8(bytes)
            .map_err(|_| INVALID)?
            .split_once('\n')
            .ok_or(INVALID)?;
        require(
            sum == crate::binary::checksum(body),
            INVALID,
        )?;
        let mut image: Value = serde_json::from_str(body).map_err(|_| INVALID)?;
        credentials::open(store, account_key, &mut image)?;
        require(image["release"] == self.release_name(), INVALID)?;
        self.restore_data(&image)?;
        // Snapshots written before GTID support have neither field.
        if image.get("uuid").is_none() && image.get("executed").is_none() {
            return Ok(None);
        }
        let uuid = image["uuid"].as_str().ok_or(INVALID)?;
        require(
            uuid.len() == 36 && History::parse(&format!("{uuid}:1"))?.covers(uuid, 1, 1),
            INVALID,
        )?;
        let text = image["executed"].as_str().ok_or(INVALID)?;
        let ids = History::parse(text)?;
        require(ids.text() == text, INVALID)?;
        let checkpoints: Checkpoints = match image.get("checkpoints") {
            None => HashMap::new(),
            Some(map) => serde_json::from_value(map.clone()).map_err(|_| INVALID)?,
        };
        require(
            checkpoints
                .iter()
                .all(|(name, cursor)| (1..=64).contains(&name.len()) && cursor.is_object()),
            INVALID,
        )?;
        Ok(Some((
            uuid.to_owned(),
            ids,
            image["binlog"].clone(),
            checkpoints,
        )))
    }

    pub fn node_identity(&self) -> Result<(String, History)> {
        match &self.table_store {
            Some(store) => Ok((store.uuid.clone(), store.ids.borrow().clone())),
            None => Ok((new_uuid()?, History::default())),
        }
    }
    pub fn has_table_store(&self) -> bool {
        self.table_store.is_some()
    }
    pub fn saved_checkpoints(&self) -> Checkpoints {
        self.table_store
            .as_ref()
            .map(|s| s.checkpoints.borrow().clone())
            .unwrap_or_default()
    }
    pub fn stage_checkpoint(&self, channel: &str, cursor: &Value) -> Option<CheckpointDraft> {
        let store = self.table_store.as_ref()?;
        let mut next = self.saved_checkpoints();
        next.insert(channel.into(), cursor.clone());
        store.pending.replace(Some(next));
        Some(CheckpointDraft(store.clone()))
    }
    pub(crate) fn stage_reseed(&self) -> Option<CheckpointDraft> {
        let store = self.table_store.as_ref()?;
        store.pending.replace(Some(HashMap::new()));
        Some(CheckpointDraft(store.clone()))
    }
    pub fn set_import_origin(&mut self, origin: Option<(String, u64)>) {
        self.import_origin = origin;
    }
    // Seed, reset, empty explicit transactions and administrative changes can
    // update history without writing any table rows.
    pub fn persist_history(&self, ids: &History) -> Result<()> {
        if let Some(store) = &self.table_store {
            if *store.ids.borrow() != *ids {
                self.fork().save_tables(store, ids)?;
            }
        }
        Ok(())
    }

    pub fn saved_binlog(&self) -> Value {
        self.table_store
            .as_ref()
            .map_or(Value::Null, |s| s.archive.borrow().clone())
    }

    pub fn persist_binlog(&self, ids: &History, archive: Value) -> Result<()> {
        let Some(store) = &self.table_store else {
            return Ok(());
        };
        let old = store.archive.replace(archive);
        if let Err(e) = self.fork().save_tables(store, ids) {
            store.archive.replace(old);
            return Err(e);
        }
        Ok(())
    }

    // Plugin installation is node-local metadata. Replicated table images
    // must neither install the plugin on another node nor copy credentials.
    pub(crate) fn save_group_plugin(
        &self,
        installed: bool,
        recovery: Option<&(String, Option<[u8; 32]>)>,
    ) -> Result<()> {
        if let Some(store) = &self.table_store {
            // Keep the recovery verifier in the same private, atomic record as
            // installation. Never store the source password or a session token.
            let bytes = match recovery {
                Some(pair) => serde_json::to_vec(pair)
                    .map_err(|_| "1105 HY000 Cannot encode group recovery")?,
                None => vec![if installed { b'1' } else { b'0' }],
            };
            require(
                bytes.len() <= 4096,
                "1105 HY000 Group recovery record too large",
            )?;
            store
                .file
                .replace(GROUP_PLUGIN, &bytes)
                .map_err(|_| "1105 HY000 Failed to save plugin installation")?;
        }
        Ok(())
    }

    pub fn open_table_store(&mut self, path: &str) -> io::Result<bool> {
        self.open_slot(path, false, OpenMode::Standalone)
    }

    pub fn open_table_slot(&mut self, path: &str, alternate: bool) -> io::Result<bool> {
        self.open_slot(path, alternate, OpenMode::Cluster)
    }

    pub fn cluster_seed_image(&self) -> Result<Value> {
        self.data_image()
    }

    // Hold the table lock from preflight through publication of the topology.
    // A missing topology alone never authorizes adopting existing snapshots.
    pub fn prepare_cluster_node(
        &mut self,
        path: &str,
        resume: Option<(&str, &Value)>,
    ) -> io::Result<bool> {
        let mode = if resume.is_some() {
            OpenMode::Cluster
        } else {
            OpenMode::NewCluster
        };
        let exists = self.open_slot(path, false, mode)?;
        if let Some((uuid, image)) = resume {
            let invalid = || io::Error::other("Mismatched initializing cluster node");
            if uuid.len() != 36
                || !History::parse(&format!("{uuid}:1")).is_ok_and(|h| h.covers(uuid, 1, 1))
            {
                return Err(invalid());
            }
            if exists {
                let (actual, ids) = self.node_identity().map_err(io::Error::other)?;
                if actual != uuid
                    || !ids.text().is_empty()
                    || &self.data_image().map_err(io::Error::other)? != image
                {
                    return Err(invalid());
                }
            } else {
                self.restore_data(image).map_err(io::Error::other)?;
                let store = self
                    .table_store
                    .as_mut()
                    .and_then(Rc::get_mut)
                    .ok_or_else(invalid)?;
                store.uuid = uuid.to_owned();
            }
        }
        Ok(exists)
    }

    fn open_slot(&mut self, path: &str, alternate: bool, mode: OpenMode) -> io::Result<bool> {
        let file = Store::open(path, "tables")?;
        let data = file.read(snapshot_file(alternate), LIMIT)?;
        if matches!(mode, OpenMode::NewCluster) && data.is_some() {
            return Err(io::Error::other("Cluster snapshot without topology"));
        }
        if data.is_none() && file.read(snapshot_file(!alternate), LIMIT)?.is_some() {
            return Err(io::Error::other("Missing active table snapshot"));
        }
        let account_key = credentials::Identity::new();
        let saved = match &data {
            Some(bytes) => self
                .restore_tables(&file, &account_key, bytes)
                .map_err(|_| io::Error::other("Invalid table snapshot or incompatible release"))?,
            None => None,
        };
        match file.read(GROUP_PLUGIN, 4096)?.as_deref() {
            Some(b"1") => self.restore_group_plugin(None),
            Some(b"0") | None => (),
            Some(bytes) => {
                let recovery = serde_json::from_slice(bytes)
                    .map_err(|_| io::Error::other("Invalid group plugin record"))?;
                self.restore_group_plugin(Some(recovery));
            }
        }
        let upgrade = data.is_some() && saved.is_none();
        // Only a standalone store may assign a new identity to a legacy
        // file. Cluster snapshots must already match the topology UUID.
        if upgrade && !matches!(mode, OpenMode::Standalone) {
            return Err(io::Error::other("Cluster snapshot has no identity"));
        }
        let (uuid, ids, archive, checkpoints) = match saved {
            Some(v) => v,
            None => (
                new_uuid().map_err(io::Error::other)?,
                History::default(),
                Value::Null,
                HashMap::new(),
            ),
        };
        self.table_store = Some(Rc::new(TableStore {
            file,
            account_key,
            alternate: alternate.into(),
            uuid,
            ids: ids.into(),
            archive: archive.into(),
            checkpoints: checkpoints.into(),
            pending: RefCell::default(),
        }));
        if upgrade {
            self.save_initial_tables()?;
        }
        Ok(data.is_some())
    }
    pub fn save_initial_tables(&self) -> io::Result<()> {
        if let Some(store) = &self.table_store {
            let ids = store.ids.borrow().clone();
            self.save_tables(store, &ids).map_err(io::Error::other)?;
        }
        Ok(())
    }
}

#[test]
fn view_snapshot_accepts_only_a_single_query() {
    assert!(view_query("SELECT 'a;b' AS label").is_ok());
    for sql in [
        "",
        "DROP TABLE t",
        "SELECT 1; SELECT 2",
        "SELECT 1; DROP TABLE t",
    ] {
        assert!(view_query(sql).is_err());
    }
}
