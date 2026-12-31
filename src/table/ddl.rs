use super::*;
use std::collections::{BTreeMap, BTreeSet};
use ReferentialAction as Action;

pub(super) fn precision(spec: ExactNumberInfo) -> Result<(u32, u32)> {
    let (p, s) = match spec {
        ExactNumberInfo::None | ExactNumberInfo::Precision(0) => (10, 0),
        ExactNumberInfo::Precision(p) => (p, 0),
        ExactNumberInfo::PrecisionAndScale(p, s) => (p, s),
    };
    require(
        p > 0 && p <= 65 && s >= 0 && s as u64 <= p && s <= 30,
        "invalid or unsupported decimal precision",
    )?;
    Ok((p as u32, s as u32))
}

#[derive(PartialEq)]
struct Foreign {
    name: Option<Ident>,
    fields: Vec<usize>,
    parent: ObjectName,
    targets: Vec<Ident>,
    delete: Option<Action>,
    update: Option<Action>,
}
#[derive(Default)]
pub(super) struct Rules {
    pub updates: BTreeMap<usize, Term>,
    pub defaults: BTreeMap<usize, Term>,
    pub generated: BTreeMap<usize, Term>,
    pub checks: Vec<(String, Term)>,
    foreign: Vec<Foreign>,
}
fn reject_uuid_generator(expr: &Expr, name: &Ident, generated: bool) -> Result<()> {
    use std::ops::ControlFlow;
    if let ControlFlow::Break(func) = visit_expressions(expr, |part| {
        if let Expr::Function(f) = part {
            let func = f.name.to_string().to_ascii_lowercase();
            if matches!(func.as_str(), "uuid" | "uuid_short") {
                return ControlFlow::Break(func);
            }
        }
        ControlFlow::Continue(())
    }) {
        return Err(if generated {
            format!("3763 HY000 Expression of generated column '{}' contains a disallowed function: {func}.", name.value)
        } else {
            format!("3814 HY000 An expression of a check constraint '{}' contains disallowed function: {func}.", name.value)
        });
    }
    Ok(())
}

