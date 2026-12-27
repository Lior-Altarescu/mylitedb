use super::*;

// Keep functional keys out of ordinary lookup and foreign key matching.
// A composite key has one evaluated value per part, except that a single
// multi-valued part can contribute several entries for the same row.
pub(super) struct Part {
    pub term: Term,
    pub expression: Option<String>,
    pub array: Option<DataType>,
    pub descending: bool,
}

impl Part {
    pub fn bind(part: &syntax::FunctionalPart, table: &Table) -> Result<Self> {
        let mut term = Term::bind(&part.expr, &table.scope(""), &mut [].iter())?;
        let array = if part.array {
            let Term::Cast(source, target) = term else {
                return Err("expected ARRAY cast".into());
            };
            require(
                matches!(
                    &target,
                    DataType::Char(Some(CharacterLength::IntegerLength { .. }))
                        | DataType::Decimal(_)
                ) || matches!(&target, DataType::Custom(n,_) if matches!(n.to_string().to_ascii_lowercase().as_str(),"unsigned"|"signed")),
                "unsupported ARRAY cast type",
            )?;
            term = *source;
            Some(target)
        } else {
            None
        };
        let expression = if let Expr::Nested(inner) = &part.expr {
            let mut expr = (**inner).clone();
            let _ = visit_expressions_mut(&mut expr, |e| {
                if let Expr::Identifier(id) = e {
                    id.quote_style = Some('`');
                }
                std::ops::ControlFlow::<()>::Continue(())
            });
            Some(if array.is_some() {
                let Expr::Cast {
                    expr, data_type, ..
                } = expr
                else {
                    return Err("expected ARRAY cast".into());
                };
                format!("CAST({expr} AS {data_type} ARRAY)")
            } else if matches!(expr, Expr::BinaryOp { .. }) {
                format!("({expr})")
            } else {
                expr.to_string()
            })
        } else {
            let Term::Field(i) = term else {
                return Err("expected column".into());
            };
            require(
                table.columns[i].kind != DataType::JSON,
                "3152 42000 JSON column cannot be indexed directly",
            )?;
            None
        };
        Ok(Self {
            term,
            expression,
            array,
            descending: part.descending,
        })
    }
}

fn element(value: Value, target: &DataType, label: &str) -> Result<Cell> {
    let invalid =
        || format!("3903 22018 Invalid JSON value for CAST for functional index '{label}'.");
    let value = match value {
        Value::String(s) => Text(s),
        Value::Number(n) => Text(n.to_string()),
        _ => return Err(invalid()),
    };
    if let DataType::Char(Some(CharacterLength::IntegerLength { length, .. })) = target {
        if let Text(s) = &value {
            require(
                s.chars().count() as u64 <= *length,
                &format!("3907 22001 Data too long for functional index '{label}'."),
            )?;
        }
    }
    cast(value, target).map_err(|_| invalid())
}

impl Index {
    pub(super) fn change_functional(&mut self, id: u64, row: &Row, add: bool) -> Result<()> {
        let parts = self.expression.as_ref().unwrap();
        let mut key = Vec::with_capacity(parts.len());
        let mut expanded = None;
        for part in parts.iter() {
            let value = part.term.eval(row)?;
            if let Some(target) = &part.array {
                if value != Null {
                    let values = match document::parse(&value)? {
                        Value::Array(items) => items,
                        single => vec![single],
                    };
                    let items = values
                        .into_iter()
                        .map(|v| element(v, target, &self.label))
                        .collect::<Result<Vec<_>>>()?;
                    expanded = Some((key.len(), items));
                }
                key.push(Null);
            } else {
                key.push(value);
            }
        }
        if let Some((position, items)) = expanded {
            for item in items {
                key[position] = item;
                self.change_key(id, key.clone(), add)?;
            }
            Ok(())
        } else {
            self.change_key(id, key, add)
        }
    }
}
