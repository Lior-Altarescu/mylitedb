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
        definition.engine = Some(TableEngine {
            name: match self.engine().as_str() {
                "MYISAM" => "MyISAM",
                "MEMORY" => "MEMORY",
                _ => "InnoDB",
            }
            .into(),
            parameters: None,
        });
        let charset = definition.default_charset.get_or_insert_with(|| {
            definition
                .collation
                .as_deref()
                .and_then(|s| s.split_once('_'))
                .map_or("utf8mb4", |(cs, _)| cs)
                .to_owned()
        });
        definition.collation.get_or_insert_with(|| {
            collation::conversion_mode(charset, false)
                .unwrap_or(collation::DEFAULT)
                .to_owned()
        });
        for (i, col) in definition.columns.iter_mut().enumerate() {
            let c = &self.columns[i];
            // sqlparser prints the separate collation before column options.
            // Emit it after CHARACTER SET in the display copy only.
            if let Some(pos) = col.options.iter().position(|o| matches!(o.option, ColumnOption::CharacterSet(_))) {
                if let Some(collation) = col.collation.take() {
                    col.options.insert(pos + 1, ColumnOptionDef {
                        name: None,
                        option: ColumnOption::DialectSpecific(vec![
                            sqlparser::tokenizer::Token::make_keyword("COLLATE"),
                            sqlparser::tokenizer::Token::make_keyword(&collation.to_string()),
                        ]),
                    });
                }
            }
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
                            *e = Expr::Value(Literal::SingleQuotedString(functions::string(
                                &c.default,
                            )));
                        }
                    }
                    ColumnOption::Unique { is_primary, .. } => {
                        definition.constraints.push(if *is_primary {
                            TableConstraint::PrimaryKey {
                                name: None,
                                index_name: None,
                                index_type: None,
                                columns: vec![col.name.clone()],
                                index_options: vec![],
                                characteristics: None,
                            }
                        } else {
                            TableConstraint::Unique {
                                name: None,
                                index_name: Some(col.name.clone()),
                                index_type_display: KeyOrIndexDisplay::Key,
                                index_type: None,
                                columns: vec![col.name.clone()],
                                index_options: vec![],
                                characteristics: None,
                                nulls_distinct: NullsDistinctOption::None,
                            }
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
                ColumnOption::Default(Expr::Value(Literal::Null))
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
                TableConstraint::FulltextOrSpatial {
                    fulltext: true,
                    opt_index_name,
                    index_type_display,
                    columns,
                    ..
                } => {
                    *index_type_display = KeyOrIndexDisplay::Key;
                    let id = opt_index_name.get_or_insert_with(|| columns[0].clone());
                    id.quote_style = syntax::show_quote(&id.value, quote);
                }
                TableConstraint::Index {
                    name,
                    display_as_key,
                    columns,
                    ..
                } => {
                    *display_as_key = true;
                    let id = name.get_or_insert_with(|| columns[0].clone());
                    id.quote_style = syntax::show_quote(&id.value, quote);
                }
                TableConstraint::Unique {
                    name,
                    index_name,
                    index_type_display,
                    columns,
                    ..
                } => {
                    *index_type_display = KeyOrIndexDisplay::Key;
                    let id = index_name
                        .get_or_insert_with(|| name.take().unwrap_or_else(|| columns[0].clone()));
                    id.quote_style = syntax::show_quote(&id.value, quote);
                }
                _ => {}
            }
        }
        definition.constraints.sort_by_key(|key| match key {
            TableConstraint::PrimaryKey { .. } => 0,
            TableConstraint::Unique { .. } => 1,
            TableConstraint::Index { .. } => 2,
            _ => 3,
        });
    }
}
