use super::*;

// Only reset configurable defaults. Node identity, replication state and
// GTID history have their own lifetimes.
pub(super) fn defaults() -> BTreeMap<String, Cell> {
    let mut vars = BTreeMap::new();
    vars.insert("log_output".into(), Text("TABLE".into()));
    vars.insert("event_scheduler".into(), Text("OFF".into()));
    vars.insert("character_set_server".into(), Text("utf8mb4".into()));
    vars.insert("collation_server".into(), Text(collation::DEFAULT.into()));
    vars.insert("innodb_max_dirty_pages_pct".into(), Cell::Real(90.into()));
    for (name, value) in [
        ("read_only", 0),
        ("general_log", 0),
        ("local_infile", 0),
        ("log_bin_trust_function_creators", 0),
        ("automatic_sp_privileges", 1),
        ("super_read_only", 0),
        ("sync_binlog", 1),
        ("binlog_expire_logs_seconds", 2592000),
        ("information_schema_stats_expiry", 86400),
        ("lock_wait_timeout", 31536000),
        ("replica_net_timeout", 60),
        ("replica_parallel_workers", 4),
        ("slave_parallel_workers", 4),
        ("max_connections", 151),
        ("max_user_connections", 0),
        ("default_password_lifetime", 0),
        ("password_require_current", 0),
        ("password_history", 0),
        ("password_reuse_interval", 0),
        ("disconnect_on_expired_password", 1),
        ("default_week_format", 0),
        ("max_execution_time", 0),
        ("group_concat_max_len", 1024),
        ("foreign_key_checks", 1),
        ("unique_checks", 1),
        ("innodb_lock_wait_timeout", 50),
        ("innodb_flush_log_at_trx_commit", 1),
    ] {
        vars.insert(name.into(), Num(value));
    }
    vars.insert("time_zone".into(), Text("SYSTEM".into()));
    vars
}

// Both system variable names refer to one server setting. MySQL also
// exposes both rows through variables_info and persisted_variables.
pub(super) fn worker_alias(key: &str) -> Option<&'static str> {
    match key {
        "replica_parallel_workers" => Some("slave_parallel_workers"),
        "slave_parallel_workers" => Some("replica_parallel_workers"),
        _ => None,
    }
}

impl State {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn password_lifetime(&self) -> u16 {
        match self.vars.get("default_password_lifetime") {
            Some(Num(days)) => u16::try_from(*days).unwrap_or_default(),
            _ => 0,
        }
    }

    fn apply_global(&mut self, key: String, value: Cell, source: &'static str) {
        if key == "super_read_only" && value == Num(1) {
            self.vars.insert("read_only".into(), Num(1));
        }
        if key == "read_only" && value == Num(0) {
            self.vars.insert("super_read_only".into(), Num(0));
        }
        if key == "character_set_server" {
            if let Text(charset) = &value {
                self.vars.insert(
                    "collation_server".into(),
                    Text(schema::server_collation(charset).into()),
                );
                self.variable_sources
                    .insert("collation_server".into(), source);
            }
        }
        if let Some(alias) = worker_alias(&key) {
            self.vars.insert(alias.into(), value.clone());
            self.variable_sources.insert(alias.into(), source);
        }
        self.variable_sources.insert(key.clone(), source);
        self.vars.insert(key, value);
    }

