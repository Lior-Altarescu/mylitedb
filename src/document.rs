use super::*;
use Cell::*;
const PATH: &str = "3143 42000 Invalid JSON path expression";
pub(super) fn accepts(n: &str, k: usize) -> bool {
    match n {
        "JSON_VALID" | "JSON_TYPE" | "JSON_UNQUOTE" | "JSON_QUOTE" | "JSON_DEPTH" => k == 1,
        "JSON_KEYS" | "JSON_LENGTH" => k == 1 || k == 2,
        "MEMBER OF" | "JSON_OVERLAPS" => k == 2,
        "JSON_ARRAY" => true,
        "JSON_OBJECT" => k % 2 == 0,
        "JSON_MERGE_PATCH" | "JSON_EXTRACT" | "JSON_REMOVE" => k >= 2,
        "JSON_ARRAY_APPEND" | "JSON_SET" | "JSON_INSERT" | "JSON_REPLACE" => k >= 3 && k % 2 == 1,
        "JSON_CONTAINS" => k == 2 || k == 3,
        _ => false,
    }
}
pub(super) fn parse(c: &Cell) -> Result<Value> {
    match c.raw() {
        Text(t) | Document(t) => {
            serde_json::from_str(&t).map_err(|_| "3141 22032 Invalid JSON text".into())
        }
        _ => Err("3146 22032 expected JSON document".into()),
    }
}
// CAST treats JSON null differently from SQL NULL. Invalid JSON scalars
// yield zero with a warning, whereas a missing path stays SQL NULL.
pub(super) fn numeric_cast(c: &Cell, integer: bool) -> Result<Cell> {
    let warn = || {
        let target = if integer { "INTEGER" } else { "DECIMAL" };
        diagnostics::expression_warning(
            3156,
            format!("Invalid JSON value for CAST to {target} from column cast_as_json at row 1"),
        );
    };
    let n = match parse(c)? {
        Value::Bool(b) => return Ok(Num(i64::from(b))),
        Value::Number(n) if integer && n.is_f64() => {
            // MySQL rounds JSON doubles to the nearest even integer.
            n.as_f64().unwrap().round_ties_even() as i128
        }
        Value::Number(n) if integer => n
            .as_i64()
            .map(i128::from)
            .unwrap_or_else(|| i128::from(n.as_u64().unwrap())),
        Value::String(s) if integer => {
            let text = s.trim_ascii();
            let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
            let len = digits.bytes().take_while(u8::is_ascii_digit).count();
            let prefix = &text[..text.len() - digits.len() + len];
            let parsed = prefix.parse::<i128>();
            if len != digits.len() || parsed.is_err() {
                warn();
            }
            parsed.unwrap_or_default()
        }
        Value::Number(n) => return Ok(Wide(n.to_string().parse().map_err(|_| "invalid decimal")?)),
        Value::String(s) => {
            if let Ok(n) = Text(s).big() {
                return Ok(Wide(n));
            }
            warn();
            0
        }
        _ => {
            warn();
            0
        }
    };
    Ok(if n > i128::from(i64::MAX) {
        Unsigned(n.min(i128::from(u64::MAX)) as u64)
    } else {
        Num(n.max(i128::from(i64::MIN)) as i64)
    })
}

fn item(c: &Cell) -> Value {
    match c {
        Num(n) => json!(n),
        Unsigned(n) => json!(n),
        Wide(n) => serde_json::from_str(&n.to_plain_string()).unwrap_or(Value::Null),
        Fixed(d) => serde_json::from_str(&d.to_string()).unwrap_or(Value::Null),
        _ => c.json(),
    }
}
pub(super) struct Aggregate {
    key: Option<Term>,
    value: Term,
}

impl Aggregate {
    pub(super) fn bind(f: &Function, object: bool, scope: &Scope, args: &mut Args) -> Result<Self> {
        let FunctionArguments::List(list) = &f.args else {
            return Err("expected JSON aggregate arguments".into());
        };
        require(
            list.duplicate_treatment.is_none()
                && list.clauses.is_empty()
                && f.filter.is_none()
                && f.null_treatment.is_none()
                && f.within_group.is_empty()
                && f.parameters == FunctionArguments::None,
            "invalid JSON aggregate options",
        )?;
        require(
            list.args.len() == if object { 2 } else { 1 },
            "1582 42000 Incorrect parameter count for JSON aggregate",
        )?;
        let mut bind = |arg: &FunctionArg| {
            let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = arg else {
                return Err("expected JSON aggregate expression".into());
            };
            Term::bind(e, scope, args)
        };
        let key = if object {
            Some(bind(&list.args[0])?)
        } else {
            None
        };
        Ok(Self {
            key,
            value: bind(&list.args[usize::from(object)])?,
        })
    }

