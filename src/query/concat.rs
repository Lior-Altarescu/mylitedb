use super::*;

pub(super) struct GroupConcat {
    values: Vec<Term>,
    order: Vec<(Term, bool)>,
    distinct: bool,
    separator: String,
}

impl GroupConcat {
    pub(super) fn bind(f: &Function, scope: &Scope, params: &mut Args) -> Result<Self> {
        let FunctionArguments::List(list) = &f.args else {
            return Err("expected GROUP_CONCAT arguments".into());
        };
        require(
            !list.args.is_empty()
                && f.filter.is_none()
                && f.within_group.is_empty()
                && f.parameters == FunctionArguments::None
                && f.null_treatment.is_none(),
            "invalid GROUP_CONCAT options",
        )?;
        let mut values = Vec::new();
        for arg in &list.args {
            let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = arg else {
                return Err("expected GROUP_CONCAT expression".into());
            };
            values.push(Term::bind(e, scope, params)?);
        }
        let mut order = Vec::new();
        let mut separator = ",".to_owned();
        for clause in &list.clauses {
            match clause {
                FunctionArgumentClause::OrderBy(keys) => {
                    for key in keys {
                        require(
                            key.options.nulls_first.is_none() && key.with_fill.is_none(),
                            "invalid GROUP_CONCAT ordering",
                        )?;
                        let term = match &key.expr {
                            Expr::Value(ValueWithSpan {
                                value: Literal::Number(n, _),
                                ..
                            }) if n.bytes().all(|b| b.is_ascii_digit()) => n
                                .parse::<usize>()
                                .ok()
                                .and_then(|i| i.checked_sub(1))
                                .and_then(|i| values.get(i))
                                .cloned()
                                .ok_or_else(|| {
                                    format!("1054 42S22 Unknown column '{n}' in 'order clause'")
                                })?,
                            e => Term::bind(e, scope, params)?,
                        };
                        order.push((term, key.options.sort != Some(OrderBySort::Desc)));
                    }
                }
                FunctionArgumentClause::Separator(ValueWithSpan {
                    value: Literal::SingleQuotedString(s) | Literal::DoubleQuotedString(s),
                    ..
                }) => separator.clone_from(s),
                _ => return Err("invalid GROUP_CONCAT clause".into()),
            }
        }
        Ok(Self {
            values,
            order,
            separator,
            distinct: list.duplicate_treatment == Some(DuplicateTreatment::Distinct),
        })
    }

    pub(super) fn compute(&self, rows: &[Row], db: &Database) -> Result<Cell> {
        let mut entries = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for row in rows {
            let values = self
                .values
                .iter()
                .map(|t| t.eval(row))
                .collect::<Result<Row>>()?;
            if values.contains(&Null) || (self.distinct && !seen.insert(values.clone())) {
                continue;
            }
            let keys = self
                .order
                .iter()
                .map(|(t, _)| t.eval(row))
                .collect::<Result<Row>>()?;
            entries.push((keys, values));
        }
        if entries.is_empty() {
            return Ok(Null);
        }
        if !self.order.is_empty() {
            entries.sort_by(|(a, _), (b, _)| {
                for (i, (_, asc)) in self.order.iter().enumerate() {
                    let cmp = a[i].cmp(&b[i]);
                    if !cmp.is_eq() {
                        return if *asc { cmp } else { cmp.reverse() };
                    }
                }
                std::cmp::Ordering::Equal
            });
        } else if self.distinct {
            entries.sort_by(|a, b| a.1.cmp(&b.1));
        }
        let limit = db.group_concat_max_len as usize;
        let mut output = String::new();
        for (i, (_, values)) in entries.into_iter().enumerate() {
            if i != 0 {
                output.push_str(&self.separator);
            }
            for v in values {
                output.push_str(&functions::string(&v));
                if output.len() > limit {
                    output.truncate(output.floor_char_boundary(limit));
                    db.function_warnings
                        .borrow_mut()
                        .push((1260, format!("Row {} was cut by GROUP_CONCAT()", i + 1)));
                    return Ok(Text(output));
                }
            }
        }
        Ok(Text(output))
    }
}