impl Rules {
    pub fn bind(t: &Table) -> Result<Self> {
        let mut rules = Self::default();
        let c = t.definition.as_ref().unwrap();
        let scope = t.scope("");
        let bind = |e: &Expr| Term::bind(e, &scope, &mut [].iter());
        let mut names = BTreeSet::new();
        let mut stored = BTreeSet::new();
        let mut virtuals = BTreeSet::new();
        for (i, d) in c.columns.iter().enumerate() {
            let primary = t
                .indexes
                .get("primary")
                .is_some_and(|k| k.fields.contains(&i));
            let mut has_default = false;
            for opt in &d.options {
                match &opt.option {
                    ColumnOption::Null => require(!primary, "1171 42000 All parts of a PRIMARY KEY must be NOT NULL; if you need NULL in a key, use UNIQUE instead")?,
                    ColumnOption::Default(Expr::Nested(e)) => {
                        has_default = true;
                        let term = bind(e)?;
                        require(!term.references(i), "recursive default")?;
                        for (j, other) in c.columns.iter().enumerate() {
                            if term.references(j) {
                                require(
                                    t.auto != Some(j)
                                        && !(j > i
                                            && other.options.iter().any(|o| {
                                                matches!(
                                                    o.option,
                                                    ColumnOption::Generated { .. }
                                                        | ColumnOption::Default(Expr::Nested(_))
                                                )
                                            })),
                                    "invalid expression dependency",
                                )?;
                            }
                        }
                        rules.defaults.insert(i, term);
                    }
                    ColumnOption::OnUpdate(e) => {
                        require(
                            rules.updates.insert(i, bind(e)?).is_none(),
                            "duplicate ON UPDATE",
                        )?;
                    }
                    ColumnOption::Default(e) if temporal::current(e).is_some() => {
                        has_default = true;
                        rules.defaults.insert(i, bind(e)?);
                    }
                    ColumnOption::Default(_) => {
                        has_default = true;
                        require(
                            !t.columns[i].required || t.columns[i].default != Null,
                            "invalid NULL default",
                        )?;
                    }
                    ColumnOption::Generated {
                        generation_expr: Some(e),
                        generation_expr_mode,
                        ..
                    } => {
                        let term = bind(e)?;
                        reject_uuid_generator(e, &d.name, true)?;
                        require(!term.references(i), "recursive generated column")?;
                        if *generation_expr_mode == Some(GeneratedExpressionMode::Stored) {
                            stored.insert(i);
                        } else {
                            virtuals.insert(i);
                            require(!primary, "3106 HY000 Defining a virtual generated column as primary key is not supported")?;
                            require(!t.indexes.values().any(|k| k.fulltext && k.fields.contains(&i)), "3106 HY000 Fulltext index on virtual generated column is not supported")?;
                        }
                        rules.generated.insert(i, term);
                    }
                    ColumnOption::Check(e) => { let e = e.expr.as_ref();
                        let check = bind(e)?;
                        reject_uuid_generator(
                            e,
                            opt.name.as_ref().ok_or("missing CHECK name")?,
                            false,
                        )?;
                        require(
                            !(0..scope.len()).any(|j| j != i && check.references(j)),
                            "column check references another column",
                        )?;
                        rules.checks.push((
                            opt.name.as_ref().ok_or("missing CHECK name")?.value.clone(),
                            check,
                        ));
                    }
                    _ => {}
                }
            }
            require(
                !(rules.generated.contains_key(&i) && (has_default || t.auto == Some(i))),
                "invalid generated column options",
            )?;
        }
        for constraint in &c.constraints {
            match constraint {
                TableConstraint::Check(CheckConstraint { name, expr, .. }) => {
                    if let Some(n) = name {
                        require(
                            names.insert(n.value.to_ascii_lowercase()),
                            "duplicate CHECK name",
                        )?;
                    }
                    reject_uuid_generator(expr, name.as_ref().ok_or("missing CHECK name")?, false)?;
                    rules.checks.push((
                        name.as_ref().ok_or("missing CHECK name")?.value.clone(),
                        bind(expr)?,
                    ));
                }
                TableConstraint::ForeignKey(ForeignKeyConstraint {
                    name,
                    columns,
                    foreign_table,
                    referred_columns,
                    on_delete,
                    on_update,
                    ..
                }) => {
                    rules.foreign.push(Foreign {
                        name: name.clone(),
                        fields: t.fields(columns)?,
                        parent: foreign_table.clone(),
                        targets: referred_columns.clone(),
                        delete: *on_delete,
                        update: *on_update,
                    });
                }
                _ => {}
            }
        }
        for (&i, e) in &rules.generated {
            require(
                !rules.generated.keys().any(|&j| j >= i && e.references(j)),
                "forward generated dependency",
            )?;
        }
        if let Some(i) = t.auto {
            require(
                !rules.checks.iter().any(|(_, e)| e.references(i)),
                "CHECK on auto increment",
            )?;
        }
        for fk in &rules.foreign {
            require(
                fk.fields.len() == fk.targets.len() && !fk.fields.is_empty(),
                "1239 42000 Incorrect foreign key definition",
            )?;
            for &i in &fk.fields {
                require(!virtuals.contains(&i), "virtual foreign key")?;
                let nullable =
                    fk.delete == Some(Action::SetNull) || fk.update == Some(Action::SetNull);
                require(
                    !(nullable && t.columns[i].required),
                    "1830 HY000 Column cannot be NOT NULL: needed in a foreign key constraint SET NULL",
                )?;
                if [fk.delete, fk.update].contains(&Some(Action::SetDefault))
                    || nullable
                    || fk.update == Some(Action::Cascade)
                {
                    require(!rules.checks.iter().any(|(_,e)|e.references(i)),"3823 HY000 Column used in a check constraint is needed in a foreign key referential action")?;
                }
                if nullable || fk.update == Some(Action::Cascade) {
                    require(!stored.contains(&i), "invalid cascading column")?;
                }
                if nullable || [fk.delete, fk.update].contains(&Some(Action::Cascade)) {
                    require(
                        !stored.iter().any(|j| rules.generated[j].references(i)),
                        "cascade affects stored expression",
                    )?;
                }
            }
        }
        if t.engine() != "INNODB" {
            rules.foreign.clear();
        }
        rules.checks.retain(|(name, _)| {
            !t.options
                .disabled_checks
                .contains(&name.to_ascii_lowercase())
        });
        Ok(rules)
    }
}
fn key(row: &Row, fields: &[usize]) -> Row {
    fields.iter().map(|&i| row[i].clone()).collect()
}