    pub(super) fn compute(&self, rows: &[Row]) -> Result<Cell> {
        if rows.is_empty() {
            return Ok(Null);
        }
        if let Some(key) = &self.key {
            let mut map = serde_json::Map::new();
            for row in rows {
                let name = key.eval(row)?;
                require(
                    name != Null,
                    "3158 22032 JSON documents may not contain NULL member names.",
                )?;
                // MySQL keeps the last value for each duplicate member name.
                map.insert(functions::string(&name), item(&self.value.eval(row)?));
            }
            Ok(doc(Value::Object(map)))
        } else {
            let mut array = Vec::with_capacity(rows.len());
            for row in rows {
                array.push(item(&self.value.eval(row)?));
            }
            Ok(doc(Value::Array(array)))
        }
    }
}

enum Step {
    AnyIndex,
    AnyKey,
    Key(String),
    Index(usize),
}
fn path(c: &Cell) -> Result<Vec<Step>> {
    let Text(t) = c.raw() else {
        return Err(PATH.into());
    };
    let mut p = t.strip_prefix('$').ok_or(PATH)?;
    let mut steps = vec![];
    while !p.is_empty() {
        if let Some(rest) = p.strip_prefix("[*]") {
            steps.push(Step::AnyIndex);
            p = rest;
            continue;
        }
        if let Some(rest) = p.strip_prefix(".*") {
            steps.push(Step::AnyKey);
            p = rest;
            continue;
        }
        if let Some(rest) = p.strip_prefix('.') {
            let (key, next) = if let Some(s) = rest.strip_prefix('"') {
                let (k, n) = s.split_once('"').ok_or(PATH)?;
                (k, n)
            } else {
                rest.split_at(rest.find(['.', '[']).unwrap_or(rest.len()))
            };
            require(!key.is_empty() && !key.contains('*'), PATH)?;
            steps.push(Step::Key(key.to_string()));
            p = next;
        } else if let Some(rest) = p.strip_prefix('[') {
            let (i, next) = rest.split_once(']').ok_or(PATH)?;
            steps.push(Step::Index(i.parse().map_err(|_| PATH)?));
            p = next;
        } else {
            return Err(PATH.into());
        }
    }
    Ok(steps)
}
fn at<'a>(mut value: &'a mut Value, steps: &[Step]) -> Option<&'a mut Value> {
    for step in steps {
        value = match step {
            Step::AnyIndex | Step::AnyKey => return None,
            Step::Key(k) => value.get_mut(k)?,
            Step::Index(i) => value.get_mut(*i)?,
        };
    }
    Some(value)
}
fn doc(v: Value) -> Cell {
    Document(v.to_string())
}
fn depth(v: &Value) -> usize {
    1 + match v {
        Value::Array(a) => a.iter().map(depth).max().unwrap_or(0),
        Value::Object(o) => o.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}
// JSON numbers compare by value. Normalize integral doubles before hashing
// without converting large integer keys to lossy floating-point values.
fn normalize_numbers(v: &mut Value) {
    match v {
        Value::Number(n) if n.is_f64() => {
            let x = n.as_f64().unwrap();
            if x.fract() == 0.0 && x >= i64::MIN as f64 && x < u64::MAX as f64 {
                *n = if x < 0.0 {
                    (x as i64).into()
                } else {
                    (x as u64).into()
                };
            }
        }
        Value::Array(a) => a.iter_mut().for_each(normalize_numbers),
        Value::Object(m) => m.values_mut().for_each(normalize_numbers),
        _ => {}
    }
}

fn overlaps(mut a: Value, mut b: Value) -> bool {
    normalize_numbers(&mut a);
    normalize_numbers(&mut b);
    match (&a, &b) {
        (Value::Array(x), Value::Array(y)) => {
            let (small, large) = if x.len() <= y.len() { (x, y) } else { (y, x) };
            let keys: std::collections::HashSet<_> = small.iter().collect();
            large.iter().any(|item| keys.contains(item))
        }
        (Value::Array(items), other) | (other, Value::Array(items)) => items.contains(other),
        (Value::Object(x), Value::Object(y)) => x.iter().any(|(k, v)| y.get(k) == Some(v)),
        _ => a == b,
    }
}

fn contains(v: &Value, c: &Value) -> bool {
    match (v, c) {
        (Value::Object(m), Value::Object(q)) => q
            .iter()
            .all(|(k, x)| m.get(k).is_some_and(|y| contains(y, x))),
        (Value::Array(_), Value::Array(q)) => q.iter().all(|x| contains(v, x)),
        (Value::Array(a), _) => a.iter().any(|x| contains(x, c)),
        _ => v == c,
    }
}
pub(super) fn eval(name: &str, a: &[Cell]) -> Result<Cell> {
    if name == "JSON_ARRAY" {
        return Ok(doc(Value::Array(a.iter().map(item).collect())));
    }
    if name == "JSON_OBJECT" {
        let mut m = serde_json::Map::new();
        for pair in a.chunks_exact(2) {
            let Text(k) = pair[0].raw() else {
                return Err("3158 22032 expected JSON key".into());
            };
            m.insert(k, item(&pair[1]));
        }
        return Ok(doc(Value::Object(m)));
    }
    if a[0] == Null {
        return Ok(Null);
    }
    match name {
        "MEMBER OF" => {
            if a[1] == Null {
                return Ok(Null);
            }
            let needle = item(&a[0].raw());
            let matched = match parse(&a[1])? {
                Value::Array(values) => values.contains(&needle),
                scalar => scalar == needle,
            };
            return Ok(Num(i64::from(matched)));
        }
        "JSON_VALID" => return Ok(Num(parse(&a[0]).is_ok() as i64)),
        "JSON_QUOTE" => return Ok(Text(item(&a[0]).to_string())),
        "JSON_UNQUOTE" => {
            return Ok(match parse(&a[0]) {
                Ok(Value::String(s)) => Text(s),
                Ok(v) => Text(v.to_string()),
                Err(_) => a[0].raw(),
            })
        }
        _ => {}
    }
    let mut v = parse(&a[0])?;
    if name == "JSON_MERGE_PATCH" {
        for patch in &a[1..] {
            if *patch == Null {
                return Ok(Null);
            }
            merge_patch(&mut v, parse(patch)?)
        }
        return Ok(doc(v));
    }
    if name == "JSON_ARRAY_APPEND" {
        for pair in a[1..].chunks_exact(2) {
            if pair[0] == Null {
                return Ok(Null);
            }
            if let Some(x) = at(&mut v, &path(&pair[0])?) {
                let add = item(&pair[1]);
                if let Value::Array(vals) = x {
                    vals.push(add)
                } else {
                    *x = json!([x.take(), add])
                }
            }
        }
        return Ok(doc(v));
    }
    if matches!(
        name,
        "JSON_SET" | "JSON_REPLACE" | "JSON_INSERT" | "JSON_REMOVE"
    ) {
        let remove = name == "JSON_REMOVE";
        for pair in a[1..].chunks(if remove { 1 } else { 2 }) {
            if pair[0] == Null {
                return Ok(Null);
            }
            let steps = path(&pair[0])?;
            let Some((last, parents)) = steps.split_last() else {
                require(!remove, "3153 42000 Cannot remove root")?;
                if name != "JSON_INSERT" {
                    v = item(&pair[1])
                }
                continue;
            };
            let Some(parent) = at(&mut v, parents) else {
                continue;
            };
            match (parent, last) {
                (Value::Object(m), Step::Key(k)) => {
                    if remove {
                        m.remove(k);
                    } else if (name != "JSON_REPLACE" || m.contains_key(k))
                        && (name != "JSON_INSERT" || !m.contains_key(k))
                    {
                        m.insert(k.clone(), item(&pair[1]));
                    }
                }
                (Value::Array(arr), Step::Index(i)) => {
                    if *i < arr.len() {
                        if remove {
                            arr.remove(*i);
                        } else if name != "JSON_INSERT" {
                            arr[*i] = item(&pair[1]);
                        }
                    } else if !remove && name != "JSON_REPLACE" {
                        arr.push(item(&pair[1]));
                    }
                }
                _ => {}
            }
        }
        return Ok(doc(v));
    }
    if a.contains(&Null) {
        return Ok(Null);
    }
    if name == "JSON_OVERLAPS" {
        return Ok(Num(i64::from(overlaps(v, parse(&a[1])?))));
    }
    if name == "JSON_EXTRACT" {
        let mut out = vec![];
        let mut multi = a.len() != 2;
        for c in &a[1..] {
            let steps = path(c)?;
            multi |= steps
                .iter()
                .any(|s| matches!(s, Step::AnyIndex | Step::AnyKey));
            out.extend(extract(&v, &steps).into_iter().cloned());
        }
        return Ok(if out.is_empty() {
            Null
        } else if !multi {
            doc(out.remove(0))
        } else {
            doc(Value::Array(out))
        });
    }
    if let Some(c) = a.get(if name == "JSON_CONTAINS" { 2 } else { 1 }) {
        let Some(x) = at(&mut v, &path(c)?) else {
            return Ok(Null);
        };
        v = x.clone();
    }
    Ok(match name {
        "JSON_CONTAINS" => Num(contains(&v, &parse(&a[1])?) as i64),
        "JSON_KEYS" => {
            if let Some(m) = v.as_object() {
                let mut keys: Vec<_> = m.keys().collect();
                keys.sort_by_key(|k| k.len());
                doc(json!(keys))
            } else {
                Null
            }
        }
        "JSON_LENGTH" => Num(match v {
            Value::Object(m) => m.len(),
            Value::Array(a) => a.len(),
            _ => 1,
        } as i64),
        "JSON_DEPTH" => Num(depth(&v) as i64),
        "JSON_TYPE" => Text(
            match v {
                Value::Object(_) => "OBJECT",
                Value::Array(_) => "ARRAY",
                Value::Bool(_) => "BOOLEAN",
                Value::Null => "NULL",
                Value::String(_) => "STRING",
                Value::Number(n) if n.is_f64() => "DOUBLE",
                _ => "INTEGER",
            }
            .into(),
        ),
        _ => return Err("unsupported JSON function".into()),
    })
}

fn extract<'a>(root: &'a Value, steps: &[Step]) -> Vec<&'a Value> {
    let mut values = vec![root];
    for step in steps {
        let mut next = vec![];
        for value in values {
            match step {
                Step::AnyIndex => {
                    if let Some(items) = value.as_array() {
                        next.extend(items)
                    } else {
                        next.push(value)
                    }
                }
                Step::AnyKey => {
                    if let Some(obj) = value.as_object() {
                        let mut keys = obj.keys().collect::<Vec<_>>();
                        keys.sort_by_key(|k| k.len());
                        for key in keys {
                            next.push(&obj[key]);
                        }
                    }
                }
                Step::Index(i) => next.extend(value.get(*i)),
                Step::Key(k) => next.extend(value.get(k)),
            }
        }
        values = next;
    }
    values
}
fn literal_path(l: &Literal) -> Result<Vec<Step>> {
    let Literal::SingleQuotedString(p) = l else {
        return Err(PATH.into());
    };
    path(&Text(p.clone()))
}
pub(super) fn json_table(source: Cell, root: &Literal, cols: &[JsonTableColumn]) -> Result<Table> {
    let doc = parse(&source)?;
    let mut names = vec![];
    for c in cols {
        names.push(match c {
            JsonTableColumn::Named(n) => n.name.value.as_str(),
            JsonTableColumn::ForOrdinality(n) => n.value.as_str(),
            _ => return Err("nested JSON_TABLE columns unsupported".into()),
        });
    }
    let mut rows = vec![];
    for (i, entry) in extract(&doc, &literal_path(root)?).into_iter().enumerate() {
        let mut row = vec![];
        for col in cols {
            let JsonTableColumn::Named(n) = col else {
                row.push(Num(i as i64 + 1));
                continue;
            };
            require(
                n.on_empty.is_none() && n.on_error.is_none(),
                "unsupported JSON_TABLE handling",
            )?;
            let vals = extract(entry, &literal_path(&n.path)?);
            row.push(if n.exists {
                Num((!vals.is_empty()) as i64)
            } else if let Some(value) = vals.first().filter(|v| !v.is_null()) {
                let text = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_string);
                match &n.r#type {
                    t if numbers::bounds(t).is_some() => {
                        let (min, max) = numbers::bounds(t).unwrap();
                        Text(text).integer(min, max).unwrap_or(Null)
                    }
                    DataType::Char(_) | DataType::Varchar(_) | DataType::Text => Text(text),
                    DataType::JSON => Document(value.to_string()),
                    _ => return Err("unsupported JSON_TABLE column".into()),
                }
            } else {
                Null
            });
        }
        rows.push(row);
    }
    Ok(Table::virtual_table(&names, rows))
}
pub(super) fn merge_patch(v: &mut Value, patch: Value) {
    if let Value::Object(m) = patch {
        if !v.is_object() {
            *v = json!({})
        }
        for (k, p) in m {
            if p.is_null() {
                v.as_object_mut().unwrap().remove(&k);
            } else {
                merge_patch(&mut v[k], p)
            }
        }
    } else {
        *v = patch
    }
}

// MySQL exposes JSON as spaced text with object keys ordered by byte length,
// then lexicographically. This matters for text projections of JSON columns.
pub(super) fn mysql_text(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_unstable_by_key(|(key, _)| (key.len(), *key));
            let fields = entries
                .into_iter()
                .map(|(key, v)| format!("{}: {}", json!(key), mysql_text(v)))
                .collect::<Vec<_>>();
            format!("{{{}}}", fields.join(", "))
        }
        Value::Array(items) => {
            let items = items.iter().map(mysql_text).collect::<Vec<_>>();
            format!("[{}]", items.join(", "))
        }
        scalar => scalar.to_string(),
    }
}
