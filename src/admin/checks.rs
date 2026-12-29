// Dump tools save a setting into a user variable and change it in the
// same SET. Every right-hand side reads the pre-statement session.
use super::*;

pub(crate) fn target(lhs: &[Token]) -> Option<&'static str> {
    let key = match lhs {
        [k] => word(k),
        [scope, k] if matches!(word(scope).as_str(), "LOCAL" | "SESSION") => word(k),
        [scope, Token::Period, k] if matches!(word(scope).as_str(), "@@LOCAL" | "@@SESSION") => {
            word(k)
        }
        _ => return None,
    };
    match key.strip_prefix("@@").unwrap_or(&key) {
        "FOREIGN_KEY_CHECKS" => Some("foreign_key_checks"),
        "DEFAULT_STORAGE_ENGINE" => Some("default_storage_engine"),
        "SQL_QUOTE_SHOW_CREATE" => Some("sql_quote_show_create"),
        "INFORMATION_SCHEMA_STATS_EXPIRY" => Some("information_schema_stats_expiry"),
        "LOCK_WAIT_TIMEOUT" => Some("lock_wait_timeout"),
        "SQL_LOG_BIN" => Some("sql_log_bin"),
        "SQL_MODE" => Some("sql_mode"),
        "UNIQUE_CHECKS" => Some("unique_checks"),
        _ => None,
    }
}

pub(crate) fn handles(t: &[Token]) -> bool {
    t[1..].split(|v| *v == Token::Comma).any(|part| {
        part.iter()
            .position(|v| *v == Token::Eq)
            .is_some_and(|i| target(&part[..i]).is_some())
    })
}

impl Database {
    pub(crate) fn default_checks_disabled(&self, name: &str) -> bool {
        matches!(self.server.variable(name), Some(Num(0)))
    }

    fn text_setting(&self, name: &str, value: &Token) -> Result<Option<String>> {
        let key = word(value);
        if key == "DEFAULT" {
            return Ok(None);
        }
        let cell = if key.starts_with("@@") {
            self.checked_variable(&key)?
        } else if key.starts_with('@') {
            self.cache.user_value(&key.to_ascii_lowercase())?
        } else {
            return atom(value).map(Some);
        };
        match cell {
            Text(s) => Ok(Some(s)),
            _ => Err(format!("1231 42000 Invalid value for '{name}'")),
        }
    }