// ALTER may renumber fields or rename either end of a relationship. Existing
// keys precede additions in the rebuilt definition, regardless of column order.
pub(crate) enum AlterValidation {
    Rename,
    Edit {
        target: String,
        retained: usize,
        copy: bool,
    },
}

impl Database {
    pub(crate) fn check_drop_schema(&self, db: &str) -> Result<()> {
        if self.foreign_checks_disabled {
            return Ok(());
        }
        for (name, table) in self.tables.iter() {
            let owner = schema::parts(name).0;
            if owner == db {
                continue;
            }
            for fk in &table.rules.foreign {
                require(
                    schema::parts(&schema::parent(owner, &fk.parent)?).0 != db,
                    "3730 HY000 Cannot drop table referenced by a foreign key constraint",
                )?;
            }
        }
        Ok(())
    }
    pub(super) fn has_foreign_keys_for(&self, name: &str) -> bool {
        !self.foreign_checks_disabled
            && self.tables.iter().any(|(child, t)| {
                t.rules.foreign.iter().any(|fk| {
                    child == name
                        || schema::parent(schema::parts(child).0, &fk.parent)
                            .is_ok_and(|parent| parent == name)
                })
            })
    }

    // Apply referential actions only to keys changed by this statement.
    pub(crate) fn references(&mut self, old: &Self, mutations: bool) -> Result<()> {
        self.validate_table_references(old, mutations, None)
    }

