use super::*;

// SHOW CREATE renders a normalized copy. Preserve the stored definition for
// ALTER and for reloading snapshots, including the user's original defaults.
impl Table {
    pub(super) fn column_type_name(&self, column: &Column) -> String {
        let mut ty = column.kind.to_string();
        if self
            .options
            .unsigned_decimals
            .contains(&column.name.to_ascii_lowercase())
        {
            ty.push_str(" unsigned");
        }
        ty
    }

    pub(super) fn display_definition(&self, definition: &mut CreateTable, quote: bool) {
        set_option(
            definition,
            "ENGINE",
            Some(
                match self.engine().as_str() {
                    "MYISAM" => "MyISAM",
                    "MEMORY" => "MEMORY",
                    _ => "InnoDB",
                }
                .into(),
            ),
        );
        let collate = ddl_option(definition, "COLLATE");
        let charset = ddl_option(definition, "DEFAULT CHARSET").unwrap_or_else(|| {
            collate
                .as_deref()
                .and_then(|s| s.split_once('_'))
                .map_or("utf8mb4", |(cs, _)| cs)
                .to_owned()
        });
        let collation = collate.unwrap_or_else(|| {
            collation::conversion_mode(&charset, false)
                .unwrap_or(collation::DEFAULT)
                .to_owned()
        });
        set_option(definition, "DEFAULT CHARSET", Some(charset));
        set_option(definition, "COLLATE", Some(collation));
        for (i, col) in definition.columns.iter_mut().enumerate() {
            let c = &self.columns[i];
            let mut has_default = false;
            let mut not_null = false;
            col.options.retain_mut(|o| {
                match &mut o.option {
                    ColumnOption::Generated {
                        generation_expr: Some(expr),
                        generated_keyword,
                        generation_expr_mode,
                        ..
                    } => {
                        generation_expr_mode.get_or_insert(GeneratedExpressionMode::Virtual);
                        *generated_keyword = true;
                        // Display-only SQL, never used to evaluate or persist the expression.
                        *expr = Expr::Identifier(Ident::new(generation_sql(expr, Some(quote))));
                    }
                    ColumnOption::Null => return false,
                    ColumnOption::NotNull => not_null = true,
                    ColumnOption::Default(e) => {
                        has_default = true;
                        if matches!(c.default, Num(_) | Fixed(_) | Wide(_) | Unsigned(_))
                            && !matches!(e, Expr::Nested(_))
                        {
                            *e = Expr::Value(
                                Literal::SingleQuotedString(functions::string(&c.default)).into(),
                            );
                        }
                    }
                    ColumnOption::Unique(_) | ColumnOption::PrimaryKey(_) => {
                        let is_primary = matches!(o.option, ColumnOption::PrimaryKey(_));
                        definition.constraints.push(if is_primary {
                            TableConstraint::PrimaryKey(PrimaryKeyConstraint {
                                include: Default::default(),
                                name: None,
                                index_name: None,
                                index_type: None,
                                columns: vec![col.name.clone().into()],
                                index_options: vec![],
                                characteristics: None,
                            })
                        } else {
                            TableConstraint::Unique(UniqueConstraint {
                                include: Default::default(),
                                name: None,
                                index_name: Some(col.name.clone()),
                                index_type_display: KeyOrIndexDisplay::Key,
                                index_type: None,
                                columns: vec![col.name.clone().into()],
                                index_options: vec![],
                                characteristics: None,
                                nulls_distinct: NullsDistinctOption::None,
                            })
                        });
                        return false;
                    }
                    _ => {}
                }
                true
            });
            if self.rules.generated.contains_key(&i) {
                if c.required && !not_null {
                    col.options.push(ColumnOptionDef {
                        name: None,
                        option: ColumnOption::NotNull,
                    });
                }
                continue;
            }
            let option = if c.required && !not_null {
                ColumnOption::NotNull
            } else if !c.required
                && !has_default
                && !is_point(&c.kind)
                && !matches!(
                    c.kind,
                    DataType::TinyText
                        | DataType::Text
                        | DataType::MediumText
                        | DataType::LongText
                        | DataType::TinyBlob
                        | DataType::Blob(_)
                        | DataType::MediumBlob
                        | DataType::LongBlob
                )
            {
                ColumnOption::Default(Expr::Value(Literal::Null.into()))
            } else {
                continue;
            };
            let pos = col
                .options
                .iter()
                .take_while(|o| matches!(o.option, ColumnOption::CharacterSet(_)))
                .count();
            col.options
                .insert(pos, ColumnOptionDef { name: None, option });
        }
        for key in &mut definition.constraints {
            match key {
                TableConstraint::FulltextOrSpatial(FullTextOrSpatialConstraint {
                    fulltext: true,
                    opt_index_name,
                    index_type_display,
                    columns,
                    ..
                }) => {
                    *index_type_display = KeyOrIndexDisplay::Key;
                    let Some(first) = columns.first().and_then(index_id) else {
                        continue;
                    };
                    let id = opt_index_name.get_or_insert_with(|| first.clone());
                    id.quote_style = syntax::show_quote(&id.value, quote);
                }
                TableConstraint::Index(IndexConstraint {
                    name,
                    display_as_key,
                    columns,
                    ..
                }) => {
                    *display_as_key = true;
                    let Some(first) = columns.first().and_then(index_id) else {
                        continue;
                    };
                    let id = name.get_or_insert_with(|| first.clone());
                    id.quote_style = syntax::show_quote(&id.value, quote);
                }
                TableConstraint::Unique(UniqueConstraint {
                    name,
                    index_name,
                    index_type_display,
                    columns,
                    ..
                }) => {
                    *index_type_display = KeyOrIndexDisplay::Key;
                    let Some(first) = columns.first().and_then(index_id) else {
                        continue;
                    };
                    let id = index_name
                        .get_or_insert_with(|| name.take().unwrap_or_else(|| first.clone()));
                    id.quote_style = syntax::show_quote(&id.value, quote);
                }
                _ => {}
            }
        }
        definition.constraints.sort_by_key(|key| match key {
            TableConstraint::PrimaryKey(_) => 0,
            TableConstraint::Unique(_) => 1,
            TableConstraint::Index(_) => 2,
            _ => 3,
        });
    }
}
