use super::{require, CharacterLength, DataType, Result, Table};
use DataType::*;
impl Table {
    pub(super) fn engine(&self) -> std::string::String {
        self.ddl()
            .engine
            .as_ref()
            .map_or("INNODB".into(), |e| e.name.to_ascii_uppercase())
    }
    // There are no physical data files. Use declared row widths for a
    // stable estimate and account for each InnoDB partition's root page.
    pub(super) fn estimated_data_length(&self) -> i64 {
        let width: u64 = self
            .columns
            .iter()
            .map(|c| self.width(&c.kind).unwrap_or(0))
            .sum();
        let bytes = width.saturating_mul(self.rows.size() as u64);
        self.allocated_bytes(bytes)
    }

    // InnoDB accounts for the clustered primary key in DATA_LENGTH.
    // Estimate a separate tree for each secondary index, including its row locator.
    pub(super) fn estimated_index_length(&self) -> i64 {
        let clustered = self.engine() == "INNODB";
        let width = |index: &super::Index| {
            index
                .fields
                .iter()
                .enumerate()
                .map(|(part, &field)| {
                    self.key_part_width(field, index.prefixes.get(part).copied().flatten())
                })
                .sum::<u64>()
        };
        let locator = if clustered {
            self.indexes.get("primary").map_or(6, width)
        } else {
            8
        };
        self.indexes
            .iter()
            .filter(|(key, _)| !clustered || key.as_str() != "primary")
            .map(|(_, index)| {
                let bytes = width(index)
                    .saturating_add(locator)
                    .saturating_mul(self.rows.size() as u64);
                self.allocated_bytes(bytes)
            })
            .fold(0, i64::saturating_add)
    }

    fn allocated_bytes(&self, bytes: u64) -> i64 {
        let estimate = match self.engine().as_str() {
            "MYISAM" | "MEMORY" => bytes,
            _ => {
                let page = if self.options.row_format.as_deref() == Some("COMPRESSED") {
                    8192
                } else {
                    16384
                };
                let leaves = self.scheme.as_ref().map_or(1, |s| s.leaf_count() as u64);
                bytes.div_ceil(page).max(leaves).saturating_mul(page)
            }
        };
        estimate.min(i64::MAX as u64) as i64
    }

