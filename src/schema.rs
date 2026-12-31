use super::*;
pub(super) const DEFAULT: &str = "ddl_test";
// Two NULs distinguish private keys from the single NUL used for hidden
// fields and incoming row aliases during ON DUPLICATE KEY UPDATE.
pub(super) const PRIVATE: &str = "\0\0";
// NUL is forbidden in MySQL identifiers. Keep legacy keys for the default schema.
pub(super) fn parts(key: &str) -> (&str, &str) {
    // An empty schema prefix is reserved for private session tables.
    let key = key.strip_prefix(PRIVATE).unwrap_or(key);
    key.split_once('\0').unwrap_or((DEFAULT, key))
}
pub(super) fn key(schema: &str, table: &str) -> String {
    if schema == DEFAULT {
        table.into()
    } else {
        format!("{schema}\0{table}")
    }
}
pub(super) fn parent(schema: &str, name: &ObjectName) -> Result<String> {
    let local = table_name(name)?;
    Ok(key(
        if name.0.len() == 2 {
            &name.0[0].as_ident().expect("MySQL identifier").value
        } else {
            schema
        },
        &local.value,
    ))
}
pub(crate) fn server_charset(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "utf8mb4" => Some("utf8mb4"),
        "utf8" | "utf8mb3" => Some("utf8mb3"),
        "ascii" => Some("ascii"),
        "latin1" => Some("latin1"),
        _ => None,
    }
}

pub(crate) fn server_collation(charset: &str) -> &'static str {
    match charset {
        "utf8mb3" => "utf8mb3_general_ci",
        "ascii" => "ascii_general_ci",
        "latin1" => "latin1_swedish_ci",
        _ => collation::DEFAULT,
    }
}

impl Database {
    pub(super) fn schema_defaults(&self, name: &str) -> (String, String) {
        self.schema_defaults
            .get(name)
            .cloned()
            .unwrap_or_else(|| ("utf8mb4".into(), collation::DEFAULT.into()))
    }
    pub(super) fn define_schema(
        &mut self,
        n: &ObjectName,
        optional: bool,
        options: &syntax::Options,
    ) -> Result<Value> {
        let name = &single(n)?.value;
        require(
            !name.is_empty() && !name.contains('\0') && name.chars().count() <= 64,
            "1102 42000 Incorrect database name",
        )?;
        let exists = name == DEFAULT || self.schemas.contains(name);
        if options.schema_alter {
            require(exists, "1049 42000 Unknown database")?;
        } else if exists || name == "information_schema" {
            if !optional {
                return Err(format!(
                    "1007 HY000 Can't create database '{name}'; database exists"
                ));
            }
            return Ok(json!({"affectedRows":1}));
        }
        // Validate both options before publishing either the schema or its defaults.
        if options.schema_charset.is_some() || options.schema_collation.is_some() {
            let collation = options
                .schema_collation
                .as_deref()
                .map(str::to_ascii_lowercase);
            let explicit = match collation.as_deref() {
                Some(c @ ("latin1_swedish_ci" | "ascii_general_ci" | "utf8mb3_general_ci")) => {
                    Some(c)
                }
                Some(c) => Some(collation::resolve(c)?),
                None => None,
            };
            let charset = options
                .schema_charset
                .as_deref()
                .or_else(|| explicit.and_then(|c| c.split_once('_').map(|(cs, _)| cs)))
                .unwrap_or("utf8mb4")
                .to_ascii_lowercase();
            let default = server_collation(
                server_charset(&charset)
                    .ok_or_else(|| format!("1115 42000 Unknown character set: '{charset}'"))?,
            );
            let canonical = explicit.unwrap_or(default);
            require(
                canonical.split('_').next() == default.split('_').next(),
                "1253 42000 COLLATION is not valid for CHARACTER SET",
            )?;
            self.schema_defaults
                .insert_mut(name.clone(), (charset, canonical.into()));
        }
        if options.schema_alter {
            return Ok(json!({"affectedRows":0}));
        }
        if options.schema_charset.is_none()
            && options.schema_collation.is_none()
            && !self.server_charset.is_empty()
            && self.server_charset != "utf8mb4"
        {
            self.schema_defaults.insert_mut(
                name.clone(),
                (
                    self.server_charset.into(),
                    server_collation(self.server_charset).into(),
                ),
            );
        }
        self.schemas.insert_mut(name.clone());
        Ok(json!({"affectedRows":1}))
    }
    pub(super) fn schema(&self) -> &str {
        self.selected.as_deref().unwrap_or(DEFAULT)
    }
    pub(super) fn table_key(&self, n: &ObjectName) -> Result<String> {
        self.resolve_table_key(n, false)
    }
    pub(super) fn resolve_read_table(&self, f: &TableFactor) -> Result<(String, String)> {
        let (key, alias) = self.resolve_table(f)?;
        // Keep grants and private tables exact. Administrative tooling sometimes
        // normalizes names to uppercase before looking up a permanent table.
        if self.tables.contains_key(&key) || self.views.contains_key(&key) || !self.is_admin() {
            return Ok((key, alias));
        }
        let (db, table) = parts(&key);
        let mut matches = self.tables.iter().filter(|(candidate, _)| {
            let (schema, name) = parts(candidate);
            !candidate.starts_with(PRIVATE) && schema == db && name.eq_ignore_ascii_case(table)
        });
        if let Some((canonical, _)) = matches.next() {
            if matches.next().is_none() {
                self.check_table_lock(canonical, false)?;
                return Ok((canonical.clone(), alias));
            }
        }
        Ok((key, alias))
    }
    pub(super) fn resolve_table_key(
        &self,
        n: &ObjectName,
        allow_missing_schema: bool,
    ) -> Result<String> {
        let name = table_name(n)?;
        let schema = if n.0.len() == 2 {
            &n.0[0].as_ident().expect("MySQL identifier").value
        } else {
            self.schema()
        };
        require(!schema.is_empty(), "1046 3D000 No database selected")?;
        require(
            schema == DEFAULT
                || self.schemas.contains(schema)
                || (allow_missing_schema && !schema.contains('\0') && schema.chars().count() <= 64),
            "1049 42000 Unknown database",
        )?;
        require(
            !name.value.contains('\0'),
            "1103 42000 Incorrect table name",
        )?;
        let key = key(schema, &name.value);
        if !self.temporary.is_empty() {
            let private = format!("{PRIVATE}{key}");
            if self.temporary.contains(&private) {
                return Ok(private);
            }
        }
        Ok(key)
    }
    // Resolve only the actual DDL target. A private table mentioned by a
    // permanent view or a CREATE ... LIKE is not itself the target.
    pub(super) fn temporary_change(&self, stmt: &Statement) -> bool {
        if self.temporary.is_empty() {
            return false;
        }
        let name = match stmt {
            Statement::AlterTable(sqlparser::ast::AlterTable { name, .. }) => name,
            Statement::CreateIndex(i) => &i.table_name,
            Statement::Truncate(sqlparser::ast::Truncate { table_names, .. })
                if table_names.len() == 1 =>
            {
                &table_names[0].name
            }
            _ => return false,
        };
        self.table_key(name)
            .is_ok_and(|k| self.temporary.contains(&k))
    }