    pub(super) fn set_checks(&mut self, t: &[Token]) -> Result<Value> {
        let mut warnings = Vec::new();
        let mut expiry = self.stats_expiry;
        let mut timeout = self.metadata_lock_timeout;
        let mut unquoted = self.unquoted_show_create;
        let mut engine = self.default_storage_engine;
        let mut mode = None;
        let mut saved = vec![];
        let mut foreign = self.foreign_checks_disabled;
        let mut log_bin_disabled = self.log_bin_disabled;
        let mut unique = self.unique_checks_disabled;
        for part in t[1..].split(|v| *v == Token::Comma) {
            let eq = part.iter().position(|v| *v == Token::Eq).ok_or(INVALID)?;
            let lhs = &part[..eq];
            if matches!(lhs, [scope, key] if word(scope) == "GLOBAL" && word(key) == "SQL_LOG_BIN")
                || matches!(lhs, [scope, Token::Period, key] if word(scope) == "@@GLOBAL" && word(key) == "SQL_LOG_BIN")
            {
                return Err("1228 HY000 Variable 'sql_log_bin' is a SESSION variable and can't be used with SET GLOBAL".into());
            }
            let rhs = &part[eq + 1..];
            let qualified;
            let value = match rhs {
                [Token::Minus, Token::Number(n, _)]
                    if matches!(
                        target(lhs),
                        Some("information_schema_stats_expiry" | "lock_wait_timeout")
                    ) =>
                {
                    qualified = Token::Number(format!("-{n}"), false);
                    &qualified
                }
                [v] => v,
                [scope, Token::Period, key]
                    if matches!(word(scope).as_str(), "@@SESSION" | "@@LOCAL" | "@@GLOBAL") =>
                {
                    qualified = Token::make_keyword(&format!("{}.{}", word(scope), word(key)));
                    &qualified
                }
                _ => return Err(INVALID.into()),
            };
            if let Some(name) = target(lhs) {
                if name == "sql_log_bin" {
                    log_bin_disabled = !self.validate_sql_log_bin(value)?;
                    continue;
                }
                if name == "sql_quote_show_create" {
                    unquoted = !self.boolean_setting(name, value, true)?;
                    continue;
                }
                if matches!(
                    name,
                    "information_schema_stats_expiry" | "lock_wait_timeout"
                ) {
                    let (setting, minimum, default) = if name == "lock_wait_timeout" {
                        (&mut timeout, 1, self.default_metadata_lock_timeout())
                    } else {
                        (&mut expiry, 0, self.default_stats_expiry())
                    };
                    let key = word(value);
                    let bad = || format!("1232 42000 Incorrect argument type to variable '{name}'");
                    let n = match value {
                        _ if key == "DEFAULT" => i64::from(default),
                        Token::Number(n, _) => n.parse::<i64>().map_err(|_| bad())?,
                        _ if key.starts_with('@') => {
                            let cell = if key.starts_with("@@") {
                                self.checked_variable(&key)?
                            } else {
                                self.cache.user_value(&key.to_ascii_lowercase())?
                            };
                            let Num(n) = cell else { return Err(bad()) };
                            n
                        }
                        _ => return Err(bad()),
                    };
                    if !(minimum..=31536000).contains(&n) {
                        warnings.push((1292, format!("Truncated incorrect {name} value: '{n}'")));
                    }
                    *setting = n.clamp(minimum, 31536000) as u32;
                    continue;
                }
                if name == "sql_mode" {
                    mode = Some(match self.text_setting(name, value)? {
                        None => None,
                        Some(s) => Self::validate_mode(&s)?,
                    });
                    continue;
                }
                if name == "default_storage_engine" {
                    engine = match self.text_setting(name, value)? {
                        None => None,
                        Some(s) if s.eq_ignore_ascii_case("InnoDB") => None,
                        Some(s) if s.eq_ignore_ascii_case("MyISAM") => Some("MyISAM"),
                        Some(s) if s.eq_ignore_ascii_case("MEMORY") => Some("MEMORY"),
                        Some(s) => return Err(format!("1286 42000 Unknown storage engine '{s}'")),
                    };
                    continue;
                }
                // Explicit DEFAULT uses the inverse of the global bit on
                // all tested releases. Fresh connections inherit it directly.
                let disabled =
                    !self.boolean_setting(name, value, self.default_checks_disabled(name))?;
                if name == "foreign_key_checks" {
                    foreign = disabled
                } else {
                    unique = disabled
                }
            } else {
                let [var] = lhs else {
                    return Err(INVALID.into());
                };
                let name = word(var).to_ascii_lowercase();
                require(!name.is_empty(), INVALID)?;
                require(
                    name.starts_with('@') && !name.starts_with("@@"),
                    "1193 HY000 Unknown system variable",
                )?;
                let cell = match value {
                    Token::Word(_) if word(value).starts_with("@@") => {
                        self.checked_variable(&word(value))?
                    }
                    Token::Word(_) if word(value).starts_with('@') => {
                        self.cache.user_value(&word(value).to_ascii_lowercase())?
                    }
                    Token::Number(n, _) => Num(n.parse().map_err(|_| INVALID)?),
                    Token::SingleQuotedString(s) | Token::DoubleQuotedString(s) => Text(s.clone()),
                    _ => return Err(INVALID.into()),
                };
                saved.push((name, cell.json()));
            }
        }
        for (name, v) in saved {
            self.cache.set_user_value(name, v)
        }
        self.log_bin_disabled = log_bin_disabled;
        self.stats_expiry = expiry;
        self.metadata_lock_timeout = timeout;
        self.unquoted_show_create = unquoted;
        self.default_storage_engine = engine;
        if let Some(mode) = mode {
            self.apply_mode(mode);
        }
        self.foreign_checks_disabled = foreign;
        self.unique_checks_disabled = unique;
        self.warnings = warnings;
        self.has_error = false;
        Ok(json!({"affectedRows":0}))
    }
}