    fn charset_bytes(&self) -> u64 {
        match self
            .ddl()
            .default_charset
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "ascii" | "latin1" => 1,
            "utf8" | "utf8mb3" => 3,
            _ => 4,
        }
    }
    fn width(&self, kind: &DataType) -> Result<u64> {
        let width = match kind {
            Varchar(Some(CharacterLength::IntegerLength { length, .. }))
            | Char(Some(CharacterLength::IntegerLength { length, .. })) => length
                .checked_mul(self.charset_bytes())
                .ok_or("column too large")?,
            Char(None) => self.charset_bytes(),
            Binary(Some(n)) | Varbinary(Some(n)) => *n,
            BigInt(_) | UnsignedBigInt(_) | Float(_) | Datetime(_) => 8,
            TinyInt(_) | Bool | Boolean => 1,
            Enum(values, _) => {
                if values.len() > 255 {
                    2
                } else {
                    1
                }
            }
            TinyText | Text | MediumText | LongText | TinyBlob | Blob(_) | MediumBlob
            | LongBlob => 10,
            _ => 4,
        };
        require(width <= 65535, "column too large")?;
        Ok(width)
    }
    // InnoDB can widen a variable-width column in place only when the
    // number of bytes used for its length stays the same.
    pub(super) fn copy_for_type_change(&self, old: &DataType, new: &DataType) -> Result<bool> {
        if old == new || !self.engine().eq_ignore_ascii_case("INNODB") {
            return Ok(false);
        }
        match (old, new) {
            (Varchar(_), Varchar(_)) | (Varbinary(_), Varbinary(_)) => {
                let (a, b) = (self.width(old)?, self.width(new)?);
                Ok(b < a || (a <= 255 && b > 255))
            }
            (Int(_) | Integer(_), Int(_) | Integer(_)) => Ok(false),
            _ => Ok(true),
        }
    }
    pub(super) fn layout(&self) -> Result<()> {
        let engine = self.engine();
        require(
            matches!(engine.as_str(), "INNODB" | "MEMORY" | "MYISAM"),
            "unsupported engine",
        )?;
        let mut bytes = self
            .columns
            .iter()
            .filter(|c| !c.required)
            .count()
            .div_ceil(8) as u64;
        for c in &self.columns {
            let width = self.width(&c.kind)?;
            if engine == "INNODB" {
                require(
                    !matches!(
                        c.name.to_ascii_uppercase().as_str(),
                        "DB_ROW_ID" | "DB_TRX_ID" | "DB_ROLL_PTR"
                    ),
                    "reserved InnoDB column",
                )?;
            }
            if engine == "MEMORY" {
                require(
                    !matches!(
                        c.kind,
                        TinyText
                            | Text
                            | MediumText
                            | LongText
                            | TinyBlob
                            | Blob(_)
                            | MediumBlob
                            | LongBlob
                            | JSON
                    ),
                    "1163 42000 The used table type doesn't support BLOB/TEXT columns",
                )?;
            }
            if matches!(c.kind, Varchar(_) | Varbinary(_)) {
                bytes += if width > 255 { 2 } else { 1 };
            }
            bytes += width;
        }
        require(bytes <= 65535, "row too large")?;
        require(
            self.options.invisible.len() < self.columns.len(),
            "table needs a visible column",
        )
    }
    pub(super) fn key_parts(
        &self,
        name: &str,
        fields: &[usize],
        unique: bool,
    ) -> Result<Vec<Option<usize>>> {
        let engine = self.engine();
        let max = if engine == "MYISAM" { 1000 } else { 3072 };
        let part_max = if self.options.compact { 767 } else { max };
        require(fields.len() <= 16, "too many key parts")?;
        require(
            name == "primary"
                || self
                    .indexes
                    .keys()
                    .filter(|n| n.as_str() != "primary")
                    .count()
                    < 64,
            "too many indexes",
        )?;
        let mut widths = Vec::new();
        let mut total = 0;
        for &field in fields {
            let c = &self.columns[field];
            let mut width = self.width(&c.kind)?;
            let mut prefix = self
                .options
                .prefixes
                .get(&(name.into(), c.name.to_ascii_lowercase()))
                .copied();
            // Row storage uses a small descriptor for large objects. Index
            // prefixes refer to the value itself, in characters for text
            // and bytes for binary data.
            let text = matches!(c.kind, TinyText | Text | MediumText | LongText);
            let unit = if text {
                match c.collation.split('_').next() {
                    Some("ascii" | "latin1" | "binary") => 1,
                    Some("utf8" | "utf8mb3") => 3,
                    _ => 4,
                }
            } else if matches!(c.kind, Char(_) | Varchar(_)) {
                self.charset_bytes()
            } else {
                1
            };
            let large = text || matches!(c.kind, TinyBlob | Blob(_) | MediumBlob | LongBlob);
            if large {
                if prefix.is_none() {
                    return Err(format!("1170 42000 BLOB/TEXT column '{}' used in key specification without a key length", c.name));
                }
                width = match c.kind {
                    TinyText | TinyBlob => 255,
                    MediumText | MediumBlob => 16_777_215,
                    LongText | LongBlob => 4_294_967_295,
                    _ => 65_535,
                };
            }
            if let Some(n) = prefix {
                if n == 0 {
                    return Err(format!(
                        "1391 HY000 Key part '{}' length cannot be 0",
                        c.name
                    ));
                }
                if large && n > width / unit {
                    return Err(format!(
                        "1071 42000 Specified key was too long; max key length is {} bytes",
                        width.min(part_max)
                    ));
                }
                require(
                    large
                        || matches!(c.kind, Varchar(_) | Char(_) | Binary(_) | Varbinary(_))
                            && n <= width / unit,
                    "invalid key prefix",
                )?;
                if !large && n * unit == width {
                    prefix = None;
                }
                width = n * unit;
            }
            if width > part_max && self.options.relaxed && !unique && fields.len() == 1 {
                prefix = Some(part_max / unit);
                width = part_max;
            }
            if width > part_max {
                return Err(format!(
                    "1071 42000 Specified key was too long; max key length is {part_max} bytes"
                ));
            }
            total += width;
            widths.push(prefix.map(|n| n as usize));
        }
        if total > max {
            return Err(format!(
                "1071 42000 Specified key was too long; max key length is {max} bytes"
            ));
        }
        Ok(widths)
    }
}

impl Table {
    fn key_part_width(&self, i: usize, prefix: Option<usize>) -> u64 {
        let kind = &self.columns[i].kind;
        let binary = matches!(
            kind,
            Binary(_) | Varbinary(_) | Blob(_) | TinyBlob | MediumBlob | LongBlob
        );
        match prefix {
            Some(n) => (n as u64).saturating_mul(if binary { 1 } else { self.charset_bytes() }),
            None => self.width(kind).unwrap_or_default(),
        }
    }

    // Only visible B-tree keys can satisfy the simple comparisons in EXPLAIN.
    pub(crate) fn explain_keys(&self) -> impl Iterator<Item = (&str, bool, &[usize], Vec<u64>)> {
        self.indexes.iter().filter_map(move |(name, index)| {
            if index.fulltext
                || index.expression.is_some()
                || self.options.hidden_indexes.contains(name)
            {
                return None;
            }
            let lengths = index
                .fields
                .iter()
                .zip(&index.prefixes)
                .map(|(&i, prefix)| {
                    let column = &self.columns[i];
                    let width = self.key_part_width(i, *prefix);
                    let variable = matches!(
                        column.kind,
                        Varchar(_)
                            | Varbinary(_)
                            | Text
                            | TinyText
                            | MediumText
                            | LongText
                            | Blob(_)
                            | TinyBlob
                            | MediumBlob
                            | LongBlob
                    );
                    width + 2 * u64::from(variable) + u64::from(!column.required)
                })
                .collect();
            let label = if name == "primary" {
                "PRIMARY"
            } else {
                index.label.as_str()
            };
            Some((label, index.unique, index.fields.as_slice(), lengths))
        })
    }
}
