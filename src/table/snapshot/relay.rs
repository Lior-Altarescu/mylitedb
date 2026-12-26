// Persist the effects of metadata transactions, not commands to execute on
// restart. Match each changed object against its expected previous state.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

const FIELDS: [&str; 7] = [
    "schemas", "defaults", "tables", "views", "programs", "events", "users",
];
const BAD: &str = "Invalid relay metadata";
const CONFLICT: &str = "Relay metadata conflicts with local changes";

fn key(field: &str, item: &Value) -> String {
    match field {
        "schemas" => item.to_string(),
        "defaults" => item[0].to_string(),
        "users" => item["account"].to_string(),
        "programs" => json!([item["kind"], item["key"]]).to_string(),
        _ => item["key"].to_string(),
    }
}

fn objects(image: &Value, field: &str) -> Result<BTreeMap<String, Value>> {
    let items = if field == "users" {
        &image["accounts"]["users"]
    } else {
        &image[field]
    };
    Ok(items
        .as_array()
        .ok_or(BAD)?
        .iter()
        .map(|item| (key(field, item), item.clone()))
        .collect())
}

fn fingerprint(item: Option<&Value>) -> Value {
    item.map_or(Value::Null, |v| {
        json!(format!("{:x}", Sha256::digest(v.to_string().as_bytes())))
    })
}

impl Database {
    pub fn relay_metadata(&self, base: &Self) -> Result<Value> {
        let before = base.data_image()?;
        let after = self.data_image()?;
        let mut changes = json!({});
        for field in FIELDS {
            let old = objects(&before, field)?;
            let new = objects(&after, field)?;
            for name in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
                if old.get(name) != new.get(name) {
                    changes[field][name] = json!([fingerprint(old.get(name)), new.get(name)]);
                }
            }
        }
        Ok(changes)
    }

    // Only skip a whole table-only event. Mixed changes still need the
    // normal projection and conflict checks, including multi-table renames.
    pub fn excludes_relay_tables(
        changes: &Value,
        accepts: impl Fn(&str, &str) -> bool,
    ) -> Result<bool> {
        let fields = changes.as_object().ok_or(BAD)?;
        if fields.len() != 1 || !fields.contains_key("tables") {
            return Ok(false);
        }
        let tables = fields["tables"].as_object().ok_or(BAD)?;
        for name in tables.keys() {
            let key: String = serde_json::from_str(name).map_err(|_| BAD)?;
            let (db, table) = schema::parts(&key);
            if accepts(db, table) {
                return Ok(false);
            }
        }
        Ok(!tables.is_empty())
    }

    // Advance the GTID without re-logging rows from the preceding event.
    pub fn empty_relay_commit(&self) -> Self {
        let mut out = self.fork();
        out.row_log = Default::default();
        out
    }

    pub fn replay_metadata(&self, changes: &Value) -> Result<Self> {
        let mut image = self.data_image()?;
        for (field, patch) in changes.as_object().ok_or(BAD)? {
            require(FIELDS.contains(&field.as_str()), BAD)?;
            let mut current = objects(&image, field)?;
            for (name, pair) in patch.as_object().ok_or(BAD)? {
                require(pair.as_array().is_some_and(|p| p.len() == 2), BAD)?;
                require(fingerprint(current.get(name)) == pair[0], CONFLICT)?;
                if pair[1].is_null() {
                    current.remove(name);
                } else {
                    require(key(field, &pair[1]) == *name, BAD)?;
                    current.insert(name.clone(), pair[1].clone());
                }
            }
            let items = Value::Array(current.into_values().collect());
            if field == "users" {
                image["accounts"]["users"] = items;
            } else {
                image[field] = items;
            }
        }
        // Restore into an isolated draft. Preserve shared definitions for
        // unaffected objects so row logging and channel filters see no DDL
        // for those objects.
        let mut draft = Self {
            version: self.version,
            server: self.server.fork(),
            ..Self::new()
        };
        draft.restore_data(&image)?;
        let mut out = self.empty_relay_commit();
        if changes.get("users").is_some() {
            draft.server.mark_accounts_replayed();
            out.server = draft.server;
        }
        if changes.get("schemas").is_some() {
            out.schemas = draft.schemas;
        }
        if changes.get("defaults").is_some() {
            out.schema_defaults = draft.schema_defaults;
        }
        if changes.get("views").is_some() {
            out.views = draft.views;
        }
        if changes.get("events").is_some() {
            out.events = draft.events;
        }
        if changes.get("programs").is_some() {
            out.routines = draft.routines;
            out.procedures = draft.procedures;
            out.triggers = draft.triggers;
        }
        if let Some(tables) = changes["tables"].as_object() {
            for name in tables.keys() {
                let name: String = serde_json::from_str(name).map_err(|_| BAD)?;
                if let Some(table) = draft.tables.get(&name) {
                    out.tables.insert_mut(name, table.clone());
                } else {
                    out.tables.remove_mut(&name);
                }
            }
        }
        Ok(out)
    }
}