    pub(crate) fn validate_table_references(
        &mut self,
        old: &Self,
        mutations: bool,
        alteration: Option<&AlterValidation>,
    ) -> Result<()> {
        let mut previous = old.tables.clone();
        // Track ancestry per affected row. Independent branches can visit
        // the same table without being a recursive cascade.
        let mut cascade_paths: BTreeMap<(String, u64), Vec<String>> = BTreeMap::new();
        for depth in 0..=15 {
            let current = self.tables.clone();
            let mut changed = false;
            for (name, t) in current.iter() {
                for (ordinal, fk) in t.rules.foreign.iter().enumerate() {
                    let parent_key = schema::parent(schema::parts(name).0, &fk.parent)?;
                    // Rebuilding a table checks new constraints. With COPY,
                    // 9.7+ also checks retained keys. 8.4 checks those only
                    // when the parent table itself is missing.
                    let validate_rows = match alteration {
                        None => true,
                        Some(AlterValidation::Edit {
                            target,
                            retained,
                            copy,
                        }) if name == target => {
                            ordinal >= *retained
                                || *copy
                                    && (!self.version.is_mysql8()
                                        || !self.tables.contains_key(&parent_key))
                        }
                        _ => false,
                    };
                    let prior_parent = old.tables.get(&parent_key);
                    let prior_child = previous
                        .get(name)
                        .filter(|p| alteration.is_none() && p.rules.foreign.contains(fk));
                    let unchanged = |id, value: &Row| {
                        prior_child
                            .and_then(|c| c.rows.get(&id))
                            .is_some_and(|row| key(row, &fk.fields) == *value)
                    };
                    let Some(parent) = self.tables.get(&parent_key) else {
                        if self.foreign_checks_disabled {
                            continue;
                        }
                        require(
                            prior_parent.is_none(),
                            "3730 HY000 Cannot drop table referenced by a foreign key constraint",
                        )?;
                        if !validate_rows {
                            continue;
                        }
                        require(
                            prior_child.is_some()
                                || matches!(alteration,
                                Some(AlterValidation::Edit { retained, .. }) if ordinal < *retained),
                            "1824 HY000 Failed to open the referenced table",
                        )?;
                        for (&id, row) in t.rows.iter() {
                            let value = key(row, &fk.fields);
                            // With no parent table, 9.7+ also checks an
                            // orphan when only a non-key column changed.
                            let allowed = if self.version.is_mysql8() {
                                unchanged(id, &value)
                            } else {
                                prior_child.and_then(|c| c.rows.get(&id)) == Some(row)
                            };
                            require(
                                value.contains(&Null) || allowed,
                                "1452 23000 foreign key violation",
                            )?;
                        }
                        continue;
                    };
                    require(
                        parent.engine() == t.engine(),
                        "1824 HY000 Foreign key engine mismatch",
                    )?;
                    let previous_fields = || prior_parent.and_then(|p| p.fields(&fk.targets).ok());
                    let fields = parent.fields(&fk.targets).map_err(|_| {
                        if previous_fields().is_some() {
                            "1829 HY000 Cannot drop column needed in a foreign key constraint"
                        } else {
                            "3734 HY000 Missing column for foreign key constraint"
                        }
                    })?;
                    let idx = parent.parent_index(&fields).ok_or_else(|| {
                        if prior_parent
                            .zip(previous_fields())
                            .is_some_and(|(p, f)| p.parent_index(&f).is_some())
                        {
                            "1553 HY000 Cannot drop index needed in a foreign key constraint"
                        } else {
                            "6125 HY000 Missing unique key for foreign key constraint"
                        }
                    })?;
                    for (&i, &j) in fk.fields.iter().zip(&fields) {
                        let a = &t.columns[i].kind;
                        let b = &parent.columns[j].kind;
                        if matches!(
                            a,
                            DataType::Char(_)
                                | DataType::Varchar(_)
                                | DataType::Text
                                | DataType::TinyText
                                | DataType::MediumText
                                | DataType::LongText
                        ) {
                            require(
                                t.columns[i].collation == parent.columns[j].collation,
                                "3780 HY000 incompatible foreign key collations",
                            )?;
                        }
                        let string =
                            |v: &DataType| matches!(v, DataType::Char(_) | DataType::Varchar(_));
                        require(
                            a == b
                                || string(a) && string(b)
                                || matches!(a, DataType::Binary(_) | DataType::Varbinary(_))
                                    && matches!(b, DataType::Binary(_) | DataType::Varbinary(_)),
                            "3780 HY000 Incompatible columns in foreign key constraint",
                        )?;
                    }
                    if self.foreign_checks_disabled || !validate_rows {
                        continue;
                    }
                    // Enabling checks never retroactively validates imported orphans.
                    // A parent key removed by this statement still needs its action.
                    let prior_index = previous
                        .get(&parent_key)
                        .and_then(|p| p.parent_index(&fields));
                    let mut actions = vec![];
                    for (&id, row) in t.rows.iter() {
                        let value = key(row, &fk.fields);
                        if value.contains(&Null) || idx.entries.contains_key(&value) {
                            continue;
                        }
                        if unchanged(id, &value)
                            && !prior_index.is_some_and(|index| index.entries.contains_key(&value))
                        {
                            continue;
                        }
                        let prior = previous
                            .get(&parent_key)
                            .filter(|_| mutations)
                            .ok_or("1452 23000 foreign key violation")?;
                        let pid = prior
                            .rows
                            .iter()
                            .find(|(_, r)| key(r, &fields) == value)
                            .map(|(id, _)| *id)
                            .ok_or("1452 23000 foreign key violation")?;
                        let replacement = parent.rows.get(&pid);
                        let action = if replacement.is_some() {
                            fk.update
                        } else {
                            fk.delete
                        };
                        if replacement.is_some() || !self.version.is_mysql8() {
                            let mut path = cascade_paths
                                .get(&(parent_key.clone(), pid))
                                .cloned()
                                .unwrap_or_default();
                            if replacement.is_some() {
                                require(
                                    name != &parent_key && !path.contains(name),
                                    "1451 23000 parent key still referenced",
                                )?;
                            } else if name != &parent_key
                                && path.contains(name)
                                && matches!(action, Some(Action::Cascade | Action::SetNull))
                            {
                                // MySQL 9.7+ stops a delete cascade at a
                                // multi-table cycle. Self deletes recurse.
                                continue;
                            }
                            path.push(parent_key.clone());
                            cascade_paths.insert((name.clone(), id), path);
                        }
                        let target = match action {
                            Some(Action::Cascade) => replacement.map(|r| key(r, &fields)),
                            Some(Action::SetNull) => Some(vec![Null; fields.len()]),
                            _ => return Err("1451 23000 parent key still referenced".into()),
                        };
                        actions.push((id, target));
                    }
                    if !actions.is_empty() {
                        require(depth < 15, "cascade depth exceeded")?;
                        changed = true;
                        let mut child = self.table(name)?.clone();
                        #[cfg(not(target_arch = "wasm32"))]
                        let mut images =
                            (mutations && !self.version.is_mysql8() && self.capture_rows())
                                .then(|| Vec::with_capacity(actions.len()));
                        for (id, target) in actions {
                            let Some(mut row) = child.rows.get(&id).cloned() else {
                                continue;
                            };
                            #[cfg(not(target_arch = "wasm32"))]
                            let prior = images.as_ref().map(|_| row.clone());
                            for idx in child.indexes.values_mut() {
                                idx.change(id, &row, false)?;
                            }
                            if let Some(vals) = target {
                                for (&j, v) in fk.fields.iter().zip(vals) {
                                    row[j] = v;
                                }
                                child.put(id, row)?;
                            } else {
                                child.rows.remove_mut(&id);
                            }
                            #[cfg(not(target_arch = "wasm32"))]
                            if let Some(rows) = &mut images {
                                rows.push((prior, child.rows.get(&id).cloned()));
                            }
                        }
                        #[cfg(not(target_arch = "wasm32"))]
                        if let Some(images) = images.filter(|v| !v.is_empty()) {
                            self.row_log.cascade(
                                &old.row_log,
                                name,
                                &child,
                                self.check_flags(),
                                images,
                            );
                        }
                        self.tables.insert_mut(name.clone(), child);
                    }
                }
            }
            if !changed {
                return Ok(());
            }
            previous = current;
        }
        Err("cascade depth exceeded".into())
    }
}