    pub(super) fn set_runtime(&mut self, key: String, value: Cell) {
        self.apply_global(key, value, "DYNAMIC");
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Database {
    pub fn configure_general_log(&mut self, enabled: bool) {
        let mut state = self.server.state.borrow_mut();
        state.startup_general_log = enabled;
        state.apply_global("general_log".into(), Num(enabled.into()), "COMMAND_LINE");
    }

    pub fn configure_expired_disconnect(&mut self, enabled: bool) {
        let mut state = self.server.state.borrow_mut();
        state.startup_disconnect = Some(enabled);
        state.apply_global(
            "disconnect_on_expired_password".into(),
            Num(enabled.into()),
            "COMMAND_LINE",
        );
    }

    pub fn restart_globals(&mut self) {
        let mut state = self.server.state.borrow_mut();
        state.variable_sources.clear();
        state.usage.clear();
        state.failed_logins.clear();
        if let Some(group) = state.group.as_mut() {
            group.reset_runtime();
            state.group_defaults(self.version);
        }
        state.vars.extend(defaults());
        state.general_log = Default::default();
        if state.startup_general_log {
            state.apply_global("general_log".into(), Num(1), "COMMAND_LINE");
        }
        // Persisted settings take precedence over explicit startup options.
        if let Some(enabled) = state.startup_disconnect {
            state.apply_global(
                "disconnect_on_expired_password".into(),
                Num(enabled.into()),
                "COMMAND_LINE",
            );
        }
        if state.replica_default {
            for key in ["read_only", "super_read_only"] {
                state.vars.insert(key.into(), Num(1));
            }
        }
        // These records were checked at SET time except PERSIST_ONLY time_zone,
        // which MySQL allows to contain an unavailable name. Retain that record
        // for inspection and leave the runtime default in place.
        for (key, stored) in state.persisted.clone() {
            if key.starts_with("group_replication_") {
                continue;
            }
            let value = match key.as_str() {
                "time_zone" => match temporal::session_zone(&stored) {
                    Ok(zone) => Text(zone),
                    Err(_) => continue,
                },
                "event_scheduler" | "character_set_server" => Text(stored),
                "innodb_max_dirty_pages_pct" => match stored.parse() {
                    Ok(n) => Cell::Real(n),
                    Err(_) => continue,
                },
                // Legacy storage-engine startup hint, not a modeled variable.
                "innodb_log_file_size" => continue,
                _ => match stored.as_str() {
                    "OFF" => Num(0),
                    "ON" => Num(1),
                    _ => match stored.parse() {
                        Ok(n) => Num(n),
                        Err(_) => continue,
                    },
                },
            };
            state.apply_global(key, value, "PERSISTED");
        }
        drop(state);
        self.reset();
    }
}

impl State {
    pub(super) fn persist(
        &mut self,
        change: impl FnOnce(&mut BTreeMap<String, String>),
    ) -> Result<()> {
        let mut next = self.persisted.clone();
        change(&mut next);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(store) = &self.store {
            store
                .save(&next)
                .map_err(|_| "1105 HY000 Failed to persist global variables")?;
        }
        self.persisted = next;
        Ok(())
    }
}
pub(super) fn bounds(key: &str, only: bool) -> Option<(i64, i64)> {
    let max = match key {
        "read_only"
        | "super_read_only"
        | "general_log"
        | "local_infile"
        | "password_require_current"
        | "automatic_sp_privileges"
        | "log_bin_trust_function_creators"
        | "foreign_key_checks"
        | "unique_checks" => 1,
        "password_history" | "password_reuse_interval" => u32::MAX as i64,
        "default_password_lifetime" => u16::MAX as i64,
        "disconnect_on_expired_password" if only => 1,
        "sync_binlog" | "binlog_expire_logs_seconds" => u32::MAX as i64,
        "information_schema_stats_expiry" => 31536000,
        "lock_wait_timeout" => return Some((1, 31536000)),
        "replica_net_timeout" => 31536000,
        "replica_parallel_workers" | "slave_parallel_workers" => 1024,
        "innodb_flush_log_at_trx_commit" => 2,
        "max_connections" | "max_user_connections" => 100000,
        "innodb_lock_wait_timeout" => 1073741824,
        "default_week_format" => 7,
        "group_concat_max_len" => return Some((4, u32::MAX as i64)),
        "max_execution_time" => u32::MAX as i64,
        "innodb_log_file_size" if only => i64::MAX,
        _ => return None,
    };
    let min = i64::from(matches!(
        key,
        "max_connections"
            | "innodb_lock_wait_timeout"
            | "innodb_log_file_size"
            | "replica_net_timeout"
    ));
    Some((min, max))
}
