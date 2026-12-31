use super::*;
mod definition;

impl Table {
    fn create_options(&self) -> String {
        let mut options = Vec::new();
        if let Some(format) = self
            .options
            .row_format
            .as_deref()
            .filter(|f| *f != "DEFAULT")
        {
            options.push(format!("row_format={format}"));
        }
        if self.scheme.is_some() {
            options.push("partitioned".into());
        }
        options.join(" ")
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn definition_sql(&self) -> String {
        self.render_definition(false, true)
    }

    pub(crate) fn show_create_sql(&self, quote: bool) -> String {
        self.render_definition(true, quote)
    }

    fn render_definition(&self, display: bool, quote: bool) -> String {
        if let Some(original) = self.options.original.as_ref().filter(|_| !display) {
            return original.clone();
        }
        let mut definition = self.ddl().clone();
        definition.if_not_exists = false;
        for key in &self.spatial_keys {
            let field = self.indexes[key].fields[0];
            definition
                .constraints
                .push(TableConstraint::FulltextOrSpatial(
                    FullTextOrSpatialConstraint {
                        fulltext: false,
                        index_type_display: KeyOrIndexDisplay::Key,
                        opt_index_name: Some(syntax::show_ident(key, quote)),
                        columns: vec![definition.columns[field].name.clone().into()],
                    },
                ));
        }
        if !self.options.disabled_checks.is_empty() {
            for column in &mut definition.columns {
                column.options.retain(|o| {
                    if let ColumnOption::Check(e) = &o.option {
                        definition
                            .constraints
                            .push(TableConstraint::Check(CheckConstraint {
                                enforced: Default::default(),
                                no_inherit: Default::default(),
                                name: o.name.clone(),
                                expr: e.expr.clone(),
                            }));
                        return false;
                    }
                    true
                });
            }
        }
        if display {
            // SHOW CREATE is relative to the selected schema. Keep qualified
            // names in definition_sql for snapshots and replay.
            if definition.name.0.len() == 2 {
                definition.name.0.remove(0);
            }
            self.display_definition(&mut definition, quote);
            for ident in &mut definition.name.0 {
                let ObjectNamePart::Identifier(ident) = ident else {
                    continue;
                };
                ident.quote_style = syntax::show_quote(&ident.value, quote);
            }
            for column in &mut definition.columns {
                column.name.quote_style = syntax::show_quote(&column.name.value, quote);
            }
            for key in &mut definition.constraints {
                match key {
                    TableConstraint::FulltextOrSpatial(FullTextOrSpatialConstraint {
                        columns,
                        ..
                    })
                    | TableConstraint::PrimaryKey(PrimaryKeyConstraint { columns, .. })
                    | TableConstraint::Unique(UniqueConstraint { columns, .. })
                    | TableConstraint::Index(IndexConstraint { columns, .. }) => {
                        for column in columns {
                            let Some(column) = index_id_mut(column) else {
                                continue;
                            };
                            column.quote_style = syntax::show_quote(&column.value, quote);
                        }
                    }
                    _ => {}
                }
            }
        }
        for (name, idx) in &self.indexes {
            if idx.expression.is_none() {
                continue;
            }
            let columns = self
                .index_parts(name, idx)
                .into_iter()
                .map(|part| {
                    let mut sql = match part.column {
                        Some(column) => syntax::show_ident(&column, quote).to_string(),
                        None => format!("({})", part.expression.unwrap()),
                    };
                    if part.collation == "D" {
                        sql.push_str(" DESC");
                    }
                    Ident::new(sql)
                })
                .map(IndexColumn::from)
                .collect();
            definition
                .constraints
                .push(TableConstraint::Index(IndexConstraint {
                    index_options: Default::default(),
                    display_as_key: true,
                    name: Some(syntax::show_ident(&idx.label, quote)),
                    index_type: None,
                    columns,
                }));
        }
        for (i, column) in definition.columns.iter_mut().enumerate() {
            if self.options.unsigned_decimals.contains(&column.name.value.to_ascii_lowercase()) {
                column.options.insert(0, ColumnOptionDef {
                    name: None,
                    option: ColumnOption::DialectSpecific(vec![
                        sqlparser::tokenizer::Token::make_keyword("unsigned"),
                    ]),
                });
            }
            if self.hidden(i) {
                column.options.push(ColumnOptionDef {
                    name: None,
                    option: ColumnOption::DialectSpecific(vec![
                        sqlparser::tokenizer::Token::make_keyword("INVISIBLE"),
                    ]),
                });
            }
        }
        let mut sql = definition.to_string();
        if let CreateTableOptions::Plain(opts) = &definition.table_options {
            if let Some(prefix) = sql.strip_suffix(&definition.table_options.to_string()) {
                let suffix = opts
                    .iter()
                    .map(|opt| match opt {
                        SqlOption::KeyValue { key, value } => format!("{key}={value}"),
                        other => other.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                sql = format!("{prefix}{suffix}");
            }
        }
        // Use AST boundaries so commas inside types and literals stay intact.
        if display {
            let mut fields = definition
                .columns
                .iter()
                .map(ToString::to_string)
                .chain(definition.constraints.iter().map(ToString::to_string))
                .collect::<Vec<_>>();
            let raw = format!("({})", fields.join(", "));
            // Reflection clients use the lowercase MySQL type name as a
            // lookup key. Preserve case in ENUM members and default strings.
            for (field, column) in fields.iter_mut().zip(&definition.columns) {
                let start = column.name.to_string().len() + 1;
                let ty = column.data_type.to_string();
                let word = ty.split(['(', ' ']).next().unwrap_or_default();
                let name = match word {
                    "INTEGER" => "int".to_owned(),
                    _ => word.to_ascii_lowercase(),
                };
                if field.get(start..).is_some_and(|s| s.starts_with(word)) {
                    field.replace_range(start..start + word.len(), &name);
                }
            }
            let lines = format!("(\n  {}\n)", fields.join(",\n  "));
            sql = sql.replacen(&raw, &lines, 1);
        }
        if display || !self.options.prefixes.is_empty()
            || !self.options.index_comments.is_empty()
            || !self.options.descending.is_empty()
            || !self.options.hidden_indexes.is_empty()
            || !self.options.disabled_checks.is_empty()
        {
            // sqlparser has no visibility flag on ordinary index constraints.
            // Replace the serialized constraint list as a unit, so identical
            // text inside a column's default string is left untouched.
            let separator = if display { ",\n  " } else { ", " };
            let raw = definition
                .constraints
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(separator);
            let rendered = definition
                .constraints
                .iter()
                .map(|key| {
                    let mut s = key.to_string();
                    if let TableConstraint::Check(CheckConstraint { name: Some(n), .. }) = key {
                        if self
                            .options
                            .disabled_checks
                            .contains(&n.value.to_ascii_lowercase())
                        {
                            s.push_str(" NOT ENFORCED");
                        }
                    }
                    if let TableConstraint::FulltextOrSpatial(FullTextOrSpatialConstraint {
                        fulltext: true,
                        columns,
                        ..
                    })
                    | TableConstraint::Index(IndexConstraint { columns, .. })
                    | TableConstraint::Unique(UniqueConstraint { columns, .. })
                    | TableConstraint::PrimaryKey(PrimaryKeyConstraint { columns, .. }) = key
                    {
                        let name = index_ddl::name_of(key).unwrap_or_else(|| "primary".into());
                        let raw = columns
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ");
                        let parts = columns
                            .iter()
                            .map(|col| {
                                let key = (
                                    name.clone(),
                                    index_id(col)
                                        .map(|id| id.value.to_ascii_lowercase())
                                        .unwrap_or_default(),
                                );
                                let mut part = col.to_string();
                                if let Some(len) = self.options.prefixes.get(&key) {
                                    part.push_str(&format!("({len})"));
                                }
                                if self.options.descending.contains(&key) {
                                    part.push_str(" DESC");
                                }
                                part
                            })
                            .collect::<Vec<_>>()
                            .join(if display { "," } else { ", " });
                        if raw != parts {
                            s = s.replacen(&format!("({raw})"), &format!("({parts})"), 1);
                        }
                        if let Some(comment) = self.options.index_comments.get(&name) {
                            s.push_str(&format!(
                                " COMMENT {}",
                                Literal::SingleQuotedString(comment.clone())
                            ));
                        }
                    }
                    if index_ddl::name_of(key)
                        .is_some_and(|n| self.options.hidden_indexes.contains(&n))
                    {
                        s.push_str(" INVISIBLE");
                    }
                    s
                })
                .collect::<Vec<_>>()
                .join(separator);
            if let Some(start) = sql.rfind(&raw) {
                sql.replace_range(start..start + raw.len(), &rendered);
            }
        }
        if let Some(format) = &self.options.row_format {
            sql.push_str(" ROW_FORMAT=");
            sql.push_str(format);
        }
        if !self.options.partition.is_empty() {
            sql.push_str(" PARTITION BY ");
            sql.push_str(
                &self
                    .options
                    .partition
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        sql
    }
    pub(crate) fn spatial(&mut self, name: String, fields: Vec<usize>) -> Result<()> {
        require(
            fields.len() == 1,
            "1070 42000 spatial index needs one column",
        )?;
        let c = &self.columns[fields[0]];
        require(c.required, "1252 42000 spatial column must be NOT NULL")?;
        require(
            is_point(&c.kind),
            "1687 42000 spatial column must be geometry",
        )?;
        let key = name.to_ascii_lowercase();
        self.index(key.clone(), fields, false)?;
        self.spatial_keys.insert(key);
        Ok(())
    }
    pub(crate) fn add_index(
        &mut self,
        name: String,
        fields: Vec<usize>,
        unique: bool,
    ) -> Result<()> {
        require(
            self.options.original.is_none(),
            "cannot extend index metadata on extended CREATE syntax",
        )?;
        self.record_index(name, fields, unique)
    }

    // An implicit foreign key index is recreated by replaying the original
    // CREATE statement, even when it contains extended index syntax.
    pub(super) fn record_index(
        &mut self,
        name: String,
        fields: Vec<usize>,
        unique: bool,
    ) -> Result<()> {
        let columns = fields
            .iter()
            .map(|&i| self.ddl().columns[i].name.clone())
            .map(IndexColumn::from)
            .collect();
        self.index(name.clone(), fields, unique)?;
        let index_name = Some(Ident::with_quote('`', name));
        let constraint = if unique {
            TableConstraint::Unique(UniqueConstraint {
                include: Default::default(),
                name: None,
                index_name,
                index_type_display: KeyOrIndexDisplay::Key,
                index_type: None,
                columns,
                index_options: vec![],
                characteristics: None,
                nulls_distinct: NullsDistinctOption::None,
            })
        } else {
            TableConstraint::Index(IndexConstraint {
                index_options: Default::default(),
                display_as_key: true,
                name: index_name,
                index_type: None,
                columns,
            })
        };
        std::rc::Rc::make_mut(self.definition.as_mut().unwrap())
            .constraints
            .push(constraint);
        Ok(())
    }
    fn apply_view_alias(&mut self, alias: &TableAlias) -> Option<()> {
        if !alias.columns.is_empty() {
            if alias.columns.len() != self.columns.len() {
                return None;
            }
            for (c, n) in self.columns.iter_mut().zip(&alias.columns) {
                c.name.clone_from(&n.name.value);
            }
        }
        Some(())
    }

    fn merge_view_columns(&self, rhs: &Self, op: SetOperator) -> Option<Table> {
        if self.columns.len() != rhs.columns.len() {
            return None;
        }
        let mut result = Table::default();
        for (a, b) in self.columns.iter().zip(&rhs.columns) {
            let required = match op {
                SetOperator::Minus => return None,
                SetOperator::Union => a.required && b.required,
                SetOperator::Except => a.required,
                SetOperator::Intersect => a.required || b.required,
            };
            let (kind, collation) = if a.kind == b.kind && a.collation == b.collation {
                (a.kind.clone(), a.collation.clone())
            } else if matches!(
                a.kind,
                DataType::Varbinary(Some(sqlparser::ast::BinaryLength::IntegerLength {
                    length: 0
                }))
            ) {
                (b.kind.clone(), b.collation.clone())
            } else if matches!(
                b.kind,
                DataType::Varbinary(Some(sqlparser::ast::BinaryLength::IntegerLength {
                    length: 0
                }))
            ) {
                (a.kind.clone(), a.collation.clone())
            } else {
                sets::union::merged_declaration((self, &a.name), (rhs, &b.name))?
            };
            let default = projected_default(&kind, required)?;
            result.columns.push(Column {
                name: a.name.clone(),
                required,
                kind,
                collation,
                default,
            });
        }
        Some(result)
    }

    pub(crate) fn virtual_table(names: &[&str], rows: Vec<Row>) -> Self {
        let mut table = Self::default();
        for name in names {
            table.columns.push(Column {
                collation: String::new(),
                name: (*name).into(),
                kind: DataType::Text,
                default: Null,
                required: false,
            });
        }
        for (i, row) in rows.into_iter().enumerate() {
            table.rows.insert_mut(i as u64, row);
        }
        table
    }
}

// MySQL reports a type default for non-nullable expression and set outputs.
// A direct field projection instead preserves its declared default.
fn projected_default(kind: &DataType, required: bool) -> Option<Cell> {
    if !required {
        return Some(Null);
    }
    use DataType::*;
    Some(match kind {
        Varchar(_) | Char(_) => Cell::Text("".into()),
        Decimal(spec) => {
            let (_, scale) = precision(*spec).ok()?;
            Cell::Text(format!("{:.*}", scale as usize, 0.0))
        }
        TinyInt(_) | TinyIntUnsigned(_) | SmallInt(_) | SmallIntUnsigned(_) | MediumInt(_)
        | MediumIntUnsigned(_) | Int(_) | Integer(_) | BigInt(_) | IntUnsigned(_)
        | IntegerUnsigned(_) | BigIntUnsigned(_) => Num(0),
        _ => Null,
    })
}

impl Database {
    pub(crate) fn describe_relation(
        &self,
        name: &ObjectName,
        arrays: bool,
        full: bool,
    ) -> Result<Value> {
        let key = self.table_key(name)?;
        let privileges = self.describe_privileges(&key)?;
        if self.views.contains_key(&key) && !self.temporary.contains(&key) {
            let view = self.view_columns(&key).ok_or(admin::views::INVALID_VIEW)?;
            return Ok(view.describe(arrays, full, privileges));
        }
        Ok(self.table(&key)?.describe(arrays, full, privileges))
    }

    // Render simple wildcard views from catalog metadata, never by running
    // the view as the caller. Preserve complex queries and invalid views.
    fn wildcard_definition(&self, key: &str, query: &Query, sql: &str) -> Option<String> {
        let SetExpr::Select(select) = query.body.as_ref() else {
            return None;
        };
        let TableFactor::Table { name, .. } = &select.from.first()?.relation else {
            return None;
        };
        if sql != format!("SELECT * FROM {name}") {
            return None;
        }
        let source = schema::parent(schema::parts(key).0, name).ok()?;
        let (db, table) = schema::parts(&source);
        let quote = |name: &str| Ident::with_quote('`', name).to_string();
        let from = format!("{}.{}", quote(db), quote(table));
        let fields = self
            .view_columns(key)?
            .columns
            .iter()
            .map(|field| {
                let column = quote(&field.name);
                format!("{from}.{column} AS {column}")
            })
            .collect::<Vec<_>>()
            .join(",");
        Some(format!("select {fields} from {from}"))
    }

    // Resolve declarations without evaluating view bodies or stored functions.
    pub(crate) fn view_columns(&self, key: &str) -> Option<Table> {
        self.project_view(key, &mut std::collections::BTreeMap::new(), 0)
    }

    fn project_view(
        &self,
        key: &str,
        cache: &mut std::collections::BTreeMap<String, Option<Table>>,
        depth: usize,
    ) -> Option<Table> {
        if let Some(entry) = cache.get(key) {
            return entry.clone();
        }
        let view = self.views.get(key)?;
        if depth >= 64 {
            return None;
        }
        // Mark in-progress entries to break cycles and reuse completed subviews.
        cache.insert(key.to_owned(), None);
        let output =
            self.project_view_query(&view.query, schema::parts(key).0, Tree::new(), cache, depth)?;
        cache.insert(key.to_owned(), Some(output.clone()));
        Some(output)
    }

    fn project_view_query(
        &self,
        query: &Query,
        db: &str,
        mut ctes: Tree<String, Table>,
        cache: &mut std::collections::BTreeMap<String, Option<Table>>,
        depth: usize,
    ) -> Option<Table> {
        if depth >= 64 {
            return None;
        }
        if let Some(with) = &query.with {
            for cte in &with.cte_tables {
                // Recursive CTEs take nullable types from the anchor only.
                let anchor = match cte.query.body.as_ref() {
                    SetExpr::SetOperation {
                        op: SetOperator::Union,
                        left,
                        right,
                        ..
                    } if with.recursive
                        && matches!(right.as_ref(), SetExpr::Select(step)
                            if step.from.iter().any(|s| matches!(&s.relation,TableFactor::Table {name,..}
                            if name.0.len() == 1 && name.0[0].as_ident().expect("MySQL identifier").value == cte.alias.name.value))) =>
                    {
                        Some(left)
                    }
                    _ => None,
                };
                let mut table = if let Some(anchor) = anchor {
                    let mut table = self.project_view_body(anchor, db, &ctes, cache, depth + 1)?;
                    for c in &mut table.columns {
                        c.required = false;
                        c.default = Null;
                    }
                    table
                } else {
                    self.project_view_query(&cte.query, db, ctes.clone(), cache, depth + 1)?
                };
                table.apply_view_alias(&cte.alias)?;
                ctes.insert_mut(cte.alias.name.value.clone(), table);
            }
        }
        self.project_view_body(&query.body, db, &ctes, cache, depth)
    }

    fn project_view_body(
        &self,
        body: &SetExpr,
        db: &str,
        ctes: &Tree<String, Table>,
        cache: &mut std::collections::BTreeMap<String, Option<Table>>,
        depth: usize,
    ) -> Option<Table> {
        if depth >= 64 {
            return None;
        }
        let select = match body {
            SetExpr::Select(s) => s,
            SetExpr::Query(q) => {
                return self.project_view_query(q, db, ctes.clone(), cache, depth + 1)
            }
            SetExpr::SetOperation {
                op, left, right, ..
            } => {
                let left = self.project_view_body(left, db, ctes, cache, depth + 1)?;
                let right = self.project_view_body(right, db, ctes, cache, depth + 1)?;
                return left.merge_view_columns(&right, *op);
            }
            _ => return None,
        };
        let mut scope = expr::Scope::new();
        let mut fields = vec![];
        let mut hidden = vec![];
        let mut order = vec![];
        for (factor, op) in select.from.iter().flat_map(|from| {
            std::iter::once((&from.relation, None)).chain(
                from.joins
                    .iter()
                    .map(|j| (&j.relation, Some(&j.join_operator))),
            )
        }) {
            let nested;
            let (base, owner) = match factor {
                TableFactor::Derived {
                    sample: None,
                    lateral: false,
                    subquery,
                    alias: Some(alias),
                } => {
                    let mut inner =
                        self.project_view_query(subquery, db, ctes.clone(), cache, depth + 1)?;
                    inner.apply_view_alias(alias)?;
                    nested = inner;
                    (&nested, alias.name.value.clone())
                }
                TableFactor::Table { name, alias, .. } => {
                    let source = schema::parent(db, name).ok()?;
                    let cte = match name.0.as_slice() {
                        [name] => ctes.get(&name.as_ident().expect("MySQL identifier").value),
                        _ => None,
                    };
                    let base = if let Some(t) = cte {
                        t
                    } else if self.temporary.contains(&source) {
                        return None;
                    } else if let Some(t) = self.tables.get(&source) {
                        t
                    } else {
                        nested = self.project_view(&source, cache, depth + 1)?;
                        &nested
                    };
                    let owner = alias.as_ref().map_or(source, |a| a.name.value.clone());
                    (base, owner)
                }
                _ => return None,
            };
            let start = scope.len();
            scope.extend(base.scope(&owner));
            for (i, mut field) in base.columns.iter().cloned().enumerate() {
                if matches!(op, Some(JoinOperator::LeftOuter(_) | JoinOperator::Left(_))) {
                    field.required = false;
                }
                fields.push(field);
                hidden.push(base.hidden(i));
            }
            if let Some(
                JoinOperator::Inner(JoinConstraint::Using(names))
                | JoinOperator::Join(JoinConstraint::Using(names))
                | JoinOperator::LeftOuter(JoinConstraint::Using(names))
                | JoinOperator::Left(JoinConstraint::Using(names)),
            ) = op
            {
                query::using_keys(&mut scope, start, names, &mut order).ok()?;
            }
        }
        order.extend(order.len()..scope.len());
        let lookup = |e: &Expr| fields.get(col(&scope, e).ok()?);
        let mut output = Table::default();
        for item in &select.projection {
            let (expr, label) = match item {
                SelectItem::ExprWithAliases { .. } => return None,
                SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..) => {
                    let owner = if let SelectItem::QualifiedWildcard(
                        SelectItemQualifiedWildcardKind::ObjectName(n),
                        _,
                    ) = item
                    {
                        Some(n)
                    } else {
                        None
                    };
                    for (offset, &sorted) in order.iter().enumerate() {
                        let i = if owner.is_some() { offset } else { sorted };
                        if !hidden[i] && query::wildcard_matches(owner, &scope[i].0) {
                            output.columns.push(fields[i].clone());
                        }
                    }
                    continue;
                }
                SelectItem::ExprWithAlias { expr, alias } => (expr, Some(&alias.value)),
                SelectItem::UnnamedExpr(expr) => (expr, None),
            };
            let mut column = if let Some(field) = lookup(expr) {
                field.clone()
            } else if let Expr::Value(ValueWithSpan {
                value: Literal::SingleQuotedString(s) | Literal::DoubleQuotedString(s),
                ..
            }) = expr
            {
                Column {
                    name: s.clone(),
                    required: true,
                    default: Text(String::new()),
                    kind: DataType::Varchar(Some(CharacterLength::IntegerLength {
                        length: s.chars().count() as u64,
                        unit: None,
                    })),
                    collation: self
                        .connection_collation
                        .unwrap_or(collation::DEFAULT)
                        .to_owned(),
                }
            } else if matches!(
                expr,
                Expr::Value(ValueWithSpan {
                    value: Literal::Null,
                    ..
                })
            ) {
                Column {
                    name: "NULL".into(),
                    required: false,
                    default: Null,
                    kind: DataType::Varbinary(Some(sqlparser::ast::BinaryLength::IntegerLength {
                        length: 0,
                    })),
                    collation: String::new(),
                }
            } else {
                let signed_difference = self
                    .mode
                    .as_deref()
                    .is_some_and(|m| m.split(',').any(|s| s == "NO_UNSIGNED_SUBTRACTION"));
                let field = numeric::numeric_field(expr, &lookup, signed_difference)?;
                let kind = if field.decimal {
                    DataType::Decimal(ExactNumberInfo::PrecisionAndScale(
                        field.precision.into(),
                        field.scale.into(),
                    ))
                } else if field.unsigned {
                    DataType::BigIntUnsigned(None)
                } else {
                    DataType::BigInt(None)
                };
                Column {
                    name: expr.to_string(),
                    default: projected_default(&kind, field.required)?,
                    kind,
                    required: field.required,
                    collation: String::new(),
                }
            };
            if let Some(label) = label {
                column.name.clone_from(label);
            }
            output.columns.push(column);
        }
        Some(output)
    }

    pub(crate) fn permanent(&self) -> impl Iterator<Item = (&String, &Table)> {
        self.tables
            .iter()
            // Materialized CTEs and derived tables have no DDL and are query-local.
            .filter(|(name, t)| t.definition.is_some() && !self.temporary.contains(*name))
    }
    pub(crate) fn metadata(&self, kind: &str) -> Result<Table> {
        let mut rows = vec![];
        if let Some(table) = self.system_table(kind)? {
            return Ok(table);
        }
        let columns: &[&str] = match kind.to_ascii_uppercase().as_str() {
            "SCHEMATA" => {
                rows.push(vec![
                    Text("information_schema".into()),
                    Text("utf8mb3".into()),
                    Text("utf8mb3_general_ci".into()),
                ]);
                rows.push({
                    let (charset, collate) = self.schema_defaults("ddl_test");
                    vec![Text("ddl_test".into()), Text(charset), Text(collate)]
                });
                rows.extend(self.schemas.iter().map(|n| {
                    let (charset, collate) = self.schema_defaults(n);
                    vec![Text(n.clone()), Text(charset), Text(collate)]
                }));
                &[
                    "SCHEMA_NAME",
                    "DEFAULT_CHARACTER_SET_NAME",
                    "DEFAULT_COLLATION_NAME",
                ]
            }
            "EVENTS" => {
                rows = self.event_rows();
                events::COLUMNS
            }
            "TRIGGERS" => {
                for (name, t) in self.triggers.iter() {
                    if !self.server.can_trigger(&t.table) {
                        continue;
                    }
                    let (user, host) = t.definer.as_ref().unwrap();
                    rows.push(vec![
                        Text(schema::parts(name).0.into()),
                        Text(t.display_name.clone()),
                        Text(t.event.clone()),
                        Text(schema::parts(&t.table).1.into()),
                        Text(if t.before { "BEFORE" } else { "AFTER" }.into()),
                        Num(t.order as i64),
                        Text(schema::parts(&t.table).0.into()),
                        Text("ROW".into()),
                        Text(format!("{user}@{host}")),
                        Text(
                            t.mode
                                .as_deref()
                                .unwrap_or(diagnostics::DEFAULT_MODE)
                                .into(),
                        ),
                        Text(t.statement.clone()),
                        Text("def".into()),
                        Text("def".into()),
                        Text("OLD".into()),
                        Text("NEW".into()),
                    ]);
                }
                &[
                    "TRIGGER_SCHEMA",
                    "TRIGGER_NAME",
                    "EVENT_MANIPULATION",
                    "EVENT_OBJECT_TABLE",
                    "ACTION_TIMING",
                    "ACTION_ORDER",
                    "EVENT_OBJECT_SCHEMA",
                    "ACTION_ORIENTATION",
                    "DEFINER",
                    "SQL_MODE",
                    "ACTION_STATEMENT",
                    "TRIGGER_CATALOG",
                    "EVENT_OBJECT_CATALOG",
                    "ACTION_REFERENCE_OLD_ROW",
                    "ACTION_REFERENCE_NEW_ROW",
                ]
            }
            "ROUTINES" => {
                let functions = self
                    .routines
                    .iter()
                    .map(|(name, (_, _, security))| (name, "FUNCTION", security));
                let procedures = self
                    .procedures
                    .iter()
                    .map(|(name, p)| (name, "PROCEDURE", &p.security));
                for (name, kind, security) in functions.chain(procedures) {
                    let account = security.definer.as_ref().unwrap();
                    let show_definition = self.server.principal() == *account
                        || self.server.permits("SELECT", "*", "*")
                        || self.server.permits("SHOW_ROUTINE", "*", "*");
                    if !show_definition && !self.server.can_view_routine(kind, name) {
                        continue;
                    }
                    rows.push(vec![
                        Text(schema::parts(name).0.into()),
                        Text(security.display_name.clone()),
                        Text(kind.into()),
                        Text(
                            if security.invoker {
                                "INVOKER"
                            } else {
                                "DEFINER"
                            }
                            .into(),
                        ),
                        Text(format!("{}@{}", account.0, account.1)),
                        Text(
                            security
                                .mode
                                .as_deref()
                                .unwrap_or(diagnostics::DEFAULT_MODE)
                                .into(),
                        ),
                        Text(security.comment.clone()),
                        Text(security.access.into()),
                        Text(if security.deterministic { "YES" } else { "NO" }.into()),
                        Text("SQL".into()),
                        Text("SQL".into()),
                        Text(security.display_name.clone()),
                        Text("def".into()),
                        Text(security.database_collation.clone()),
                        Text(security.data_type.clone()),
                        if show_definition {
                            Text(security.definition.clone())
                        } else {
                            Null
                        },
                    ]);
                }
                &[
                    "ROUTINE_SCHEMA",
                    "ROUTINE_NAME",
                    "ROUTINE_TYPE",
                    "SECURITY_TYPE",
                    "DEFINER",
                    "SQL_MODE",
                    "ROUTINE_COMMENT",
                    "SQL_DATA_ACCESS",
                    "IS_DETERMINISTIC",
                    "EXTERNAL_LANGUAGE",
                    "ROUTINE_BODY",
                    "SPECIFIC_NAME",
                    "ROUTINE_CATALOG",
                    "DATABASE_COLLATION",
                    "DATA_TYPE",
                    "ROUTINE_DEFINITION",
                ]
            }
            "VIEWS" => {
                for (name, view) in self.views.iter() {
                    let Some(definition) =
                        self.server
                            .view_metadata(name, view, self.has_column_grants(name))
                    else {
                        continue;
                    };
                    rows.push(vec![
                        Text(schema::parts(name).0.into()),
                        Text(schema::parts(name).1.into()),
                        Text(
                            self.wildcard_definition(name, &view.query, &definition)
                                .unwrap_or(definition),
                        ),
                        Text(format!("{}@{}", view.definer.0, view.definer.1)),
                        Text(if view.invoker { "INVOKER" } else { "DEFINER" }.into()),
                        Text(view.check.label().into()),
                        Text(
                            if self.updatable_view(&view.query, schema::parts(name).0) {
                                "YES"
                            } else {
                                "NO"
                            }
                            .into(),
                        ),
                    ]);
                }
                &[
                    "TABLE_SCHEMA",
                    "TABLE_NAME",
                    "VIEW_DEFINITION",
                    "DEFINER",
                    "SECURITY_TYPE",
                    "CHECK_OPTION",
                    "IS_UPDATABLE",
                ]
            }
            name @ ("CHARACTER_SETS" | "COLLATIONS" | "COLLATION_CHARACTER_SET_APPLICABILITY") => {
                // Generated by differential/export-charsets.mjs. Discovery covers
                // more collations than the comparison engine can execute.
                let data = if name == "CHARACTER_SETS" {
                    include_str!("catalog/character_sets.tsv")
                } else {
                    include_str!("catalog/collations.tsv")
                };
                let mut lines = data.lines();
                let mut fields: Vec<_> = lines.next().unwrap().split('\t').collect();
                if name == "COLLATION_CHARACTER_SET_APPLICABILITY" {
                    fields.truncate(2);
                }
                for line in lines {
                    rows.push(
                        fields
                            .iter()
                            .zip(line.split('\t'))
                            .map(|(field, value)| match *field {
                                "ID" | "MAXLEN" | "SORTLEN" => Num(value.parse().unwrap()),
                                _ => Text(value.into()).with_mode("utf8mb3_general_ci"),
                            })
                            .collect(),
                    );
                }
                return Ok(Table::virtual_table(&fields, rows));
            }
            "TABLES" => {
                for (name, _) in self.views.iter() {
                    rows.push(vec![
                        Text(schema::parts(name).0.into()),
                        Text(schema::parts(name).1.into()),
                        Text("VIEW".into()),
                        Null,
                        Null,
                        Text("VIEW".into()),
                        Null,
                        Null,
                        Null,
                        Null,
                        Null,
                    ]);
                }
                for (key_name, t) in self.permanent() {
                    let (db_name, local) = schema::parts(key_name);
                    let name = &local.to_string();
                    let (data, index) = t.partition_sizes()?.into_iter().fold(
                        (0i64, 0i64),
                        |(d, i), (data, index)| (d.saturating_add(data), i.saturating_add(index)),
                    );
                    let engine = match t.engine().as_str() {
                        "MYISAM" => "MyISAM",
                        "MEMORY" => "MEMORY",
                        _ => "InnoDB",
                    };
                    rows.push(vec![
                        Text(db_name.into()),
                        Text(name.clone()),
                        Text("BASE TABLE".into()),
                        Text(engine.into()),
                        Num(t.rows.size() as i64),
                        Text(match t.ddl().comment.as_ref().or_else(|| {
                            let CreateTableOptions::Plain(options) = &t.ddl().table_options else {
                                return None;
                            };
                            options.iter().find_map(|option| match option {
                                SqlOption::Comment(comment) => Some(comment),
                                _ => None,
                            })
                        }) {
                            Some(CommentDef::WithEq(s) | CommentDef::WithoutEq(s)) => s.clone(),
                            None => String::new(),
                        }),
                        Text(
                            match t.options.row_format.as_deref() {
                                Some("COMPRESSED") => "Compressed",
                                Some("REDUNDANT") => "Redundant",
                                Some("COMPACT") => "Compact",
                                _ => "Dynamic",
                            }
                            .into(),
                        ),
                        Text(ddl_option(t.ddl(), "COLLATE").unwrap_or_else(|| {
                            ddl_option(t.ddl(), "DEFAULT CHARSET")
                                .as_deref()
                                .and_then(|cs| collation::conversion_mode(cs, false).ok())
                                .unwrap_or(collation::DEFAULT)
                                .into()
                        })),
                        Num(data),
                        Num(index),
                        Text(t.create_options()),
                    ]);
                }
                &[
                    "TABLE_SCHEMA",
                    "TABLE_NAME",
                    "TABLE_TYPE",
                    "ENGINE",
                    "TABLE_ROWS",
                    "TABLE_COMMENT",
                    "ROW_FORMAT",
                    "TABLE_COLLATION",
                    "DATA_LENGTH",
                    "INDEX_LENGTH",
                    "CREATE_OPTIONS",
                ]
            }
            "PARTITIONS" => {
                for (key_name, t) in self.permanent() {
                    let (db_name, local) = schema::parts(key_name);
                    let name = &local.to_string();
                    t.partition_rows(db_name, name, &mut rows)?;
                }
                &[
                    "TABLE_SCHEMA",
                    "TABLE_NAME",
                    "PARTITION_NAME",
                    "SUBPARTITION_NAME",
                    "PARTITION_METHOD",
                    "SUBPARTITION_METHOD",
                    "PARTITION_EXPRESSION",
                    "SUBPARTITION_EXPRESSION",
                    "PARTITION_DESCRIPTION",
                    "PARTITION_ORDINAL_POSITION",
                    "SUBPARTITION_ORDINAL_POSITION",
                    "PARTITION_COMMENT",
                    "DATA_LENGTH",
                    "INDEX_LENGTH",
                ]
            }
            "COLUMNS" => {
                use std::borrow::Cow;
                let tables = self.permanent().map(|(k, t)| (k, Cow::Borrowed(t)));
                let views = self
                    .views
                    .iter()
                    .filter_map(|(k, _)| self.view_columns(k).map(|t| (k, Cow::Owned(t))));
                for (key_name, t) in tables.chain(views) {
                    let (db_name, local) = schema::parts(key_name);
                    let visible = self.visible_columns(db_name, local);
                    let name = &local.to_string();
                    for (i, c) in t.columns.iter().enumerate() {
                        if visible
                            .as_ref()
                            .is_some_and(|names| !names.contains(&c.name.to_ascii_lowercase()))
                        {
                            continue;
                        }
                        let character = matches!(
                            c.kind,
                            DataType::Varchar(_)
                                | DataType::Char(_)
                                | DataType::Text
                                | DataType::TinyText
                                | DataType::MediumText
                                | DataType::LongText
                                | DataType::Enum(..)
                                | DataType::Set(_)
                        );
                        let charset = c.collation.split('_').next().unwrap_or("utf8mb4");
                        let bytes = match charset {
                            "latin1" | "ascii" => 1,
                            "utf8" | "utf8mb3" => 3,
                            _ => 4,
                        };
                        let lengths = match c.kind {
                            DataType::Char(Some(CharacterLength::IntegerLength {
                                length, ..
                            }))
                            | DataType::Varchar(Some(CharacterLength::IntegerLength {
                                length,
                                ..
                            })) => Some((length, length * bytes)),
                            DataType::Char(None) => Some((1, bytes)),
                            DataType::TinyText => Some((255, 255)),
                            DataType::Text => Some((65535, 65535)),
                            DataType::MediumText => Some((16777215, 16777215)),
                            DataType::LongText => Some((4294967295, 4294967295)),
                            _ => binary::width(&c.kind).map(|size| (size, size)),
                        };
                        let ty = t.column_type_name(c);
                        let simple = ty.split(['(', ' ']).next().unwrap().to_ascii_lowercase();
                        let (digits, scale) = match c.kind {
                            DataType::Decimal(spec) => {
                                let (p, s) = precision(spec)?;
                                (Num(p.into()), Num(s.into()))
                            }
                            DataType::Int(_)
                            | DataType::Integer(_)
                            | DataType::IntUnsigned(_)
                            | DataType::IntegerUnsigned(_) => (Num(10), Num(0)),
                            DataType::BigInt(_) => (Num(19), Num(0)),
                            DataType::BigIntUnsigned(_) => (Num(20), Num(0)),
                            DataType::SmallInt(_) | DataType::SmallIntUnsigned(_) => {
                                (Num(5), Num(0))
                            }
                            DataType::MediumInt(_) => (Num(7), Num(0)),
                            DataType::MediumIntUnsigned(_) => (Num(8), Num(0)),
                            DataType::Double(_) | DataType::DoublePrecision => (Num(22), Null),
                            DataType::Float(_) => (Num(12), Null),
                            DataType::TinyIntUnsigned(_) => (Num(3), Num(0)),
                            DataType::TinyInt(_) | DataType::Boolean | DataType::Bool => {
                                (Num(3), Num(0))
                            }
                            _ => (Null, Null),
                        };
                        let nullable = if c.required { "NO" } else { "YES" };
                        rows.push(vec![
                            Text(db_name.into()),
                            Text(name.clone()),
                            Text(c.name.clone()),
                            Num((i + 1) as i64),
                            Text(simple),
                            Text(ty.to_ascii_lowercase()),
                            Text(nullable.into()),
                            t.column_default(i),
                            digits,
                            scale,
                            Text(t.key_flag(i).into()),
                            Text(t.extra(i)),
                            if character { Text(c.collation.clone()) } else { Null },
                            lengths.map_or(Null, |(n, _)| Num(n as i64)),
                            lengths.map_or(Null, |(_, n)| Num(n as i64)),
                            Text(t.column_comment(i).into()),
                            match c.kind {
                                DataType::Time(p, _)
                                | DataType::Datetime(p)
                                | DataType::Timestamp(p, _) => Num(p.unwrap_or(0) as i64),
                                _ => Null,
                            },
                            if character { Text(charset.into()) } else { Null },
                            Text(t.generation_expression(i)),
                            Null, // No SRID constraint on supported columns.
                        ]);
                    }
                }
                &[
                    "TABLE_SCHEMA",
                    "TABLE_NAME",
                    "COLUMN_NAME",
                    "ORDINAL_POSITION",
                    "DATA_TYPE",
                    "COLUMN_TYPE",
                    "IS_NULLABLE",
                    "COLUMN_DEFAULT",
                    "NUMERIC_PRECISION",
                    "NUMERIC_SCALE",
                    "COLUMN_KEY",
                    "EXTRA",
                    "COLLATION_NAME",
                    "CHARACTER_MAXIMUM_LENGTH",
                    "CHARACTER_OCTET_LENGTH",
                    "COLUMN_COMMENT",
                    "DATETIME_PRECISION",
                    "CHARACTER_SET_NAME",
                    "GENERATION_EXPRESSION",
                    "SRS_ID",
                ]
            }
            "REFERENTIAL_CONSTRAINTS" | "KEY_COLUMN_USAGE" => {
                let usage = kind.eq_ignore_ascii_case("KEY_COLUMN_USAGE");
                for (key, t) in self.permanent() {
                    let (db, table) = schema::parts(key);
                    let identity =
                        |label: &str| vec![Text("def".into()), Text(db.into()), Text(label.into())];
                    let column = |label: &str, i: usize, field: usize| {
                        let mut row = identity(label);
                        row.extend([
                            Text("def".into()),
                            Text(db.into()),
                            Text(table.into()),
                            Text(t.columns[field].name.clone()),
                            Num((i + 1) as i64),
                        ]);
                        row
                    };
                    if usage {
                        for idx in t.indexes.values().filter(|idx| idx.unique) {
                            for (i, &field) in idx.fields.iter().enumerate() {
                                let mut row = column(&idx.label, i, field);
                                row.extend([Null, Null, Null, Null]);
                                rows.push(row);
                            }
                        }
                    }
                    if t.engine() != "INNODB" {
                        continue;
                    }
                    for fk in &t.ddl().constraints {
                        let TableConstraint::ForeignKey(ForeignKeyConstraint {
                            name: Some(n),
                            columns,
                            foreign_table,
                            referred_columns,
                            on_update,
                            on_delete,
                            ..
                        }) = fk
                        else {
                            continue;
                        };
                        let parent_key = schema::parent(db, foreign_table)?;
                        let (owner, parent_name) = schema::parts(&parent_key);
                        // A dump can define the child before the parent.
                        let parent = self.tables.get(&parent_key);
                        if usage {
                            for (i, (field, target)) in t
                                .fields(columns)?
                                .into_iter()
                                .zip(referred_columns)
                                .enumerate()
                            {
                                let mut row = column(&n.value, i, field);
                                row.extend([
                                    Num((i + 1) as i64),
                                    Text(owner.into()),
                                    Text(parent_name.into()),
                                    Text(
                                        parent
                                            .and_then(|p| {
                                                p.fields(std::slice::from_ref(target))
                                                    .ok()
                                                    .map(|f| p.columns[f[0]].name.clone())
                                            })
                                            .unwrap_or_else(|| target.value.clone()),
                                    ),
                                ]);
                                rows.push(row);
                            }
                        } else {
                            let mut row = identity(&n.value);
                            let action = |a: Option<ReferentialAction>| {
                                Text(a.unwrap_or(ReferentialAction::NoAction).to_string())
                            };
                            row.extend([
                                Text("def".into()),
                                Text(owner.into()),
                                parent
                                    .and_then(|p| p.parent_index(&p.fields(referred_columns).ok()?))
                                    .map_or(Null, |idx| Text(idx.label.clone())),
                                Text("NONE".into()),
                                action(*on_update),
                                action(*on_delete),
                                Text(table.into()),
                                Text(parent_name.into()),
                            ]);
                            rows.push(row);
                        }
                    }
                }
                if usage {
                    &[
                        "CONSTRAINT_CATALOG",
                        "CONSTRAINT_SCHEMA",
                        "CONSTRAINT_NAME",
                        "TABLE_CATALOG",
                        "TABLE_SCHEMA",
                        "TABLE_NAME",
                        "COLUMN_NAME",
                        "ORDINAL_POSITION",
                        "POSITION_IN_UNIQUE_CONSTRAINT",
                        "REFERENCED_TABLE_SCHEMA",
                        "REFERENCED_TABLE_NAME",
                        "REFERENCED_COLUMN_NAME",
                    ]
                } else {
                    &[
                        "CONSTRAINT_CATALOG",
                        "CONSTRAINT_SCHEMA",
                        "CONSTRAINT_NAME",
                        "UNIQUE_CONSTRAINT_CATALOG",
                        "UNIQUE_CONSTRAINT_SCHEMA",
                        "UNIQUE_CONSTRAINT_NAME",
                        "MATCH_OPTION",
                        "UPDATE_RULE",
                        "DELETE_RULE",
                        "TABLE_NAME",
                        "REFERENCED_TABLE_NAME",
                    ]
                }
            }
            "CHECK_CONSTRAINTS" => {
                for (name, t) in self.permanent() {
                    for (n, expr) in constraints::checks(t.ddl()) {
                        let mut clause = expr.clone();
                        let _ = visit_expressions_mut(&mut clause, |e| {
                            if let Expr::Identifier(id) = e {
                                id.quote_style = Some('`');
                            }
                            std::ops::ControlFlow::<()>::Continue(())
                        });
                        let text = if matches!(clause, Expr::BinaryOp { .. }) {
                            format!("({clause})")
                        } else {
                            clause.to_string()
                        };
                        rows.push(vec![
                            Text("def".into()),
                            Text(schema::parts(name).0.into()),
                            Text(n.value.clone()),
                            Text(text),
                        ]);
                    }
                }
                &[
                    "CONSTRAINT_CATALOG",
                    "CONSTRAINT_SCHEMA",
                    "CONSTRAINT_NAME",
                    "CHECK_CLAUSE",
                ]
            }
            "TABLE_CONSTRAINTS" => {
                for (key_name, t) in self.permanent() {
                    let (db_name, local) = schema::parts(key_name);
                    let name = &local.to_string();
                    let mut emit = |key: String, kind: &str| {
                        let enabled = kind != "CHECK"
                            || !t
                                .options
                                .disabled_checks
                                .contains(&key.to_ascii_lowercase());
                        rows.push(vec![
                            Text(db_name.into()),
                            Text(db_name.into()),
                            Text(name.clone()),
                            Text(key),
                            Text(kind.into()),
                            Text(if enabled { "YES" } else { "NO" }.into()),
                        ])
                    };
                    for (key, idx) in &t.indexes {
                        if key == "primary" {
                            emit("PRIMARY".into(), "PRIMARY KEY");
                        } else if idx.unique {
                            emit(idx.label.clone(), "UNIQUE");
                        }
                    }
                    let mut checks = 0;
                    let mut foreign = 0;
                    for k in &t.ddl().constraints {
                        match k {
                            TableConstraint::Check(CheckConstraint { name: n, .. }) => {
                                checks += 1;
                                emit(
                                    n.as_ref().map_or_else(
                                        || format!("{name}_chk_{checks}"),
                                        |v| v.value.clone(),
                                    ),
                                    "CHECK",
                                );
                            }
                            TableConstraint::ForeignKey(ForeignKeyConstraint {
                                name: n, ..
                            }) if t.engine() == "INNODB" => {
                                foreign += 1;
                                emit(
                                    n.as_ref().map_or_else(
                                        || format!("{name}_ibfk_{foreign}"),
                                        |v| v.value.clone(),
                                    ),
                                    "FOREIGN KEY",
                                );
                            }
                            _ => {}
                        }
                    }
                    for col in &t.ddl().columns {
                        for opt in &col.options {
                            match opt.option {
                                ColumnOption::Check(_) => {
                                    checks += 1;
                                    emit(
                                        opt.name.as_ref().map_or_else(
                                            || format!("{name}_chk_{checks}"),
                                            |n| n.value.clone(),
                                        ),
                                        "CHECK",
                                    );
                                }
                                ColumnOption::ForeignKey { .. } if t.engine() == "INNODB" => {
                                    foreign += 1;
                                    emit(format!("{name}_ibfk_{foreign}"), "FOREIGN KEY");
                                }
                                _ => {}
                            }
                        }
                    }
                }
                &[
                    "CONSTRAINT_SCHEMA",
                    "TABLE_SCHEMA",
                    "TABLE_NAME",
                    "CONSTRAINT_NAME",
                    "CONSTRAINT_TYPE",
                    "ENFORCED",
                ]
            }
            "STATISTICS" => {
                for (key_name, t) in self.permanent() {
                    let (db, name) = schema::parts(key_name);
                    let Ok(expressions) = self.index_expression_access(key_name) else {
                        continue;
                    };
                    for (index, idx) in &t.indexes {
                        for (i, part) in t.index_parts(index, idx).into_iter().enumerate() {
                            if !expressions && part.expression.is_some() {
                                continue;
                            }
                            rows.push(vec![
                                Text("def".into()),
                                Text(db.into()),
                                Text(name.into()),
                                Num((!idx.unique) as i64),
                                Text(db.into()),
                                Text(idx.label.clone()),
                                Num((i + 1) as i64),
                                part.column.map_or(Null, Text),
                                if idx.fulltext {
                                    Null
                                } else {
                                    Text(part.collation.into())
                                },
                                Num(if idx.fulltext {
                                    t.rows.size()
                                } else {
                                    idx.cardinality(i)
                                } as i64),
                                part.prefix.map_or(Null, |n| Num(n as i64)),
                                Null,
                                Text(part.nullable.into()),
                                Text(
                                    if idx.fulltext {
                                        "FULLTEXT"
                                    } else if t.spatial_keys.contains(index) {
                                        "SPATIAL"
                                    } else {
                                        "BTREE"
                                    }
                                    .into(),
                                ),
                                Text(String::new()),
                                Text(
                                    t.options
                                        .index_comments
                                        .get(index)
                                        .cloned()
                                        .unwrap_or_default(),
                                ),
                                Text(t.visibility(index).into()),
                                part.expression.map_or(Null, Text),
                            ]);
                        }
                    }
                }
                &[
                    "TABLE_CATALOG",
                    "TABLE_SCHEMA",
                    "TABLE_NAME",
                    "NON_UNIQUE",
                    "INDEX_SCHEMA",
                    "INDEX_NAME",
                    "SEQ_IN_INDEX",
                    "COLUMN_NAME",
                    "COLLATION",
                    "CARDINALITY",
                    "SUB_PART",
                    "PACKED",
                    "NULLABLE",
                    "INDEX_TYPE",
                    "COMMENT",
                    "INDEX_COMMENT",
                    "IS_VISIBLE",
                    "EXPRESSION",
                ]
            }
            _ => return Err("unsupported information_schema relation".into()),
        };
        // Metadata identifiers use different collations. Schema and table
        // names remain binary on case-sensitive installations.
        for (i, column) in columns.iter().enumerate() {
            let mode = match *column {
                "ROUTINE_NAME"
                | "EVENT_NAME"
                | "TRIGGER_NAME"
                | "CHARACTER_SET_NAME"
                | "COLLATION_NAME"
                | "TABLE_COLLATION"
                | "DEFAULT_COLLATION_NAME"
                | "DEFAULT_CHARACTER_SET_NAME" => "utf8mb3_general_ci",
                "INDEX_NAME"
                | "CONSTRAINT_NAME"
                | "UNIQUE_CONSTRAINT_NAME"
                | "COLUMN_NAME"
                | "REFERENCED_COLUMN_NAME" => "utf8mb3_tolower_ci",
                _ => continue,
            };
            for row in &mut rows {
                row[i] = row[i].with_mode(mode);
            }
        }
        let mut table = Table::virtual_table(columns, rows);
        if kind.eq_ignore_ascii_case("columns") {
            for column in &mut table.columns {
                if matches!(
                    column.name.as_str(),
                    "COLUMN_DEFAULT" | "COLUMN_TYPE" | "COLUMN_COMMENT" | "DATA_TYPE" | "GENERATION_EXPRESSION"
                ) {
                    column.collation = "utf8mb3_bin".into();
                }
            }
        }
        if kind.eq_ignore_ascii_case("triggers") {
            for column in &mut table.columns {
                let labels: &[&str] = match column.name.as_str() {
                    "ACTION_TIMING" => &["BEFORE", "AFTER"],
                    "EVENT_MANIPULATION" => &["INSERT", "UPDATE", "DELETE"],
                    _ => continue,
                };
                column.kind = DataType::Enum(
                    labels
                        .iter()
                        .map(|s| EnumMember::Name((*s).into()))
                        .collect(),
                    None,
                );
            }
        }
        Ok(table)
    }
}

// MySQL stores the normalized formula in COLUMNS, including identifier
// quotes, escaped string literals and expanded JSON extraction operators.
pub(super) fn generation_sql(expr: &Expr, display_quote: Option<bool>) -> String {
    let render = |e: &Expr| generation_sql(e, display_quote);
    use BinaryOperator::{Arrow, LongArrow};
    match expr {
        Expr::Nested(e) => render(e),
        Expr::Identifier(id) => {
            syntax::show_ident(&id.value, display_quote.unwrap_or(true)).to_string()
        }
        Expr::Value(ValueWithSpan {
            value: Literal::SingleQuotedString(s) | Literal::DoubleQuotedString(s),
            ..
        }) => {
            let literal = Literal::SingleQuotedString(s.clone())
                .to_string()
                .replace('\\', "\\\\");
            if display_quote.is_some() {
                format!("_utf8mb4{literal}")
            } else {
                format!("_utf8mb4{}", literal.replace('\'', "\\'"))
            }
        }
        Expr::Prefixed {
            prefix: sqlparser::ast::Ident {
                value: introducer, ..
            },
            value,
        } if introducer.eq_ignore_ascii_case("_utf8mb4")
            && matches!(&**value, Expr::Value(v) if matches!(v.value, Literal::SingleQuotedString(_) | Literal::DoubleQuotedString(_))) =>
        {
            render(value)
        }
        Expr::BinaryOp { left, op, right } => {
            let l = render(left);
            let r = render(right);
            match op {
                Arrow => format!("json_extract({l},{r})"),
                LongArrow => format!("json_unquote(json_extract({l},{r}))"),
                _ => format!("({l} {op} {r})"),
            }
        }
        Expr::Floor { expr, .. } => format!("floor({})", render(expr)),
        Expr::Ceil { expr, .. } => format!("ceiling({})", render(expr)),
        Expr::Function(f) => {
            let name = f.name.to_string().to_ascii_lowercase();
            if let FunctionArguments::List(list) = &f.args {
                let args = list
                    .args
                    .iter()
                    .map(|a| match a {
                        FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => render(e),
                        _ => a.to_string(),
                    })
                    .collect::<Vec<_>>();
                if name == "mod" && args.len() == 2 {
                    return format!("({} % {})", args[0], args[1]);
                }
                return format!("{name}({})", args.join(","));
            }
            f.to_string()
        }
        _ => {
            let mut copy = expr.clone();
            let _ = visit_expressions_mut(&mut copy, |e| {
                if let Expr::Identifier(id) = e {
                    id.quote_style = syntax::show_quote(&id.value, display_quote.unwrap_or(true));
                }
                std::ops::ControlFlow::<()>::Continue(())
            });
            copy.to_string()
        }
    }
}

fn record(names: &[&str], values: Vec<Value>, arrays: bool) -> Value {
    if arrays {
        Value::Array(values)
    } else {
        Value::Object(names.iter().map(|s| s.to_string()).zip(values).collect())
    }
}
impl Index {
    // Index keys are ordered, so each distinct prefix starts a contiguous run.
    fn cardinality(&self, field: usize) -> usize {
        if field + 1
            == self
                .expression
                .as_ref()
                .map_or(self.fields.len(), |parts| parts.len())
        {
            return self.entries.size();
        }
        let mut last = None;
        let mut distinct = 0;
        for key in self.entries.keys() {
            let prefix = &key[..=field];
            if last != Some(prefix) {
                distinct += 1;
                last = Some(prefix);
            }
        }
        distinct
    }
}

struct IndexPart {
    column: Option<String>,
    expression: Option<String>,
    prefix: Option<usize>,
    nullable: &'static str,
    collation: &'static str,
}

impl Table {
    // SHOW INDEX and STATISTICS must expose identical key parts.
    fn index_parts(&self, name: &str, idx: &Index) -> Vec<IndexPart> {
        if let Some(parts) = &idx.expression {
            return parts
                .iter()
                .map(|part| {
                    let nullable = part.array.is_some()
                        || self
                            .columns
                            .iter()
                            .enumerate()
                            .any(|(i, c)| !c.required && part.term.references(i));
                    IndexPart {
                        column: match part.term {
                            Term::Field(i) if part.expression.is_none() => {
                                Some(self.columns[i].name.clone())
                            }
                            _ => None,
                        },
                        expression: part.expression.clone(),
                        prefix: None,
                        nullable: if nullable { "YES" } else { "" },
                        collation: if part.descending { "D" } else { "A" },
                    }
                })
                .collect();
        }
        idx.fields
            .iter()
            .enumerate()
            .map(|(i, &field)| {
                let c = &self.columns[field];
                let descending = self
                    .options
                    .descending
                    .contains(&(name.to_owned(), c.name.to_ascii_lowercase()));
                IndexPart {
                    column: Some(c.name.clone()),
                    expression: None,
                    prefix: idx.prefixes[i],
                    nullable: if c.required { "" } else { "YES" },
                    collation: if descending { "D" } else { "A" },
                }
            })
            .collect()
    }

    pub(crate) fn show_indexes(
        &self,
        table: &str,
        arrays: bool,
        filter: Option<&Expr>,
        args: &mut Args,
        expressions: bool,
    ) -> Result<Value> {
        let columns = [
            "Table",
            "Non_unique",
            "Key_name",
            "Seq_in_index",
            "Column_name",
            "Collation",
            "Cardinality",
            "Sub_part",
            "Packed",
            "Null",
            "Index_type",
            "Comment",
            "Index_comment",
            "Visible",
            "Expression",
        ];
        let predicate = filter
            .map(|expr| {
                let scope = columns
                    .iter()
                    .map(|c| (String::new(), c.to_string()))
                    .collect();
                Term::bind(expr, &scope, args)
            })
            .transpose()?;
        let mut rows = Vec::new();
        let mut indexes: Vec<_> = self.indexes.iter().collect();
        indexes.sort_by_key(|(name, idx)| (name.as_str() != "primary", !idx.unique));
        for (name, idx) in indexes {
            let label = idx.label.as_str();
            let spatial = self.spatial_keys.contains(name);
            for (i, part) in self.index_parts(name, idx).into_iter().enumerate() {
                if !expressions && part.expression.is_some() {
                    continue;
                }
                let row = vec![
                    Text(table.into()),
                    Num(i64::from(!idx.unique)),
                    Text(label.into()),
                    Num((i + 1) as i64),
                    part.column.map_or(Null, Text),
                    if idx.fulltext {
                        Null
                    } else {
                        Text(part.collation.into())
                    },
                    Num(if idx.fulltext {
                        self.rows.size()
                    } else {
                        idx.cardinality(i)
                    } as i64),
                    part.prefix.map_or(Null, |n| Num(n as i64)),
                    Null,
                    Text(part.nullable.into()),
                    Text(
                        if idx.fulltext {
                            "FULLTEXT"
                        } else if spatial {
                            "SPATIAL"
                        } else {
                            "BTREE"
                        }
                        .into(),
                    ),
                    Text(String::new()),
                    Text(
                        self.options
                            .index_comments
                            .get(name)
                            .cloned()
                            .unwrap_or_default(),
                    ),
                    Text(self.visibility(name).into()),
                    part.expression.map_or(Null, Text),
                ];
                if let Some(term) = &predicate {
                    if !term.matches(&row)? {
                        continue;
                    }
                }
                rows.push(record(
                    &columns,
                    row.iter().map(Cell::json).collect(),
                    arrays,
                ));
            }
        }
        Ok(json!({"columns":columns,"rows":rows}))
    }
    pub(super) fn key_flag(&self, i: usize) -> &'static str {
        if self
            .indexes
            .get("primary")
            .is_some_and(|k| k.fields.contains(&i))
        {
            "PRI"
        } else if self.indexes.values().any(|k| k.unique && k.fields == [i]) {
            "UNI"
        } else if self.indexes.values().any(|k| k.fields.first() == Some(&i)) {
            "MUL"
        } else {
            ""
        }
    }
    fn extra(&self, i: usize) -> String {
        let mut extra = self.column_attributes(i);
        if self.hidden(i) {
            if !extra.is_empty() {
                extra.push(' ');
            }
            extra.push_str("INVISIBLE");
        }
        extra
    }
    fn column_attributes(&self, i: usize) -> String {
        if self.auto == Some(i) {
            "auto_increment"
        } else if self.rules.generated.contains_key(&i) {
            if self.ddl().columns[i].to_string().contains("STORED") {
                "STORED GENERATED"
            } else {
                "VIRTUAL GENERATED"
            }
        } else if let Some(Term::Clock(_, precision)) = self.rules.updates.get(&i) {
            let prefix = if self.rules.defaults.contains_key(&i) {
                "DEFAULT_GENERATED "
            } else {
                ""
            };
            let mut extra = format!("{prefix}on update CURRENT_TIMESTAMP");
            if *precision > 0 {
                extra.push_str(&format!("({precision})"));
            }
            return extra;
        } else if self.rules.defaults.contains_key(&i) {
            "DEFAULT_GENERATED"
        } else {
            ""
        }
        .into()
    }
    fn generation_expression(&self, i: usize) -> String {
        if !self.rules.generated.contains_key(&i) {
            return String::new();
        }
        self.ddl().columns[i]
            .options
            .iter()
            .find_map(|o| {
                if let ColumnOption::Generated {
                    generation_expr: Some(expr),
                    ..
                } = &o.option
                {
                    Some(generation_sql(expr, None))
                } else {
                    None
                }
            })
            .unwrap_or_default()
    }
    fn column_comment(&self, i: usize) -> &str {
        self.definition
            .as_ref()
            .and_then(|d| d.columns.get(i))
            .and_then(|c| {
                c.options.iter().rev().find_map(|o| match &o.option {
                    ColumnOption::Comment(text) => Some(text.as_str()),
                    _ => None,
                })
            })
            .unwrap_or("")
    }
    fn column_default(&self, i: usize) -> Cell {
        if let Some(Term::Clock(name, p)) = self.rules.defaults.get(&i) {
            return Text(if *p == 0 {
                name.clone()
            } else {
                format!("{name}({p})")
            });
        }
        let v = self.columns[i].default.json();
        match v {
            Value::Null => Null,
            Value::String(t) => Text(t),
            v => Text(v.to_string()),
        }
    }
    fn describe(&self, arrays: bool, full: bool, privileges: impl Fn(&str) -> String) -> Value {
        let mut columns = vec!["Field", "Type", "Null", "Key", "Default", "Extra"];
        if full {
            columns.insert(2, "Collation");
            columns.extend(["Privileges", "Comment"]);
        }
        let rows: Vec<_> = self
            .columns
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                let rights = privileges(&c.name);
                if rights.is_empty() {
                    return None;
                }
                let mut values = vec![
                    json!(c.name),
                    json!(self.column_type_name(c).to_ascii_lowercase()),
                    json!(if c.required { "NO" } else { "YES" }),
                    json!(self.key_flag(i)),
                    self.column_default(i).json(),
                    json!(self.extra(i)),
                ];
                if full {
                    values.insert(
                        2,
                        match c.kind {
                            DataType::Char(_)
                            | DataType::Varchar(_)
                            | DataType::Text
                            | DataType::TinyText
                            | DataType::MediumText
                            | DataType::LongText
                            | DataType::Enum(..)
                            | DataType::Set(..) => json!(c.collation),
                            _ => Value::Null,
                        },
                    );
                    let comment = self.column_comment(i);
                    values.extend([json!(rights), json!(comment)]);
                }
                Some(record(&columns, values, arrays))
            })
            .collect();
        // An empty report still needs field packets on the wire.
        if full || rows.is_empty() {
            json!({"columns":columns,"rows":rows})
        } else {
            json!({"rows":rows})
        }
    }
}
impl Database {
    pub(crate) fn checked_variable(&self, key: &str) -> Result<Cell> {
        if let Some((scope, name)) = key.split_once('.') {
            if scope.eq_ignore_ascii_case("@@session") || scope.eq_ignore_ascii_case("@@local") {
                for variable in [
                    "innodb_buffer_pool_size",
                    "replica_parallel_workers",
                    "slave_parallel_workers",
                    "default_password_lifetime",
                    "disconnect_on_expired_password",
                    "password_require_current",
                    "password_history",
                    "password_reuse_interval",
                ] {
                    if name.eq_ignore_ascii_case(variable) {
                        return Err(format!(
                            "1238 HY000 Variable '{variable}' is a GLOBAL variable"
                        ));
                    }
                }
            }
        }
        if key.eq_ignore_ascii_case("@@session.system_time_zone")
            || key.eq_ignore_ascii_case("@@local.system_time_zone")
        {
            return Err("1238 HY000 Variable 'system_time_zone' is a GLOBAL variable".into());
        }
        if key.eq_ignore_ascii_case("@@session.event_scheduler")
            || key.eq_ignore_ascii_case("@@local.event_scheduler")
        {
            return Err("1238 HY000 Variable 'event_scheduler' is a GLOBAL variable".into());
        }
        if key.eq_ignore_ascii_case("@@session.gtid_purged")
            || key.eq_ignore_ascii_case("@@local.gtid_purged")
        {
            return Err("1238 HY000 Variable 'gtid_purged' is a GLOBAL variable".into());
        }
        if key.eq_ignore_ascii_case("@@global.sql_log_bin") {
            return Err("1238 HY000 Variable 'sql_log_bin' is a SESSION variable".into());
        }
        if key.eq_ignore_ascii_case("@@global.gtid_next") {
            return Err("1238 HY000 Variable 'gtid_next' is a SESSION variable".into());
        }
        if key.eq_ignore_ascii_case("@@slave_parallel_workers")
            || key.eq_ignore_ascii_case("@@global.slave_parallel_workers")
        {
            diagnostics::expression_warning(1287, admin::WORKER_ALIAS_WARNING.into());
        }
        self.variable(key)
            .ok_or("1193 HY000 Unknown system variable".into())
    }
    pub(crate) fn variable(&self, key: &str) -> Option<Cell> {
        let name = key
            .rsplit('.')
            .next()?
            .trim_start_matches('@')
            .to_ascii_lowercase();
        if name == "time_zone" && !key.eq_ignore_ascii_case("@@global.time_zone") {
            return Some(Text(self.zone.clone().unwrap_or_else(|| "SYSTEM".into())));
        }
        if name == "gtid_owned" {
            return Some(Text(
                self.owned_gtids(key.eq_ignore_ascii_case("@@global.gtid_owned")),
            ));
        }
        if name == "foreign_key_checks" && !key.eq_ignore_ascii_case("@@global.foreign_key_checks")
        {
            return Some(Num((!self.foreign_checks_disabled).into()));
        }
        if name == "unique_checks" && !key.eq_ignore_ascii_case("@@global.unique_checks") {
            return Some(Num((!self.unique_checks_disabled).into()));
        }
        if name == "sql_log_bin" {
            return (!key.eq_ignore_ascii_case("@@global.sql_log_bin"))
                .then(|| Num(self.sql_log_bin().into()));
        }
        if name == "gtid_next" {
            if let Some(id) = &self.explicit {
                return (!key.eq_ignore_ascii_case("@@global.gtid_next")).then(|| Text(id.text()));
            }
            return (!key.eq_ignore_ascii_case("@@global.gtid_next")).then(|| {
                Text(
                    self.gtid_tag()
                        .map_or_else(|| "AUTOMATIC".into(), |tag| format!("AUTOMATIC:{tag}")),
                )
            });
        }
        if !key.to_ascii_lowercase().starts_with("@@global.") {
            match name.as_str() {
                "information_schema_stats_expiry" => return Some(Num(self.stats_expiry.into())),
                "lock_wait_timeout" => return Some(Num(self.metadata_lock_wait_seconds().into())),
                "character_set_server" => return Some(Text(self.server_charset.into())),
                "collation_server" => {
                    return Some(Text(schema::server_collation(self.server_charset).into()))
                }
                _ => {}
            }
        }
        if name == "innodb_lock_wait_timeout" && !key.to_ascii_lowercase().starts_with("@@global.")
        {
            return Some(Num(self.lock_wait_seconds().into()));
        }
        if name == "default_week_format" && !key.to_ascii_lowercase().starts_with("@@global.") {
            return Some(Num(self.week_format.into()));
        }
        if name == "group_concat_max_len" && !key.to_ascii_lowercase().starts_with("@@global.") {
            return Some(Num(self.group_concat_max_len.into()));
        }
        if name == "max_execution_time" && !key.to_ascii_lowercase().starts_with("@@global.") {
            return Some(Num(self.max_execution_time.into()));
        }
        if name == "max_user_connections" && !key.to_ascii_lowercase().starts_with("@@global.") {
            if let Some(limit) = self.server.account_connection_limit() {
                return Some(Num(limit));
            }
        }
        if let Some(cell) = self.server.variable(&name) {
            return Some(cell);
        }
        if key.to_ascii_lowercase().starts_with("@@global.") {
            match name.as_str() {
                "transaction_read_only" => return Some(Num(0)),
                "transaction_isolation" => return Some(Text("REPEATABLE-READ".into())),
                "autocommit" => return Some(Num(1)),
                "sql_mode" => return Some(Text(diagnostics::DEFAULT_MODE.into())),
                "collation_connection" => return Some(Text(collation::DEFAULT.into())),
                _ => {}
            }
        }
        Some(match name.as_str() {
            // Compatibility metadata only. MyLiteDB has no InnoDB buffer pool.
            "innodb_buffer_pool_size" => Num(128 * 1024 * 1024),
            "sql_quote_show_create" => Num(i64::from(
                key.eq_ignore_ascii_case("@@global.sql_quote_show_create") || !self.unquoted_show_create,
            )),
            "default_storage_engine" => {
                let engine = if key.eq_ignore_ascii_case("@@global.default_storage_engine") {
                    "InnoDB"
                } else {
                    self.default_storage_engine.unwrap_or("InnoDB")
                };
                Text(engine.into())
            }
            "hostname" => Text("localhost".into()),
            "socket" => Text(self.socket.clone().unwrap_or_default()),
            "lower_case_table_names" => Num(0),
            "max_allowed_packet" => Num(functions::MAX_ALLOWED_PACKET as i64),
            "wait_timeout" | "interactive_timeout" => Num(28800),
            "auto_increment_increment" | "performance_schema" => Num(1),
            "init_connect" => Text(String::new()),
            "license" => Text("GPL".into()),
            "net_write_timeout" => Num(60),
            "version" => Text(self.version.release().into()),
            "transaction_read_only" => Num(self.transaction_read_only.into()),
            "transaction_isolation" => Text(self.default_isolation().to_string().replace(' ', "-")),
            "autocommit" => Num(i64::from(self.autocommit())),
            "character_set_results"
                if self.raw_results
                    && !key.eq_ignore_ascii_case("@@global.character_set_results") =>
            {
                Null
            }
            "character_set_client"
            | "character_set_connection"
            | "character_set_results" => Text("utf8mb4".into()),
            "collation_connection" => Text(
                self.connection_collation
                    .unwrap_or(collation::DEFAULT)
                    .into(),
            ),
            "sql_mode" => Text(
                self.mode
                    .as_deref()
                    .unwrap_or(diagnostics::DEFAULT_MODE)
                    .into(),
            ),
            "error_count" => Num(i64::from(self.has_error)),
            "warning_count" => Num(self.warning_count() as i64),
            "version_comment" => Text("MySQL Community Server - GPL".into()),
            "version_compile_machine" => Text("x86_64".into()),
            "version_compile_os" => Text("Linux".into()),
            "version_compile_zlib" => Text("1.3.2".into()),
            "version_with_update"
                if !matches!(self.version, Version::V267 | Version::V84) =>
            {
                Text(format!("{}.0", self.version.release()))
            }
            "system_time_zone" => Text("UTC".into()),
            _ => return None,
        })
    }
    pub(crate) fn show_variable(&self, key: &str, arrays: bool) -> Value {
        let mut rows = vec![];
        if let Some(v) = self.variable(key) {
            let value = match v {
                Num(n) if key.eq_ignore_ascii_case("information_schema_stats_expiry") => {
                    json!(n.to_string())
                }
                Num(0)
                    if key.eq_ignore_ascii_case("read_only")
                        || key.eq_ignore_ascii_case("super_read_only")
                        || key.eq_ignore_ascii_case("sql_log_bin")
                        || key.eq_ignore_ascii_case("sql_quote_show_create")
                        || key.eq_ignore_ascii_case("foreign_key_checks")
                        || key.eq_ignore_ascii_case("unique_checks") =>
                {
                    json!("OFF")
                }
                Num(1) => json!("ON"),
                _ => v.json(),
            };
            rows.push(record(
                &["Variable_name", "Value"],
                vec![json!(key.to_ascii_lowercase()), value],
                arrays,
            ));
        }
        json!({"rows":rows})
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn relay_definition_is_stable_after_reparsing() {
    let mut db = Database::new();
    db.execute("CREATE TABLE t(id INT PRIMARY KEY)", &[]).unwrap();
    let sql = db.tables.values().next().unwrap().definition_sql();
    assert_eq!(sql, sql.trim_end());
    let mut restored = Database::new();
    restored.execute(&sql, &[]).unwrap();
    assert_eq!(restored.tables.values().next().unwrap().definition_sql(), sql);
}