    pub(super) fn private_rows_only(&self, stmt: &Statement) -> bool {
        use std::ops::ControlFlow;
        if self.temporary.is_empty()
            || !matches!(
                stmt,
                Statement::Insert(_)
                    | Statement::Update(_)
                    | Statement::Delete(_)
                    | Statement::Query(_)
            )
        {
            return false;
        }
        let mut seen = false;
        let result = visit_relations(stmt, |name| {
            seen = true;
            if self
                .table_key(name)
                .is_ok_and(|k| self.temporary.contains(&k))
            {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            }
        });
        seen && result.is_continue()
    }

    pub(super) fn resolve_table(&self, f: &TableFactor) -> Result<(String, String)> {
        let (_, alias) = relation(f)?;
        let TableFactor::Table { name, .. } = f else {
            return Err("expected table".into());
        };
        Ok((self.table_key(name)?, alias))
    }
    pub fn use_schema(&mut self, name: &str) -> Result<()> {
        if name.eq_ignore_ascii_case("information_schema") {
            self.server.select_scope_schema(name);
            self.catalog = Some("information_schema".into());
            return Ok(());
        }
        require(
            name == DEFAULT || self.schemas.contains(name),
            "1049 42000 Unknown database",
        )?;
        self.server.select_scope_schema(name);
        self.selected = Some(name.into());
        self.catalog = None;
        Ok(())
    }
    pub(super) fn drop_schema(&mut self, n: &ObjectName, optional: bool) -> Result<Value> {
        let name = &single(n)?.value;
        require(
            name != DEFAULT && name != "information_schema",
            "1044 42000 Reserved database",
        )?;
        if !self.schemas.contains(name) {
            require(optional, "1008 HY000 Database doesn't exist")?;
        }
        self.check_drop_schema(name)?;
        self.schemas.remove_mut(name);
        self.schema_defaults.remove_mut(name);
        for (key, _) in self.procedures.clone().iter() {
            if parts(key).0 == name {
                self.procedures.remove_mut(key);
            }
        }
        for (key, _) in self.events.clone().iter() {
            if parts(key).0 == name {
                self.events.remove_mut(key);
            }
        }
        for (key, _) in self.triggers.clone().iter() {
            if parts(key).0 == name {
                self.triggers.remove_mut(key);
            }
        }
        for (key, _) in self.routines.clone().iter() {
            if parts(key).0 == name {
                self.routines.remove_mut(key);
            }
        }
        let mut count = 0;
        for (key, _) in self.views.clone().iter() {
            if parts(key).0 == name {
                self.views.remove_mut(key);
                count += 1;
            }
        }

        for (k, _) in self.tables.clone().iter() {
            if parts(k).0 == name {
                self.tables.remove_mut(k);
                self.temporary.remove_mut(k);
                count += 1;
            }
        }
        if self.schema() == name {
            self.selected = Some(String::new());
        }
        Ok(json!({"affectedRows":count}))
    }
}