fn alter_collation(name: &str, charset: Option<&str>) -> Result<String> {
    let cs = name.split('_').next().unwrap_or_default();
    if !collation::single_byte_collation(name)
        && !collation::conversion_mode(cs, false).is_ok_and(|mode| mode == name)
    {
        collation::resolve(name)?;
    }
    if let Some(charset) = charset {
        let mode = collation::conversion_mode(charset, false)?;
        require(
            mode.split('_').next() == Some(cs),
            "1253 42000 COLLATION is not valid for CHARACTER SET",
        )?;
    }
    Ok(cs.to_owned())
}

impl Table {
    pub(crate) fn ddl(&self) -> &CreateTable {
        self.definition.as_deref().unwrap()
    }
    pub(crate) fn alter(
        &self,
        mut ops: Vec<AlterTableOperation>,
        changes: &mut syntax::Options,
        check_foreign: bool,
    ) -> Result<(Self, usize)> {
        use AlterTableOperation::*;
        let mut c = self.ddl().clone();
        let mut options = (*self.options).clone();
        self.edit_constraints(&mut c, &mut options, &mut ops, changes)?;
        self.edit_indexes(&mut c, &mut options, changes)?;
        let retained = c
            .constraints
            .iter()
            .filter(|k| matches!(k, TableConstraint::ForeignKey(_)))
            .count();
        options.auto_indexes.retain(|key| {
            !changes.drop_indexes.contains(key)
                && !changes.rename_indexes.iter().any(|(old, _)| old == key)
        });
        let dropping = if changes.drop_partitions.is_empty() {
            None
        } else {
            let scheme = self.scheme.as_ref().ok_or(
                "1505 HY000 Partition management on a not partitioned table is not possible",
            )?;
            let removed =
                scheme.drop_partitions(&mut options.partition, &changes.drop_partitions)?;
            Some((scheme, removed))
        };
        if changes.remove_partition {
            options.partition.clear();
        }
        if !changes.partition.is_empty() {
            options.partition.clone_from(&changes.partition);
        }
        if let Some(cs) = changes.charset.as_deref() {
            set_option(&mut c, "DEFAULT CHARSET", Some(cs.to_ascii_lowercase()));
            set_option(&mut c, "COLLATE", None);
        }
        if let Some(co) = changes.collation.as_deref() {
            let co = co.to_ascii_lowercase();
            set_option(
                &mut c,
                "DEFAULT CHARSET",
                Some(alter_collation(&co, changes.charset.as_deref())?),
            );
            set_option(&mut c, "COLLATE", Some(co));
        }
        for (name, visible) in &changes.column_visibility {
            require(
                c.columns
                    .iter()
                    .any(|col| col.name.value.eq_ignore_ascii_case(name)),
                "1054 42S22 Unknown column",
            )?;
            if *visible {
                options.invisible.remove(name);
            } else {
                options.invisible.insert(name.clone());
            }
        }
        let mut source: Vec<_> = (0..c.columns.len()).map(Some).collect();
        let ops = ops.into_iter().flat_map(|op| match op {
            ChangeColumn {
                old_name,
                new_name,
                data_type,
                options,
                column_position,
            } => vec![
                RenameColumn {
                    old_column_name: old_name,
                    new_column_name: new_name.clone(),
                },
                ModifyColumn {
                    col_name: new_name,
                    data_type,
                    options,
                    column_position,
                },
            ],
            other => vec![other],
        });
        for op in ops {
            let find = |n: &Ident| {
                c.columns
                    .iter()
                    .position(|d| d.name.value.eq_ignore_ascii_case(&n.value))
                    .ok_or("1054 42S22 Unknown column")
            };
            let mut reposition = None;
            match op {
                AlterColumn { column_name, op } => {
                    let i = find(&column_name)?;
                    options.no_default.remove(&column_name.value);
                    if matches!(op, AlterColumnOperation::DropDefault) {
                        options.no_default.insert(c.columns[i].name.value.clone());
                    }
                    let options = &mut c.columns[i].options;
                    options.retain(|o| !matches!(o.option, ColumnOption::Default(_)));
                    match op {
                        AlterColumnOperation::SetDefault { value } => {
                            options.push(ColumnOptionDef {
                                name: None,
                                option: ColumnOption::Default(value),
                            })
                        }
                        AlterColumnOperation::DropDefault => {}
                        _ => return Err("unsupported ALTER COLUMN".into()),
                    }
                }
                DropPrimaryKey { .. } => {
                    require(self.indexes.contains_key("primary"), "no primary key")?;
                    c.constraints
                        .retain(|k| !matches!(k, TableConstraint::PrimaryKey(_)));
                    for column in &mut c.columns {
                        column
                            .options
                            .retain(|o| !matches!(o.option, ColumnOption::PrimaryKey(_)));
                    }
                }
                ModifyColumn {
                    col_name,
                    data_type,
                    options: mut new_options,
                    column_position,
                } => {
                    let i = find(&col_name)?;
                    options
                        .unsigned_decimals
                        .remove(&col_name.value.to_ascii_lowercase());
                    reposition = column_position.map(|pos| (i, pos));
                    let column = &mut c.columns[i];
                    if self.copy_for_type_change(&column.data_type, &data_type)? {
                        require(
                            !changes.no_copy && !changes.lock_none,
                            "1846 0A000 Cannot change column type INPLACE. Try ALGORITHM=COPY.",
                        )?;
                        changes.copy_algorithm = true;
                    }
                    if let Some(co) = changes.modify_collations.pop_front().flatten() {
                        let cs = new_options.iter().find_map(|o| match o {
                            ColumnOption::CharacterSet(n) => Some(n.to_string()),
                            _ => None,
                        });
                        alter_collation(&co, cs.as_deref())?;
                        new_options.push(ColumnOption::Collation(Ident::new(co).into()));
                    }
                    column.data_type = data_type;
                    column.options.retain(|o| {
                        matches!(
                            o.option,
                            ColumnOption::Unique(_)
                                | ColumnOption::PrimaryKey(_)
                                | ColumnOption::Check(_)
                        )
                    });
                    column.options.extend(
                        new_options
                            .into_iter()
                            .map(|option| ColumnOptionDef { name: None, option }),
                    );
                }
                AddColumn {
                    column_def,
                    column_position,
                    ..
                } => {
                    if find(&column_def.name).is_ok() {
                        return Err(format!(
                            "1060 42S21 Duplicate column name '{}'",
                            column_def.name.value
                        ));
                    }
                    reposition = column_position.map(|pos| (c.columns.len(), pos));
                    c.columns.push(column_def);
                    source.push(None);
                }
                DropColumn { column_names, .. } => {
                    let [column_name] = column_names.as_slice() else {
                        return Err("expected one column".into());
                    };
                    let i = find(&column_name).map_err(|_| {
                        format!(
                            "1091 42000 Can't DROP '{}'; check that column/key exists",
                            column_name.value
                        )
                    })?;
                    options.no_default.remove(&column_name.value);
                    let dropped = column_name.value.to_ascii_lowercase();
                    options.unsigned_decimals.remove(&dropped);
                    options.invisible.remove(&dropped);
                    options.descending.retain(|(_, field)| field != &dropped);
                    options.prefixes.retain(|(_, field), _| field != &dropped);
                    c.columns.remove(i);
                    source.remove(i);
                    c.constraints.retain_mut(|k| {
                        let index_name = index_ddl::name_of(k);
                        match k {
                            TableConstraint::FulltextOrSpatial(FullTextOrSpatialConstraint {
                                fulltext: true,
                                columns,
                                ..
                            })
                            | TableConstraint::Index(IndexConstraint { columns, .. })
                            | TableConstraint::Unique(UniqueConstraint { columns, .. })
                            | TableConstraint::PrimaryKey(PrimaryKeyConstraint {
                                columns, ..
                            }) => {
                                columns.retain(|n| {
                                    !index_id(n).is_some_and(|n| {
                                        n.value.eq_ignore_ascii_case(&column_name.value)
                                    })
                                });
                                if columns.is_empty() {
                                    if let Some(name) = index_name {
                                        options.hidden_indexes.remove(&name);
                                    }
                                    false
                                } else {
                                    true
                                }
                            }
                            _ => true,
                        }
                    });
                }
                RenameColumn {
                    old_column_name,
                    new_column_name,
                } => {
                    let i = find(&old_column_name)?;
                    let old = old_column_name.value.to_ascii_lowercase();
                    let new = new_column_name.value.to_ascii_lowercase();
                    if options.unsigned_decimals.remove(&old) {
                        options.unsigned_decimals.insert(new.clone());
                    }
                    if options.invisible.remove(&old) {
                        options.invisible.insert(new.clone());
                    }
                    options.descending = std::mem::take(&mut options.descending)
                        .into_iter()
                        .map(|(key, field)| (key, if field == old { new.clone() } else { field }))
                        .collect();
                    options.prefixes = std::mem::take(&mut options.prefixes)
                        .into_iter()
                        .map(|((key, field), len)| {
                            ((key, if field == old { new.clone() } else { field }), len)
                        })
                        .collect();
                    for (_, parts) in &mut options.expressions {
                        for part in parts {
                            let _ = visit_expressions_mut(&mut part.expr, |expr| {
                                if let Expr::Identifier(id) = expr {
                                    if id.value.eq_ignore_ascii_case(&old) {
                                        *id = new_column_name.clone();
                                    }
                                }
                                std::ops::ControlFlow::<()>::Continue(())
                            });
                        }
                    }
                    c.columns[i].name = new_column_name.clone();
                    for constraint in &mut c.constraints {
                        // The default key name is assigned when the index is
                        // created. Renaming its first column keeps that name.
                        match constraint {
                            TableConstraint::FulltextOrSpatial(FullTextOrSpatialConstraint {
                                fulltext: true,
                                opt_index_name: name,
                                columns,
                                ..
                            })
                            | TableConstraint::Index(IndexConstraint { name, columns, .. })
                            | TableConstraint::Unique(UniqueConstraint {
                                name: None,
                                index_name: name,
                                columns,
                                ..
                            }) if name.is_none()
                                && columns
                                    .first()
                                    .and_then(index_id)
                                    .is_some_and(|n| n.value.eq_ignore_ascii_case(&old)) =>
                            {
                                *name = columns.first().and_then(index_id).cloned();
                            }
                            _ => {}
                        }
                        match constraint {
                            TableConstraint::FulltextOrSpatial(FullTextOrSpatialConstraint {
                                fulltext: true,
                                columns,
                                ..
                            })
                            | TableConstraint::Index(IndexConstraint { columns, .. })
                            | TableConstraint::PrimaryKey(PrimaryKeyConstraint {
                                columns, ..
                            })
                            | TableConstraint::Unique(UniqueConstraint { columns, .. }) => {
                                for n in columns.iter_mut().filter_map(index_id_mut) {
                                    if n.value.eq_ignore_ascii_case(&old_column_name.value) {
                                        *n = new_column_name.clone();
                                    }
                                }
                            }
                            TableConstraint::ForeignKey(ForeignKeyConstraint {
                                columns, ..
                            }) => {
                                for n in columns {
                                    if n.value.eq_ignore_ascii_case(&old_column_name.value) {
                                        *n = new_column_name.clone();
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                AddConstraint { constraint: k, .. } => c.constraints.push(k),
                _ => return Err("unsupported ALTER TABLE operation".into()),
            }
            if let Some((i, position)) = reposition {
                let definition = c.columns.remove(i);
                let from = source.remove(i);
                let at = match position {
                    MySQLColumnPosition::First => 0,
                    MySQLColumnPosition::After(n) => {
                        c.columns
                            .iter()
                            .position(|d| d.name.value.eq_ignore_ascii_case(&n.value))
                            .ok_or("unknown AFTER column")?
                            + 1
                    }
                };
                c.columns.insert(at, definition);
                source.insert(at, from);
            }
        }
        // Rebuild functional keys against the edited columns. Snapshots must
        // serialize the new definition, never the pre-ALTER CREATE statement.
        options.original = None;
        options.expressions.append(&mut changes.expressions);
        options.invisible.append(&mut changes.invisible);
        options
            .unsigned_decimals
            .append(&mut changes.unsigned_decimals);
        options.descending.append(&mut changes.descending);
        options.prefixes.append(&mut changes.prefixes);
        options.foreign_index_names = std::mem::take(&mut changes.foreign_index_names);
        let mut new = Table::rebuild(c, options, retained)?;
        if check_foreign && new.rules.foreign.len() > retained {
            require(
                !changes.no_copy && !changes.lock_none,
                "1846 0A000 Adding a foreign key requires ALGORITHM=COPY",
            )?;
            changes.copy_algorithm = true;
        }
        for key in self.spatial_keys.iter() {
            if changes.drop_indexes.contains(key) {
                continue;
            }
            let fields = self.indexes[key]
                .fields
                .iter()
                .map(|i| {
                    source
                        .iter()
                        .position(|j| *j == Some(*i))
                        .ok_or("spatial column dropped".to_string())
                })
                .collect::<Result<Vec<_>>>()?;
            new.spatial(key.clone(), fields)?;
        }
        new.serial = self.serial;
        new.next = self.next;
        for (&id, row) in self.rows.iter() {
            // A surviving RANGE partition can inherit a dropped interval.
            // Decide which rows to discard using the old scheme.
            if let Some((scheme, removed)) = &dropping {
                if removed.contains(&scheme.route(row)?.0) {
                    continue;
                }
            }
            let values = source
                .iter()
                .enumerate()
                .map(|(i, j)| j.map_or_else(|| new.columns[i].default.clone(), |j| row[j].clone()))
                .collect();
            new.put(id, values)?;
        }
        Ok((new, retained))
    }
}

impl Table {
    pub(crate) fn empty_copy(&self, name: ObjectName, like: bool, temporary: bool) -> Result<Self> {
        let mut ddl = self.ddl().clone();
        let mut opts = (*self.options).clone();
        if like {
            require(
                opts.original.is_none(),
                "LIKE with extended definition unsupported",
            )?;
            ddl.name = name;
            ddl.temporary = temporary;
            ddl.constraints
                .retain(|k| !matches!(k, TableConstraint::ForeignKey(_)));
            for c in &mut ddl.columns {
                c.options
                    .retain(|o| !matches!(o.option, ColumnOption::ForeignKey { .. }));
            }
            constraints::rebase(
                &mut ddl,
                &mut opts,
                &table_name(&self.ddl().name)?.value,
                true,
            )?;
            opts.original = None;
        }
        let retained = ddl
            .constraints
            .iter()
            .filter(|k| matches!(k, TableConstraint::ForeignKey(_)))
            .count();
        let mut copy = Table::rebuild(ddl, opts, retained)?;
        for key in &self.spatial_keys {
            if !copy.indexes.contains_key(key) {
                copy.spatial(key.clone(), self.indexes[key].fields.clone())?;
            }
        }
        Ok(copy)
    }
    pub(crate) fn renamed(&self, name: ObjectName) -> Result<Self> {
        require(
            self.options.original.is_none(),
            "rename with extended definition unsupported",
        )?;
        let mut next = self.clone();
        let mut ddl = self.ddl().clone();
        ddl.name = name;
        constraints::rebase(
            &mut ddl,
            std::rc::Rc::make_mut(&mut next.options),
            &table_name(&self.ddl().name)?.value,
            false,
        )?;
        next.definition = Some(std::rc::Rc::new(ddl));
        next.rules = std::rc::Rc::new(Rules::bind(&next)?);
        Ok(next)
    }
}
