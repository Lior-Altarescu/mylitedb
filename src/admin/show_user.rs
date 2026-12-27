use super::*;

fn literal(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "''"))
}

fn account_name((user, host): &Account) -> String {
    format!(
        "`{}`@`{}`",
        user.replace('`', "``"),
        host.replace('`', "``")
    )
}

impl User {
    fn create_statement(&self, key: &Account) -> String {
        let mut parts = vec![format!(
            "CREATE USER {} IDENTIFIED WITH '{}'",
            account_name(key),
            self.plugin()
        )];
        // The fast-login verifier is not a MySQL authentication string.
        // Never expose it, including to a privileged caller.
        if self.verifier.is_some() {
            parts.push("AS <secret>".into());
        }
        if !self.defaults.is_empty() {
            parts.push(format!(
                "DEFAULT ROLE {}",
                self.defaults
                    .iter()
                    .map(account_name)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        parts.push("REQUIRE".into());
        match &self.transport {
            TransportPolicy::None => parts.push("NONE".into()),
            TransportPolicy::Ssl => parts.push("SSL".into()),
            TransportPolicy::X509 => parts.push("X509".into()),
            TransportPolicy::Specified(t) => {
                for (kind, value) in [
                    ("SUBJECT", &t.subject),
                    ("ISSUER", &t.issuer),
                    ("CIPHER", &t.cipher),
                ] {
                    if let Some(v) = value {
                        parts.push(format!("{kind} {}", literal(v)));
                    }
                }
            }
        }
        let mut with = false;
        for (kind, limit) in [
            ("MAX_QUERIES_PER_HOUR", self.max_questions),
            ("MAX_UPDATES_PER_HOUR", self.max_updates),
            ("MAX_CONNECTIONS_PER_HOUR", self.max_connections),
            ("MAX_USER_CONNECTIONS", self.max_user_connections),
        ] {
            if limit != 0 {
                if !with {
                    parts.push("WITH".into());
                    with = true;
                }
                parts.push(format!("{kind} {limit}"));
            }
        }
        parts.push("PASSWORD EXPIRE".into());
        if !self.password_expired {
            parts.push(match self.password_lifetime {
                None => "DEFAULT".into(),
                Some(0) => "NEVER".into(),
                Some(n) => format!("INTERVAL {n} DAY"),
            });
        }
        parts.push(
            if self.locked {
                "ACCOUNT LOCK"
            } else {
                "ACCOUNT UNLOCK"
            }
            .into(),
        );
        parts.push("PASSWORD HISTORY".into());
        parts.push(
            self.password_history
                .map_or_else(|| "DEFAULT".into(), |n| n.to_string()),
        );
        parts.push("PASSWORD REUSE INTERVAL".into());
        parts.push(
            self.password_reuse_interval
                .map_or_else(|| "DEFAULT".into(), |n| format!("{n} DAY")),
        );
        parts.push("PASSWORD REQUIRE CURRENT".into());
        match self.password_require_current {
            None => parts.push("DEFAULT".into()),
            Some(false) => parts.push("OPTIONAL".into()),
            Some(true) => {}
        }
        if self.failed_login_attempts != 0 {
            parts.push(format!(
                "FAILED_LOGIN_ATTEMPTS {}",
                self.failed_login_attempts
            ));
        }
        if self.password_lock_time != 0 {
            parts.push("PASSWORD_LOCK_TIME".into());
            parts.push(if self.password_lock_time < 0 {
                "UNBOUNDED".into()
            } else {
                self.password_lock_time.to_string()
            });
        }
        if let Some(metadata) = &self.metadata {
            parts.push(format!(
                "ATTRIBUTE {}",
                literal(&document::mysql_text(metadata))
            ));
        }
        parts.join(" ")
    }
}

impl Database {
    pub(crate) fn show_user_target(&self, tokens: &[Token]) -> Result<Account> {
        let key = if kw(tokens, 0) == "CURRENT_USER" {
            require(
                matches!(&tokens[1..], [] | [Token::LParen, Token::RParen]),
                INVALID,
            )?;
            self.server.principal()
        } else {
            let (key, tail) = account(tokens)?;
            require(tail.is_empty(), INVALID)?;
            key
        };
        Ok(key)
    }

    pub(super) fn show_create_user(&self, tokens: &[Token], arrays: bool) -> Result<Value> {
        let key = self.show_user_target(tokens)?;
        let caller = self.server.principal();
        if key != caller && !self.server.permits("SELECT", "mysql", "*") {
            return Err(format!(
                "1044 42000 Access denied for user {}@{} to database 'mysql'",
                literal(&caller.0),
                literal(&caller.1)
            ));
        }
        let state = self.server.state.borrow();
        let user = state.users.get(&key).ok_or_else(|| {
            format!(
                "1396 HY000 Operation SHOW CREATE USER failed for {}@{}",
                literal(&key.0),
                literal(&key.1)
            )
        })?;
        Ok(self.report(
            &[&format!("CREATE USER for {}@{}", key.0, key.1)],
            vec![vec![json!(user.create_statement(&key))]],
            arrays,
        ))
    }
}
