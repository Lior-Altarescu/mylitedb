use super::*;
use crate::syntax::{closing, ident, word};
use sqlparser::tokenizer::Token;
use std::collections::BTreeSet;

struct Cursor<'a>(&'a [Token]);
impl<'a> Cursor<'a> {
    fn take(&mut self) -> Result<&'a Token> {
        let (v, rest) = self
            .0
            .split_first()
            .ok_or("1064 42000 incomplete partition clause")?;
        self.0 = rest;
        Ok(v)
    }
    fn eat(&mut self, k: &str) -> bool {
        if self.0.first().is_some_and(|t| word(t) == k) {
            self.0 = &self.0[1..];
            true
        } else {
            false
        }
    }
    fn consume(&mut self, t: Token) -> bool {
        if self.0.first() == Some(&t) {
            self.0 = &self.0[1..];
            true
        } else {
            false
        }
    }
    fn group(&mut self) -> Result<&'a [Token]> {
        require(
            self.0.first() == Some(&Token::LParen),
            "1064 42000 expected parentheses",
        )?;
        let end = closing(self.0, 0)?;
        let inside = &self.0[1..end];
        self.0 = &self.0[end + 1..];
        Ok(inside)
    }
    fn algorithm(&mut self) -> Result<()> {
        if self.eat("ALGORITHM") {
            self.consume(Token::Eq);
            require(self.take()?.to_string() == "2", "unsupported KEY algorithm")?;
        }
        Ok(())
    }
    fn fields(&mut self, t: &Table, multiple: bool) -> Result<Vec<usize>> {
        let mut fields = vec![field(t, self.take()?)?];
        while multiple && self.consume(Token::Comma) {
            fields.push(field(t, self.take()?)?);
        }
        require(self.0.is_empty(), "unsupported partition expression")?;
        Ok(fields)
    }
    fn count(&mut self) -> Result<usize> {
        let n = self
            .take()?
            .to_string()
            .parse()
            .map_err(|_| "invalid partition count")?;
        require(
            (1..=8192).contains(&n),
            "1504 HY000 invalid partition count",
        )?;
        Ok(n)
    }
    fn value(&mut self) -> Result<Cell> {
        if self.eat("TO_DAYS") {
            let [Token::SingleQuotedString(date)] = self.group()? else {
                return Err("invalid TO_DAYS partition bound".into());
            };
            let bound = temporal::eval("TO_DAYS", &[Text(date.clone())])?;
            require(bound != Null, "invalid partition date")?;
            return Ok(bound);
        }
        let negative = self.consume(Token::Minus);
        match self.take()? {
            Token::SingleQuotedString(s) if !negative => Ok(Text(s.clone())),
            Token::Number(n, _) => Ok(Num(
                n.parse::<i64>().map_err(|_| "invalid bound")? * if negative { -1 } else { 1 }
            )),
            v if word(v) == "NULL" && !negative => Ok(Null),
            _ => Err("invalid partition value".into()),
        }
    }
    fn values(&mut self) -> Result<Row> {
        let mut values = vec![self.value()?];
        while self.consume(Token::Comma) {
            values.push(self.value()?);
        }
        require(self.0.is_empty(), "trailing partition value")?;
        Ok(values)
    }
}
fn field(t: &Table, n: &Token) -> Result<usize> {
    let name = ident(n).map_err(|_| "1486 HY000 partition function needs a column")?;
    t.columns
        .iter()
        .position(|c| c.name.eq_ignore_ascii_case(&name))
        .ok_or_else(|| format!("1054 42S22 unknown partition field {name}"))
}
fn literal(v: &Cell) -> String {
    match v {
        Text(t) => format!("'{}'", t.replace('\'', "''")),
        Num(n) => n.to_string(),
        _ => "NULL".into(),
    }
}
enum Bound {
    Hash,
    Less(Row),
    Max,
    List(Vec<Row>),
}
impl Bound {
    fn description(&self) -> Cell {
        let display = |r: &Row| r.iter().map(literal).collect::<Vec<_>>().join(",");
        match self {
            Self::Hash => Null,
            Self::Max => Text("MAXVALUE".into()),
            Self::Less(r) => Text(display(r)),
            Self::List(list) => Text(
                list.iter()
                    .map(|r| {
                        if r.len() > 1 {
                            format!("({})", display(r))
                        } else {
                            display(r)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(","),
            ),
        }
    }
}
struct Part {
    name: String,
    bound: Bound,
    subs: Vec<String>,
}
enum KeyType {
    Integer(usize),
    String,
}
impl KeyType {
    fn parse_all(t: &Table, fields: &[usize]) -> Result<Vec<Self>> {
        fields
            .iter()
            .map(|&i| Self::parse(&t.columns[i].kind))
            .collect()
    }
    fn parse(kind: &DataType) -> Result<Self> {
        use DataType::*;
        Ok(match kind {
            Int(_) | Integer(_) | UnsignedInt(_) | UnsignedInteger(_) => Self::Integer(4),
            BigInt(_) | UnsignedBigInt(_) => Self::Integer(8),
            MediumInt(_) | UnsignedMediumInt(_) => Self::Integer(3),
            SmallInt(_) | UnsignedSmallInt(_) => Self::Integer(2),
            TinyInt(_) | UnsignedTinyInt(_) | Bool | Boolean => Self::Integer(1),
            Char(_) | Varchar(_) => Self::String,
            _ => return Err("unsupported KEY partition type".into()),
        })
    }
}

// KEY ALGORITHM=2 mixes little-endian integer bytes. For character columns
// use the engine's comparison key so values equal under the collation co-route.
fn key_hash(row: &Row, fields: &[usize], types: &[KeyType]) -> Result<u64> {
    let (mut nr, mut step) = (1u64, 4u64);
    for (&i, kind) in fields.iter().zip(types) {
        let integer;
        let bytes = match (&row[i], kind) {
            (Num(n), KeyType::Integer(width)) => {
                integer = n.to_le_bytes();
                &integer[..*width]
            }
            (Unsigned(n), KeyType::Integer(width)) => {
                integer = n.to_le_bytes();
                &integer[..*width]
            }
            (Collated(v), KeyType::String) => v.comparison_key().as_bytes(),
            (Null, _) => {
                nr ^= (nr << 1) | 1;
                continue;
            }
            _ => return Err("invalid KEY partition value".into()),
        };
        for &byte in bytes {
            nr ^= ((nr & 63) + step)
                .wrapping_mul(byte as u64)
                .wrapping_add(nr << 8);
            step += 3;
        }
    }
    Ok(nr as u32 as u64)
}

pub(super) struct Scheme {
    fields: Vec<usize>,
    method: String,
    to_days: bool,
    year: bool,
    implicit_key: bool,
    key_types: Vec<KeyType>,
    sub_key: Vec<KeyType>,
    sub_to_days: bool,
    sub: Vec<usize>,
    parts: Vec<Part>,
    definitions_start: usize,
}
impl Scheme {
    pub fn parse(t: &Table, tokens: &[Token]) -> Result<Self> {
        require(!t.ddl().temporary, "1562 HY000 temporary partitioned table")?;
        let mut p = Cursor(tokens);
        let linear = p.eat("LINEAR");
        let method = word(p.take()?);
        let hash = matches!(method.as_str(), "HASH" | "KEY");
        require(
            hash || (!linear && matches!(method.as_str(), "RANGE" | "LIST")),
            "unknown partition method",
        )?;
        let columns = !hash && p.eat("COLUMNS");
        if method == "KEY" {
            p.algorithm()?;
        }
        let mut args = Cursor(p.group()?);
        let to_days = method == "RANGE" && !columns && args.eat("TO_DAYS");
        let year = method == "RANGE" && !columns && !to_days && args.eat("YEAR");
        let implicit_key = method == "KEY" && args.0.is_empty();
        let fields = if implicit_key {
            t.indexes
                .get("primary")
                .or_else(|| {
                    t.indexes
                        .values()
                        .find(|idx| idx.unique && idx.fields.iter().all(|&i| t.columns[i].required))
                })
                .ok_or("1488 HY000 no partition key found")?
                .fields
                .clone()
        } else if year || to_days {
            let [v] = args.group()? else {
                return Err("partition function needs a date column".into());
            };
            require(args.0.is_empty(), "unsupported date expression")?;
            vec![field(t, v)?]
        } else {
            args.fields(t, columns || method == "KEY")?
        };
        if to_days {
            require(
                matches!(
                    t.columns[fields[0]].kind,
                    DataType::Date | DataType::Datetime(_)
                ),
                "1659 HY000 invalid partition type",
            )?;
        } else if !columns && !year && method != "KEY" {
            require(
                numbers::bounds(&t.columns[fields[0]].kind).is_some(),
                "1659 HY000 invalid partition type",
            )?;
        }
        let count = if p.eat("PARTITIONS") {
            Some(p.count()?)
        } else {
            None
        };
        let mut sub_to_days = false;
        let mut sub = vec![];
        let mut sub_key = vec![];
        let mut subcount = 0;
        if p.eat("SUBPARTITION") {
            require(!hash && p.eat("BY"), "unsupported subpartitioning")?;
            let is_key = p.eat("KEY");
            require(is_key || p.eat("HASH"), "unsupported subpartitioning")?;
            if is_key {
                p.algorithm()?;
            }
            let mut expression = Cursor(p.group()?);
            sub_to_days = !is_key && expression.eat("TO_DAYS");
            sub = if sub_to_days {
                let fields = Cursor(expression.group()?).fields(t, false)?;
                require(
                    expression.0.is_empty(),
                    "unsupported subpartition expression",
                )?;
                require(
                    matches!(
                        t.columns[fields[0]].kind,
                        DataType::Date | DataType::Datetime(_)
                    ),
                    "1659 HY000 invalid partition type",
                )?;
                fields
            } else {
                expression.fields(t, is_key)?
            };
            if is_key {
                sub_key = KeyType::parse_all(t, &sub)?;
            }
            if p.eat("SUBPARTITIONS") {
                subcount = p.count()?;
            }
        }
        for idx in t.indexes.values().filter(|i| i.unique) {
            require(
                fields
                    .iter()
                    .chain(sub.iter())
                    .all(|i| idx.fields.contains(i)),
                "1503 HY000 unique key lacks partition columns",
            )?;
        }
        let definitions_start = tokens.len() - p.0.len();
        let mut parts: Vec<Part> = vec![];
        if hash {
            require(
                p.0.is_empty(),
                "1497 HY000 explicit hash partition engines unsupported",
            )?;
            for i in 0..count.unwrap_or(1) {
                parts.push(Part {
                    name: format!("p{i}"),
                    bound: Bound::Hash,
                    subs: vec![],
                });
            }
        } else {
            let mut list = Cursor(p.group()?);
            let mut names = BTreeSet::new();
            let mut seen = BTreeSet::new();
            loop {
                require(list.eat("PARTITION"), "expected PARTITION")?;
                let name = ident(list.take()?)?;
                require(names.insert(name.clone()), "1517 HY000 duplicate partition")?;
                require(list.eat("VALUES"), "missing VALUES")?;
                let bound = if method == "RANGE" {
                    require(list.eat("LESS") && list.eat("THAN"), "expected LESS THAN")?;
                    require(
                        !matches!(parts.last().map(|p| &p.bound), Some(Bound::Max)),
                        "1493 HY000 MAXVALUE must be last",
                    )?;
                    if list.eat("MAXVALUE") {
                        Bound::Max
                    } else {
                        let mut group = Cursor(list.group()?);
                        if group.eat("MAXVALUE") {
                            require(group.0.is_empty(), "invalid MAXVALUE")?;
                            Bound::Max
                        } else {
                            let r = group.values()?;
                            require(r.len() == fields.len(), "range key length")?;
                            if let Some(Bound::Less(prev)) = parts.last().map(|p| &p.bound) {
                                require(prev < &r, "1493 HY000 range bounds must increase")?;
                            }
                            Bound::Less(r)
                        }
                    }
                } else {
                    require(list.eat("IN"), "expected IN")?;
                    let mut group = Cursor(list.group()?);
                    let mut values = vec![];
                    loop {
                        let r = if group.0.first() == Some(&Token::LParen) {
                            Cursor(group.group()?).values()?
                        } else {
                            vec![group.value()?]
                        };
                        require(r.len() == fields.len(), "list key length")?;
                        require(
                            seen.insert(r.clone()),
                            "1495 HY000 duplicate partition value",
                        )?;
                        values.push(r);
                        if !group.consume(Token::Comma) {
                            break;
                        }
                    }
                    require(group.0.is_empty(), "invalid list values")?;
                    values.sort_by_key(|r| r.first() != Some(&Null));
                    Bound::List(values)
                };
                while list.eat("COMMENT") || list.eat("ENGINE") {
                    list.consume(Token::Eq);
                    list.take()?;
                }
                let mut subs = vec![];
                if !sub.is_empty() {
                    if list.0.first() == Some(&Token::LParen) {
                        let mut items = Cursor(list.group()?);
                        loop {
                            require(items.eat("SUBPARTITION"), "expected SUBPARTITION")?;
                            let n = ident(items.take()?)?;
                            require(names.insert(n.clone()), "1517 HY000 duplicate partition")?;
                            subs.push(n);
                            if !items.consume(Token::Comma) {
                                break;
                            }
                        }
                        // Without SUBPARTITIONS n, the first list fixes the count.
                        if subcount == 0 {
                            subcount = subs.len();
                        }
                        require(
                            items.0.is_empty() && subs.len() == subcount,
                            "subpartition count mismatch",
                        )?;
                    } else {
                        subcount = subcount.max(1);
                        subs = (0..subcount).map(|i| format!("{name}sp{i}")).collect();
                    }
                }
                parts.push(Part { name, bound, subs });
                require(parts.len() * subcount.max(1) <= 8192, "too many partitions")?;
                if !list.consume(Token::Comma) {
                    break;
                }
            }
            require(
                list.0.is_empty() && p.0.is_empty() && count.is_none_or(|c| c == parts.len()),
                "1064 42000 partition count mismatch",
            )?;
        }
        let method = format!(
            "{}{}{}",
            if linear { "LINEAR " } else { "" },
            method,
            if columns { " COLUMNS" } else { "" }
        );
        let key_types = if method.ends_with("KEY") {
            KeyType::parse_all(t, &fields)?
        } else {
            vec![]
        };
        Ok(Self {
            definitions_start,
            key_types,
            sub_key,
            fields,
            method,
            to_days,
            year,
            implicit_key,
            sub_to_days,
            sub,
            parts,
        })
    }
    // Keep the original bounds, comments and explicit subpartition names.
    // Only the outer definition list and an optional PARTITIONS count change.
    pub(super) fn drop_partitions(
        &self,
        tokens: &mut Vec<Token>,
        names: &BTreeSet<String>,
    ) -> Result<BTreeSet<usize>> {
        require(
            matches!(
                self.method.as_str(),
                "RANGE" | "RANGE COLUMNS" | "LIST" | "LIST COLUMNS"
            ),
            "1512 HY000 DROP PARTITION can only be used on RANGE/LIST partitions",
        )?;
        let removed: BTreeSet<_> = self
            .parts
            .iter()
            .enumerate()
            .filter_map(|(i, part)| names.contains(&part.name).then_some(i))
            .collect();
        require(
            removed.len() == names.len(),
            "1507 HY000 Error in list of partitions to DROP",
        )?;
        let remaining = self.parts.len() - removed.len();
        require(
            remaining > 0,
            "1508 HY000 Cannot remove all partitions, use DROP TABLE instead",
        )?;
        let (header, definitions) = tokens.split_at(self.definitions_start);
        let mut updated = header.to_vec();
        if let Some(i) = header
            .windows(2)
            .position(|pair| word(&pair[0]) == "PARTITIONS" && matches!(pair[1], Token::Number(..)))
        {
            updated[i + 1] = Token::Number(remaining.to_string(), false);
        }
        let parts = syntax::comma_parts(Cursor(definitions).group()?)?;
        require(
            parts.len() == self.parts.len(),
            "invalid partition definition count",
        )?;
        updated.push(Token::LParen);
        for (i, definition) in parts.into_iter().enumerate() {
            if !removed.contains(&i) {
                if updated.last() != Some(&Token::LParen) {
                    updated.push(Token::Comma);
                }
                updated.extend_from_slice(definition);
            }
        }
        updated.push(Token::RParen);
        *tokens = updated;
        Ok(removed)
    }

    pub fn route(&self, row: &Row) -> Result<(usize, usize)> {
        let mut key: Row = self.fields.iter().map(|&i| row[i].raw()).collect();
        if self.to_days {
            key[0] = temporal::eval("TO_DAYS", &key)?;
        }
        if self.year {
            if let Text(date) = &key[0] {
                key[0] = Num(date
                    .get(..4)
                    .and_then(|s| s.parse().ok())
                    .ok_or("invalid date")?);
            }
        }
        let number = |c: &Cell| match c {
            Num(n) => Ok(n.unsigned_abs()),
            Unsigned(n) => Ok(*n),
            Null => Ok(0),
            _ => Err("integer key required"),
        };
        let index = if matches!(self.parts[0].bound, Bound::Hash) {
            let hash = if self.method.ends_with("KEY") {
                key_hash(row, &self.fields, &self.key_types)?
            } else {
                number(&key[0])?
            };
            let n = self.parts.len() as u64;
            if self.method.starts_with("LINEAR") {
                let mask = n.next_power_of_two() - 1;
                let pos = hash & mask;
                if pos >= n {
                    pos & (mask >> 1)
                } else {
                    pos
                }
            } else {
                hash % n
            }
        } else {
            self.parts
                .iter()
                .position(|p| match &p.bound {
                    Bound::Less(r) => key < *r,
                    Bound::Max => true,
                    Bound::List(rows) => rows.contains(&key),
                    Bound::Hash => false,
                })
                .ok_or("1526 HY000 no partition for value")? as u64
        } as usize;
        let sub = if let Some(&i) = self.sub.first() {
            let hash = if self.sub_to_days {
                number(&temporal::eval("TO_DAYS", &[row[i].raw()])?)?
            } else if self.sub_key.is_empty() {
                number(&row[i])?
            } else {
                key_hash(row, &self.sub, &self.sub_key)?
            };
            (hash % self.parts[index].subs.len() as u64) as usize
        } else {
            0
        };
        Ok((index, sub))
    }
}
impl Table {
    pub(crate) fn partition_slice(&self, parts: &[Ident]) -> Result<Table> {
        let scheme = self.scheme.as_ref().ok_or("not partitioned")?;
        let mut allowed = BTreeSet::new();
        for id in parts {
            let mut found = false;
            for (i, p) in scheme.parts.iter().enumerate() {
                for j in 0..p.subs.len().max(1) {
                    if id.value.eq_ignore_ascii_case(&p.name)
                        || p.subs
                            .get(j)
                            .is_some_and(|s| id.value.eq_ignore_ascii_case(s))
                    {
                        allowed.insert((i, j));
                        found = true;
                    }
                }
            }
            require(found, "unknown partition")?;
        }
        let mut result = self.clone();
        result.rows = Tree::new();
        result.indexes.clear();
        for (&id, row) in self.rows.iter() {
            if allowed.contains(&scheme.route(row)?) {
                result.rows.insert_mut(id, row.clone());
            }
        }
        Ok(result)
    }
    // Use the same routing as writes. Each leaf has its own data and index pages.
    pub(super) fn partition_sizes(&self) -> Result<Vec<(i64, i64)>> {
        let size = |count| {
            (
                self.estimated_data_length(count),
                self.estimated_index_length(count),
            )
        };
        let Some(s) = &self.scheme else {
            return Ok(vec![size(self.rows.size() as u64)]);
        };
        let mut counts: Vec<_> = s
            .parts
            .iter()
            .map(|p| vec![0u64; p.subs.len().max(1)])
            .collect();
        for (_, row) in self.rows.iter() {
            let (part, sub) = s.route(row)?;
            counts[part][sub] += 1;
        }
        Ok(counts.into_iter().flatten().map(size).collect())
    }

    pub(super) fn partition_rows(
        &self,
        schema: &str,
        name: &str,
        rows: &mut Vec<Row>,
    ) -> Result<()> {
        let start = rows.len();
        self.partition_definitions(schema, name, rows);
        for (row, (data, index)) in rows[start..].iter_mut().zip(self.partition_sizes()?) {
            row.extend([Num(data), Num(index)]);
        }
        Ok(())
    }

    fn partition_definitions(&self, schema: &str, name: &str, rows: &mut Vec<Row>) {
        let Some(s) = &self.scheme else {
            rows.push(vec![
                Text(schema.into()),
                Text(name.into()),
                Null,
                Null,
                Null,
                Null,
                Null,
                Null,
                Null,
                Null,
                Null,
                Text(String::new()),
            ]);
            return;
        };
        let column = |i: usize| Ident::with_quote('`', &self.columns[i].name).to_string();
        let columns = |fields: &[usize]| {
            Text(
                fields
                    .iter()
                    .copied()
                    .map(column)
                    .collect::<Vec<_>>()
                    .join(","),
            )
        };
        // KEY() routes by the inferred unique key but has no explicit expression.
        let expression = if s.implicit_key {
            Null
        } else if s.to_days {
            Text(format!("to_days({})", column(s.fields[0])))
        } else if s.year {
            Text(format!("year({})", column(s.fields[0])))
        } else {
            columns(&s.fields)
        };
        let sub_expression = if s.sub.is_empty() {
            Null
        } else {
            if s.sub_to_days {
                Text(format!("to_days({})", column(s.sub[0])))
            } else {
                columns(&s.sub)
            }
        };
        for (i, p) in s.parts.iter().enumerate() {
            for j in 0..p.subs.len().max(1) {
                let (sub, method, order) = if let Some(n) = p.subs.get(j) {
                    let method = if !s.sub_key.is_empty() { "KEY" } else { "HASH" };
                    (Text(n.clone()), Text(method.into()), Num(j as i64 + 1))
                } else {
                    (Null, Null, Null)
                };
                rows.push(vec![
                    Text(schema.into()),
                    Text(name.into()),
                    Text(p.name.clone()),
                    sub,
                    Text(s.method.clone()),
                    method,
                    expression.clone(),
                    sub_expression.clone(),
                    p.bound.description(),
                    Num(i as i64 + 1),
                    order,
                    Text(String::new()),
                ]);
            }
        }
    }
}
