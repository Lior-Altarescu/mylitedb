use super::*;

// Only session-scoped variables belong here. Keep copied display values on
// the activity, never a database clone that would retain locks or GTID claims.
const SESSION_KEYS: &[&str] = &[
    "autocommit",
    "character_set_client",
    "character_set_connection",
    "character_set_results",
    "character_set_server",
    "collation_connection",
    "collation_server",
    "default_storage_engine",
    "foreign_key_checks",
    "gtid_next",
    "innodb_lock_wait_timeout",
    "lock_wait_timeout",
    "interactive_timeout",
    "auto_increment_increment",
    "net_write_timeout",
    "max_allowed_packet",
    "default_week_format",
    "max_execution_time",
    "information_schema_stats_expiry",
    "group_concat_max_len",
    "max_user_connections",
    "sql_log_bin",
    "sql_quote_show_create",
    "sql_mode",
    "time_zone",
    "transaction_isolation",
    "transaction_read_only",
    "unique_checks",
    "wait_timeout",
];

impl Database {
    pub(crate) fn refresh_thread_settings(&self) {
        let values = SESSION_KEYS
            .iter()
            .filter_map(|&key| {
                self.variable(key)
                    .map(|value| (key, Self::variable_text(key, value)))
            })
            .collect();
        self.server.activity.borrow_mut().settings = values;
    }

    pub(crate) fn refresh_thread_diagnostics(&self) {
        let mut a = self.server.activity.borrow_mut();
        a.errors = u16::from(self.has_error);
        a.warnings = self.warning_count();
        a.owned = self.owned_gtids(false);
    }

    pub(crate) fn thread_ids(&self) -> BTreeSet<i64> {
        self.server
            .state
            .borrow()
            .sessions
            .iter()
            .filter_map(Weak::upgrade)
            .map(|a| i64::from(a.borrow().id))
            .collect()
    }
}

impl State {
    pub(super) fn thread_rows(&self, status: bool) -> Vec<Row> {
        let mut rows = Vec::new();
        for session in self.sessions.iter().filter_map(Weak::upgrade) {
            let a = session.borrow();
            let mut push = |key: &str, value: String| {
                rows.push(vec![Num(a.id.into()), Text(key.into()), Text(value)])
            };
            if status {
                push("Questions", a.questions.to_string());
                push("Ssl_cipher", a.tls_cipher.clone());
                push("Ssl_version", a.tls_version.clone());
            } else {
                for (key, value) in &a.settings {
                    push(key, value.clone());
                }
                push("gtid_owned", a.owned.clone());
                push("error_count", a.errors.to_string());
                push("warning_count", a.warnings.to_string());
            }
        }
        rows
    }
}

#[derive(Default)]
pub(super) struct Summary {
    count: i64,
    errors: i64,
    sent: i64,
    affected: i64,
}

const EVENTS: &[&str] = &["select", "insert", "update", "delete", "commit", "rollback"];

pub(crate) fn statement_event(command: &program::Command) -> Option<(&'static str, &'static str)> {
    use Statement::*;
    let program::Command::Sql(stmt, _) = command else {
        return None;
    };
    Some(match stmt {
        Query(_) => ("select", "Com_select"),
        Insert(_) => ("insert", "Com_insert"),
        Update { .. } => ("update", "Com_update"),
        Delete(_) => ("delete", "Com_delete"),
        Commit { .. } => ("commit", "Com_commit"),
        Rollback { .. } => ("rollback", "Com_rollback"),
        _ => return None,
    })
}

impl Database {
    pub(crate) fn record_statement(&self, event: &'static str, result: &Result<Value>) {
        // A blocked command can be retried by the wire scheduler.
        if result.as_ref().is_err_and(|e| {
            e == crate::SLEEP_PENDING
                || e == crate::INSERT_SLEEP_PENDING
                || e == gtid::PENDING
                || e == gtid::CLAIM_PENDING
                || (e.starts_with("1205 ") && (!self.blockers.is_empty() || self.global_blocker().is_some()))
        }) {
            return;
        }
        let mut activity = self.server.activity.borrow_mut();
        if activity.id == 0 {
            return;
        }
        let mut state = self.server.state.borrow_mut();
        for totals in [&mut activity.statements, &mut state.statements] {
            let summary = totals.entry(event).or_default();
            summary.count += 1;
            match result {
                Ok(v) => {
                    summary.sent += v
                        .get("rows")
                        .and_then(Value::as_array)
                        .map_or(0, |rows| rows.len() as i64);
                    summary.affected += v.get("affectedRows").and_then(Value::as_i64).unwrap_or(0);
                }
                Err(_) => summary.errors += 1,
            }
        }
    }
}

impl State {
    pub(super) fn statement_rows(&self, per_thread: bool) -> (&'static [&'static str], Vec<Row>) {
        const COLUMNS: &[&str] = &[
            "THREAD_ID",
            "EVENT_NAME",
            "COUNT_STAR",
            "SUM_ERRORS",
            "SUM_ROWS_AFFECTED",
            "SUM_ROWS_SENT",
        ];
        let mut rows = vec![];
        let mut append = |id: Option<u32>, totals: &BTreeMap<&'static str, Summary>| {
            let empty = Summary::default();
            for &event in EVENTS {
                let summary = totals.get(event).unwrap_or(&empty);
                let mut row = Vec::with_capacity(COLUMNS.len());
                if let Some(id) = id {
                    row.push(Num(id.into()));
                }
                row.extend([
                    Text(format!("statement/sql/{event}")),
                    Num(summary.count),
                    Num(summary.errors),
                    Num(summary.affected),
                    Num(summary.sent),
                ]);
                rows.push(row);
            }
        };
        if per_thread {
            for session in self.sessions.iter().filter_map(Weak::upgrade) {
                let a = session.borrow();
                append(Some(a.id), &a.statements);
            }
            (COLUMNS, rows)
        } else {
            append(None, &self.statements);
            (&COLUMNS[1..], rows)
        }
    }
}
