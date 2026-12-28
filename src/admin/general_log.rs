use super::*;
use std::collections::VecDeque;

pub(crate) const COLUMNS: &[&str] = &[
    "event_time",
    "user_host",
    "thread_id",
    "server_id",
    "command_type",
    "argument",
];

#[derive(Default)]
pub(super) struct GeneralLog {
    pub(super) rows: VecDeque<Row>,
    #[cfg(not(target_arch = "wasm32"))]
    last_micros: i64,
}

#[cfg(not(target_arch = "wasm32"))]
impl Database {
    // Only the launcher may enable SQL text. SET GLOBAL controls capture alone.
    pub fn configure_log_query_text(&self, enabled: bool) {
        self.server.state.borrow_mut().log_query_text = enabled;
    }

    pub(crate) fn clear_general_log(&self) -> Result<()> {
        require(
            self.server.permits("DROP", "mysql", "general_log"),
            "1142 42000 DROP command denied for general_log",
        )?;
        self.server.state.borrow_mut().general_log = GeneralLog::default();
        Ok(())
    }

    // Take one timestamp on receipt, before execution. Keep ordering deterministic
    // for clients issuing several statements within the same clock tick.
    pub fn log_received(&self, command: &str, sql: &str) {
        use std::time::{SystemTime, UNIX_EPOCH};
        let mut state = self.server.state.borrow_mut();
        if state.vars.get("general_log") != Some(&Num(1))
            || !matches!(state.vars.get("log_output"), Some(Text(mode)) if mode == "TABLE")
        {
            return;
        }
        let server_id = state.vars.get("server_id").cloned().unwrap_or(Num(1));
        let argument = if state.log_query_text {
            Self::general_log_argument(sql)
        } else {
            "[redacted]"
        };
        let log = &mut state.general_log;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros() as i64;
        log.last_micros = now.max(log.last_micros + 1);
        let Some(time) = crate::temporal::from_micros(log.last_micros) else {
            return;
        };
        let activity = self.server.activity.borrow();
        let user = activity
            .account
            .as_ref()
            .map_or("root", |(name, _)| name.as_str());
        if log.rows.len() == 1024 {
            log.rows.pop_front();
        }
        log.rows.push_back(vec![
            Text(crate::temporal::sql_datetime(time, 6)),
            Text(format!("{user}[{user}] @ localhost [127.0.0.1]")),
            Num(self.session_id.into()),
            server_id,
            Text(command.into()),
            Text(argument.into()),
        ]);
    }

    // Never retain an authentication statement or binary protocol parameter data.
    pub fn general_log_argument(sql: &str) -> &str {
        if sql.len() > 16384 {
            return "[statement too large]";
        }
        let upper = sql.to_ascii_uppercase();
        if [
            "IDENTIFIED",
            "PASSWORD",
            "AUTHENTICATION_STRING",
            "SECRET",
            "TOKEN",
            "API_KEY",
            "APIKEY",
            "AUTHORIZATION",
            "BEARER ",
            "://",
            "PRIVATE KEY",
        ]
        .iter()
        .any(|marker| upper.contains(marker))
        {
            return "[redacted]";
        }
        sql
    }
}
