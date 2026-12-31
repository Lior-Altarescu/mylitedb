// Record direct writes in execution order. On SQL-layer FK profiles,
// cascades precede their parent event, deepest child first.
use super::*;
use std::{cmp::Reverse, rc::Rc};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct RowChanges {
    pub schema: String,
    pub name: String,
    pub types: Vec<u8>,
    pub metadata: Vec<u8>,
    pub nullable: Vec<u8>,
    pub signedness: Vec<u8>,
    pub flags: u16,
    pub rows: Vec<(u8, Vec<u8>)>,
}

mod json;
mod packed;

enum Format<'a> {
    Integer(usize),
    Float(usize),
    Decimal(u8, u8),
    Temporal(u8, u8),
    String(usize),
    Char(usize),
    Blob(usize),
    Bit(u8),
    Json,
    Point,
    Enum(&'a [EnumMember], usize),
    Set(&'a [String], usize),
}

fn format(column: &Column) -> Option<(u8, Format<'_>, bool)> {
    use DataType::*;
    let int = |ty, n, unsigned| Some((ty, Format::Integer(n), unsigned));
    let temporal =
        |ty, p: Option<u64>| Some((ty, Format::Temporal(ty, p.unwrap_or(0) as u8), false));
    let char_width = || match column.collation.split('_').next()? {
        "ascii" => Some(1),
        "utf8mb3" | "utf8" => Some(3),
        "utf8mb4" => Some(4),
        _ => None,
    };
    match column.kind {
        Bool | Boolean | TinyInt(_) => int(1, 1, false),
        TinyIntUnsigned(_) => int(1, 1, true),
        SmallInt(_) => int(2, 2, false),
        SmallIntUnsigned(_) => int(2, 2, true),
        MediumInt(_) => int(9, 3, false),
        MediumIntUnsigned(_) => int(9, 3, true),
        Int(_) | Integer(_) => int(3, 4, false),
        IntUnsigned(_) | IntegerUnsigned(_) => int(3, 4, true),
        BigInt(_) => int(8, 8, false),
        BigIntUnsigned(_) => int(8, 8, true),
        Float(
            sqlparser::ast::ExactNumberInfo::None
            | sqlparser::ast::ExactNumberInfo::Precision(0..=24),
        ) => Some((4, Format::Float(4), false)),
        Double(_)
        | DoublePrecision
        | Float(sqlparser::ast::ExactNumberInfo::Precision(25..=53)) => {
            Some((5, Format::Float(8), false))
        }
        Decimal(spec) => {
            let (p, s) = precision(spec).ok()?;
            Some((246, Format::Decimal(p as u8, s as u8), false))
        }
        JSON => Some((245, Format::Json, false)),
        ref kind if is_point(kind) => Some((255, Format::Point, false)),
        Date => temporal(10, None),
        Timestamp(p, _) => temporal(17, p),
        Datetime(p) => temporal(18, p),
        Time(p, _) => temporal(19, p),
        Varchar(Some(CharacterLength::IntegerLength { length, .. })) => {
            let max = u16::try_from(length.checked_mul(char_width()?)?).ok()?;
            Some((15, Format::String(max as usize), false))
        }
        Varbinary(Some(sqlparser::ast::BinaryLength::IntegerLength { length }))
            if length <= 65535 =>
        {
            Some((15, Format::String(length as usize), false))
        }
        Char(Some(CharacterLength::IntegerLength { length, .. })) if length <= 255 => {
            Some((254, Format::Char((length * char_width()?) as usize), false))
        }
        Char(None) => Some((254, Format::Char(char_width()? as usize), false)),
        Binary(Some(n)) if n <= 255 => Some((254, Format::Char(n as usize), false)),
        TinyText
        | DataType::Text
        | MediumText
        | LongText
        | TinyBlob
        | Blob(_)
        | MediumBlob
        | LongBlob => {
            if binary::width(&column.kind).is_none() {
                char_width()?;
            }
            let width = match column.kind {
                TinyText | TinyBlob => 1,
                MediumText | MediumBlob => 3,
                LongText | LongBlob => 4,
                _ => 2,
            };
            Some((252, Format::Blob(width), false))
        }
        Bit(n) if (1..=64).contains(&n.unwrap_or(1)) => {
            Some((16, Format::Bit(n.unwrap_or(1) as u8), false))
        }
        Enum(ref opts, _) if opts.len() <= 65535 => Some((
            254,
            Format::Enum(opts, if opts.len() > 255 { 2 } else { 1 }),
            false,
        )),
        Set(ref opts) if (1..=64).contains(&opts.len()) => {
            let width = match opts.len().div_ceil(8) {
                6.. => 8,
                n => n,
            };
            Some((254, Format::Set(opts, width), false))
        }
        _ => None,
    }
}

fn encode(row: &Row, formats: &[Format<'_>]) -> Option<Vec<u8>> {
    let mut bytes = vec![0; row.len().div_ceil(8)];
    for (i, (v, kind)) in row.iter().zip(formats).enumerate() {
        let raw;
        let value = if matches!(v, Collated(_)) {
            raw = v.raw();
            &raw
        } else {
            v
        };
        match (kind, value) {
            (_, Null) => bytes[i / 8] |= 1 << (i % 8),
            (Format::Json, Document(text)) => json::write(&mut bytes, text)?,
            (Format::Point, Point(x, y)) => {
                // Four-byte SRID followed by a little-endian WKB point.
                bytes.extend(25u32.to_le_bytes());
                bytes.extend(0u32.to_le_bytes());
                bytes.push(1);
                bytes.extend(1u32.to_le_bytes());
                for coordinate in [x, y] {
                    bytes.extend(coordinate.to_string().parse::<f64>().ok()?.to_le_bytes());
                }
            }
            (Format::Integer(n), Num(v)) => bytes.extend(&v.to_le_bytes()[..*n]),
            (Format::Integer(n), Unsigned(v)) => bytes.extend(&v.to_le_bytes()[..*n]),
            (Format::Float(4), Real(v)) => {
                bytes.extend(v.to_string().parse::<f32>().ok()?.to_le_bytes())
            }
            (Format::Float(8), Real(v)) => {
                bytes.extend(v.to_string().parse::<f64>().ok()?.to_le_bytes())
            }
            (Format::Decimal(p, s), Fixed(v)) => {
                packed::decimal(&mut bytes, &v.to_string(), *p, *s)?
            }
            (Format::Decimal(p, s), Wide(v)) => {
                packed::decimal(&mut bytes, &v.to_plain_string(), *p, *s)?
            }
            (Format::Temporal(ty, p), Text(t) | Timestamp(t)) => {
                packed::temporal(&mut bytes, *ty, *p, t)?
            }
            (Format::Bit(bits), Num(n)) => {
                bytes.extend(&n.to_be_bytes()[8 - bits.div_ceil(8) as usize..])
            }
            (Format::Enum(opts, width), Text(s)) => {
                let n = opts
                    .iter()
                    .position(|o| matches!(o, EnumMember::Name(v) if v == s))?
                    + 1;
                bytes.extend(&(n as u16).to_le_bytes()[..*width]);
            }
            (Format::Set(opts, width), Text(s)) => {
                let mut mask = 0u64;
                for item in s.split(',').filter(|_| !s.is_empty()) {
                    mask |= 1 << opts.iter().position(|o| o == item)?;
                }
                bytes.extend(&mask.to_le_bytes()[..*width]);
            }
            (Format::String(_) | Format::Char(_) | Format::Blob(_), cell) => {
                let data = match cell {
                    Text(s) => s.as_bytes(),
                    Bytes(b) => b.as_slice(),
                    _ => return None,
                };
                let width = match kind {
                    Format::Blob(w) if (data.len() as u64) < (1u64 << (8 * w)) => *w,
                    Format::String(max) | Format::Char(max) if data.len() <= *max => {
                        if *max > 255 {
                            2
                        } else {
                            1
                        }
                    }
                    _ => return None,
                };
                bytes.extend(&(data.len() as u32).to_le_bytes()[..width]);
                bytes.extend(data);
            }
            _ => return None,
        }
    }
    Some(bytes)
}

#[derive(Clone, Default)]
pub(crate) struct RowLog {
    pub(crate) validation: rpds::RedBlackTreeSet<u64>,
    // The transaction's write set includes duplicate before and after keys.
    // Only the validation statistics collapse these into distinct entries.
    write_set_entries: usize,
    statements: Tree<(usize, Reverse<usize>), Rc<RowChanges>>,
    bytes: usize,
    unsupported: bool,
}

pub(crate) const WRITE_SET_LIMIT: &str = "3231 HY000 The size of writeset data for the current transaction exceeds a limit imposed by an external component. If using Group Replication check 'group_replication_transaction_size_limit'.";

impl RowLog {
    pub(crate) fn retain_full_write_set(&mut self, limit: usize) {
        self.write_set_entries = self.write_set_entries.max(limit / 8);
    }


    pub(crate) fn group_size(&self, version: Version) -> usize {
        if self.validation.is_empty() {
            return 0;
        }
        // Estimate framing around the captured table maps and row events.
        // Transaction context and GTID headers vary by server generation.
        // Each 64-bit write-set fingerprint takes 12 bytes in base64.
        let envelope = match version {
            Version::V84 | Version::V97 => 296,
            Version::V267 | Version::V2610 => 337,
        };
        self.bytes + envelope + 12 * self.write_set_entries
    }

    // Keep only fingerprints of index entries. Sharing the transaction log
    // with savepoints also restores this set on ROLLBACK TO SAVEPOINT.
    pub(crate) fn validation_keys(
        &mut self,
        name: &str,
        table: &Table,
        images: &[(Option<Row>, Option<Row>)],
        size_limit: Option<usize>,
    ) -> Result<()> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        for (index, idx) in table.indexes.iter().filter(|(_, idx)| idx.unique) {
            for row in images.iter().flat_map(|(old, new)| old.iter().chain(new)) {
                let key = idx.key(row)?;
                if !key.contains(&Null) {
                    self.write_set_entries += 1;
                    if size_limit.is_some_and(|limit| self.write_set_entries > limit / 8) {
                        return Err(WRITE_SET_LIMIT.into());
                    }
                    let mut hash = DefaultHasher::new();
                    (name, index, key).hash(&mut hash);
                    self.validation.insert_mut(hash.finish());
                }
            }
        }
        Ok(())
    }

    pub(crate) fn append(
        &mut self,
        key: &str,
        table: &Table,
        flags: u16,
        images: Vec<(Option<Row>, Option<Row>)>,
    ) {
        let position = self.statements.size();
        self.record(position, key, table, flags | 1, images);
    }

    pub(crate) fn cascade(
        &mut self,
        previous: &RowLog,
        key: &str,
        table: &Table,
        flags: u16,
        images: Vec<(Option<Row>, Option<Row>)>,
    ) {
        // The source already applied this action. Relax checks until the
        // parent image is replayed and keep the statement open.
        self.record(previous.statements.size(), key, table, flags | 2, images);
    }

    fn record(
        &mut self,
        position: usize,
        key: &str,
        table: &Table,
        flags: u16,
        images: Vec<(Option<Row>, Option<Row>)>,
    ) {
        let change = if self.unsupported {
            None
        } else {
            RowChanges::capture(key, table, flags, &images)
        };
        let Some(change) = change else {
            // Even after the export buffer fills, keep accounting for
            // group writes without retaining more encoded row events.
            if !self.validation.is_empty() {
                for row in images.iter().flat_map(|(a, b)| a.iter().chain(b)) {
                    self.bytes += row
                        .iter()
                        .map(|v| match v {
                            Text(s) | Document(s) | Timestamp(s) => s.len(),
                            Bytes(b) => b.len(),
                            Collated(label) => label.raw.len(),
                            Null => 1,
                            _ => 8,
                        })
                        .sum::<usize>();
                }
            }
            self.unsupported = true;
            return;
        };
        self.bytes += change.rows.iter().map(|(_, row)| row.len()).sum::<usize>()
            + change.types.len()
            + change.metadata.len()
            + change.nullable.len()
            + change.signedness.len()
            + change.schema.len()
            + change.name.len()
            + 64;
        if self.bytes > 64 * 1024 * 1024 {
            self.unsupported = true;
            self.statements = Default::default();
            return;
        }
        self.statements
            .insert_mut((position, Reverse(self.statements.size())), Rc::new(change));
    }
}

impl RowChanges {
    fn capture(
        key: &str,
        table: &Table,
        flags: u16,
        images: &[(Option<Row>, Option<Row>)],
    ) -> Option<Self> {
        let (schema, name) = schema::parts(key);
        if schema.len() > 255 || name.len() > 255 {
            return None;
        }
        let mut change = RowChanges {
            schema: schema.into(),
            name: name.into(),
            types: vec![],
            metadata: vec![],
            signedness: vec![],
            nullable: vec![0; table.columns.len().div_ceil(8)],
            flags,
            rows: vec![],
        };
        let mut formats = vec![];
        let mut numeric = 0;
        for (i, column) in table.columns.iter().enumerate() {
            let (ty, fmt, unsigned) = format(column)?;
            change.types.push(ty);
            if !column.required {
                change.nullable[i / 8] |= 1 << (i % 8);
            }
            if matches!(
                fmt,
                Format::Integer(_) | Format::Float(_) | Format::Decimal(..)
            ) {
                if numeric % 8 == 0 {
                    change.signedness.push(0);
                }
                if unsigned {
                    change.signedness[numeric / 8] |= 0x80 >> (numeric % 8);
                }
                numeric += 1;
            }
            match fmt {
                Format::Integer(_) | Format::Temporal(10, _) => {}
                Format::Temporal(_, p) => change.metadata.push(p),
                Format::Decimal(p, s) => change.metadata.extend([p, s]),
                Format::Float(w) | Format::Blob(w) => change.metadata.push(w as u8),
                Format::Json | Format::Point => change.metadata.push(4),
                Format::Bit(bits) => change.metadata.extend([bits % 8, bits / 8]),
                Format::Enum(_, w) => change.metadata.extend([247, w as u8]),
                Format::Set(_, w) => change.metadata.extend([248, w as u8]),
                Format::Char(max) => change
                    .metadata
                    .extend([254 ^ (((max >> 8) as u8) << 4), max as u8]),
                Format::String(max) => change.metadata.extend((max as u16).to_le_bytes()),
            }
            formats.push(fmt);
        }

        for (before, after) in images {
            let (ty, bytes) = match (before, after) {
                (None, Some(row)) => (30, encode(row, &formats)?),
                (Some(row), None) => (32, encode(row, &formats)?),
                (Some(row), Some(next)) => {
                    let mut pair = encode(row, &formats)?;
                    pair.extend(encode(next, &formats)?);
                    (31, pair)
                }
                (None, None) => return None,
            };
            change.rows.push((ty, bytes));
        }
        Some(change)
    }
}

impl Database {
    pub fn committed_row_changes(&self, old: &Self) -> Option<Vec<Rc<RowChanges>>> {
        if self.account_revision() != old.account_revision()
            || self.schemas != old.schemas
            || !self.schema_defaults.ptr_eq(&old.schema_defaults)
            || !self.views.ptr_eq(&old.views)
            // Event DDL is captured as a query. The scheduler also updates
            // LAST_EXECUTED and expires events independently of row writes.
            || (!self.events.ptr_eq(&old.events) && self.events.iter().any(|(key,event)|
                old.events.get(key).is_none_or(|prev|!event.same_definition(prev))))
            || !self.triggers.ptr_eq(&old.triggers)
            || !self.procedures.ptr_eq(&old.procedures)
            || !self.routines.ptr_eq(&old.routines)
            || self.tables.size() != old.tables.size()
        {
            return None;
        }

        for (key, table) in self.tables.iter() {
            let before = old.tables.get(key)?;
            if !Rc::ptr_eq(table.definition.as_ref()?, before.definition.as_ref()?) {
                return None;
            }
        }
        // An explicit GTID can commit without publishing a fresh image.
        if self.row_log.statements.ptr_eq(&old.row_log.statements)
            && self.tables.ptr_eq(&old.tables)
        {
            return Some(vec![]);
        }
        if self.row_log.unsupported {
            return None;
        }
        Some(
            self.row_log
                .statements
                .iter()
                .map(|(_, s)| s.clone())
                .collect(),
        )
    }
}

// Rewrite once, in declaration order, even when the target is also a source.
pub(super) fn mapped_schema<'a>(db: &'a str, rules: &'a [(String, String)]) -> &'a str {
    rules
        .iter()
        .find(|(from, _)| from == db)
        .map_or(db, |(_, to)| to.as_str())
}

impl Database {
    // Project a logged change onto a snapshot which excludes session-local writes.
    // An incompatible DDL or conflicting row must stop snapshot replication.
    pub fn project_commit(&self, base: &Self, target: &Self) -> Result<Self> {
        self.project_filtered_commit(base, target, |_, _| true, false)
            .map(|(db, _)| db)
    }

    // The source cursor advances even for omitted tables. Filter the outbound
    // row events as well as the committed image so relays see the same data.
    pub fn project_filtered_commit(
        &self,
        base: &Self,
        target: &Self,
        accepts: impl Fn(&str, &str) -> bool,
        ddl: bool,
    ) -> Result<(Self, bool)> {
        self.project_mapped_commit(base, target, accepts, ddl, &[])
    }

    pub fn project_mapped_commit(
        &self,
        base: &Self,
        target: &Self,
        accepts: impl Fn(&str, &str) -> bool,
        ddl: bool,
        rewrites: &[(String, String)],
    ) -> Result<(Self, bool)> {
        self.project_channel_commit(base, target, accepts, ddl, rewrites, false)
    }

    pub fn project_channel_commit(
        &self,
        base: &Self,
        target: &Self,
        accepts: impl Fn(&str, &str) -> bool,
        ddl: bool,
        rewrites: &[(String, String)],
        recovered: bool,
    ) -> Result<(Self, bool)> {
        let mut skipped = false;
        let mut kept = false;
        let mut destinations = std::collections::BTreeSet::new();
        let mut destination = |key: &str| -> Result<Option<String>> {
            let (db, table) = schema::parts(key);
            let mapped = mapped_schema(db, rewrites);
            if !accepts(mapped, table) {
                skipped = true;
                return Ok(None);
            }
            kept = true;
            let name = schema::key(mapped, table);
            if !rewrites.is_empty() {
                require(
                    mapped == schema::DEFAULT || target.schemas.contains(mapped),
                    "Replication rewrite destination database is missing",
                )?;
                require(
                    destinations.insert(name.clone()),
                    "Replication rewrite would merge multiple tables",
                )?;
            }
            Ok(Some(name))
        };
        const CONFLICT: &str = "Replication conflict after unlogged changes";
        let mut out = target.fork();
        out.row_log = self.row_log.clone();
        if self.account_revision() != base.account_revision() {
            require(
                target.account_revision() == base.account_revision(),
                CONFLICT,
            )?;
            out.replicate_accounts(self);
        }
        if self.schemas != base.schemas {
            // A previous database may have been filtered out. Merge only
            // the named schemas changed by this transaction.
            for name in base
                .schemas
                .iter()
                .filter(|name| !self.schemas.contains(*name))
            {
                require(target.schemas.contains(name), CONFLICT)?;
                out.schemas.remove_mut(name);
            }
            for name in self
                .schemas
                .iter()
                .filter(|name| !base.schemas.contains(*name))
            {
                require(!target.schemas.contains(name), CONFLICT)?;
                out.schemas.insert_mut(name.clone());
            }
        }
        if !self.schema_defaults.ptr_eq(&base.schema_defaults) {
            for (name, old) in base.schema_defaults.iter() {
                if !self.schema_defaults.contains_key(name) {
                    require(target.schema_defaults.get(name) == Some(old), CONFLICT)?;
                    out.schema_defaults.remove_mut(name);
                }
            }
            for (name, new) in self.schema_defaults.iter() {
                let old = base.schema_defaults.get(name);
                if old != Some(new) {
                    require(target.schema_defaults.get(name) == old, CONFLICT)?;
                    out.schema_defaults.insert_mut(name.clone(), new.clone());
                }
            }
        }
        macro_rules! metadata {
            ($($field:ident),*) => {$(
                if !self.$field.ptr_eq(&base.$field) {
                    require(target.$field.ptr_eq(&base.$field), CONFLICT)?;
                    out.$field = self.$field.clone();
                }
            )*};
        }
        metadata!(views, events, triggers, procedures, routines);
        let same = |a: &Table, b: &Table| matches!((&a.definition,&b.definition),(Some(x),Some(y)) if std::rc::Rc::ptr_eq(x,y));
        for (key, old) in base.tables.iter() {
            let current = self.tables.get(key);
            if current.is_some_and(|t| same(t, old) && t.rows.ptr_eq(&old.rows)) {
                continue;
            }
            let Some(name) = destination(key)? else {
                continue;
            };
            let dest = target.tables.get(&name).ok_or(CONFLICT)?;
            if !same(dest, old) && !ddl && (recovered || &name != key) {
                // Separately restored or created tables do not share a
                // definition pointer. Compare their DDL after normalizing
                // the database qualifier and preserve destination-only rows.
                let mut normalized = old.clone();
                Rc::make_mut(normalized.definition.as_mut().ok_or(CONFLICT)?).name =
                    dest.ddl().name.clone();
                require(
                    normalized.show_create_sql(true) == dest.show_create_sql(true),
                    CONFLICT,
                )?;
                let t = current.filter(|t| same(t, old)).ok_or(CONFLICT)?;
                out.tables.insert_mut(name, t.project_rows(old, dest)?);
                continue;
            }
            require(same(dest, old), CONFLICT)?;
            if dest.rows.ptr_eq(&old.rows) {
                if let Some(t) = current {
                    out.tables.insert_mut(name, t.clone());
                } else {
                    out.tables.remove_mut(&name);
                }
            } else {
                let t = current.filter(|t| same(t, old)).ok_or(CONFLICT)?;
                out.tables.insert_mut(name, t.project_rows(old, dest)?);
            }
        }
        for (key, t) in self.tables.iter() {
            if !base.tables.contains_key(key) {
                let Some(name) = destination(key)? else {
                    continue;
                };
                require(!target.tables.contains_key(&name), CONFLICT)?;
                out.tables.insert_mut(name, t.clone());
            }
        }
        if skipped && ddl {
            require(!kept, "Replication filter would split a DDL statement")?;
            out = target.fork();
            out.row_log = RowLog::default();
        } else if skipped || (!ddl && !rewrites.is_empty()) {
            for (key, change) in self.row_log.statements.iter() {
                let db = mapped_schema(&change.schema, rewrites);
                if !accepts(db, &change.name) {
                    out.row_log.statements.remove_mut(key);
                } else if db != change.schema {
                    let mut mapped = (**change).clone();
                    mapped.schema = db.to_owned();
                    out.row_log.statements.insert_mut(*key, Rc::new(mapped));
                }
            }
        }
        Ok((out, skipped && ddl))
    }
}

impl Table {
    // Private inserts on either side can consume the same internal row ID.
    // Match the original values before changing a row, including text case.
    fn project_rows(&self, base: &Self, target: &Self) -> Result<Self> {
        let mut result = target.clone();
        let equal = |a: &Row, b: &Row| a == b && a.iter().zip(b).all(|(x, y)| x.raw() == y.raw());
        let mut updates = vec![];
        for (id, old) in base.rows.iter() {
            let next = self.rows.get(id);
            if next.is_some_and(|row| equal(row, old)) {
                continue;
            }
            let key = if result.rows.get(id).is_some_and(|row| equal(row, old)) {
                *id
            } else {
                result
                    .rows
                    .iter()
                    .find(|(_, row)| equal(row, old))
                    .map(|(k, _)| *k)
                    .ok_or("Missing original row after unlogged changes")?
            };
            result.remove_row(key)?;
            if let Some(row) = next {
                updates.push((key, row));
            }
        }
        for (key, row) in updates {
            result.store_row(key, row.clone())?;
        }
        for (id, row) in self.rows.iter() {
            if base.rows.contains_key(id) {
                continue;
            }
            let key = if result.rows.contains_key(id) {
                result.serial + 1
            } else {
                *id
            };
            result.serial = result.serial.max(key);
            result.store_row(key, row.clone())?;
        }
        result.next = result.next.max(self.next);
        result.serial = result.serial.max(self.serial);
        Ok(result)
    }
}

// Relay rows carry logical before/after images for the local applier and the
// original wire events for replicas which also publish a binary log.
impl Database {
    pub fn relay_rows(&self, base: &Self) -> Result<Value> {
        let log = self
            .committed_row_changes(base)
            .ok_or("Unsupported relay transaction")?;
        let mut tables = vec![];
        for (key, table) in self.tables.iter() {
            let old = base.tables.get(key).ok_or("Missing relay table")?;
            if table.rows.ptr_eq(&old.rows) && table.next == old.next && table.serial == old.serial
            {
                continue;
            }
            let changed = |from: &Table, to: &Table| -> Result<Vec<Value>> {
                let mut rows = vec![];
                for (id, row) in from.rows.iter() {
                    if to.rows.get(id).is_some_and(|r| {
                        r == row && r.iter().zip(row).all(|(a, b)| a.raw() == b.raw())
                    }) {
                        continue;
                    }
                    rows.push(json!([
                        id,
                        row.iter()
                            .map(snapshot::encode)
                            .collect::<Result<Vec<_>>>()?
                    ]));
                }
                Ok(rows)
            };
            tables.push(json!({"key":key,"sql":table.definition_sql(),"next":table.next,"serial":table.serial,
                "before":changed(old,table)?,"after":changed(table,old)?}));
        }
        Ok(json!({"tables":tables,"log":log.iter().map(Rc::as_ref).collect::<Vec<_>>()}))
    }

    pub fn replay_rows(&self, patch: &Value) -> Result<Self> {
        self.replay_channel_rows(patch, |_, _| true, &[])
    }

    pub fn replay_channel_rows(
        &self,
        patch: &Value,
        accepts: impl Fn(&str, &str) -> bool,
        rewrites: &[(String, String)],
    ) -> Result<Self> {
        const INVALID: &str = "Invalid relay transaction";
        let mut destinations = std::collections::BTreeSet::new();
        let mut out = self.fork();
        for item in patch["tables"].as_array().ok_or(INVALID)? {
            let key = item["key"].as_str().ok_or(INVALID)?;
            let (db, table) = schema::parts(key);
            let mapped = mapped_schema(db, rewrites);
            if !accepts(mapped, table) {
                continue;
            }
            let destination = schema::key(mapped, table);
            require(
                destinations.insert(destination.clone()),
                "Replication rewrite would merge multiple tables",
            )?;
            let dest = self.tables.get(&destination).ok_or("Missing relay table")?;
            require(
                item["sql"] == dest.definition_sql(),
                "Relay table definition mismatch",
            )?;
            let sparse = |field: &str| -> Result<Table> {
                let mut t = dest.clone();
                t.rows = Default::default();
                for entry in item[field].as_array().ok_or(INVALID)? {
                    let id = entry[0].as_u64().ok_or(INVALID)?;
                    let row = entry[1]
                        .as_array()
                        .ok_or(INVALID)?
                        .iter()
                        .map(snapshot::decode)
                        .collect::<Result<Row>>()?;
                    require(
                        row.len() == t.columns.len() && !t.rows.contains_key(&id),
                        INVALID,
                    )?;
                    t.rows.insert_mut(id, row);
                }
                Ok(t)
            };
            let mut after = sparse("after")?;
            after.next = item["next"].as_i64().ok_or(INVALID)?;
            after.serial = item["serial"].as_u64().ok_or(INVALID)?;
            out.tables
                .insert_mut(destination, after.project_rows(&sparse("before")?, dest)?);
        }
        out.row_log = RowLog::default();
        for (idx, event) in patch["log"].as_array().ok_or(INVALID)?.iter().enumerate() {
            let mut change: RowChanges =
                serde_json::from_value(event.clone()).map_err(|_| INVALID)?;
            change.schema = mapped_schema(&change.schema, rewrites).to_owned();
            if !accepts(&change.schema, &change.name) {
                continue;
            }
            out.row_log
                .statements
                .insert_mut((idx, Reverse(0)), Rc::new(change));
        }
        Ok(out)
    }
}
