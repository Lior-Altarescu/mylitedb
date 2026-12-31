use super::*;

pub(crate) const EXPLAIN_COLUMNS: &[&str] = &[
    "id",
    "select_type",
    "table",
    "partitions",
    "type",
    "possible_keys",
    "key",
    "key_len",
    "ref",
    "rows",
    "filtered",
    "Extra",
];

// Record equality and range comparisons separately. A range ends the usable
// prefix of a composite key; a full unique equality is a single-row lookup.
fn constraints(filter: &Term, equal: &mut BTreeMap<usize, bool>) {
    use BinaryOperator as Op;
    match filter {
        Term::Binary(left, Op::And, right) => {
            constraints(left, equal);
            constraints(right, equal);
        }
        Term::Binary(left, Op::Lt | Op::Gt | Op::LtEq | Op::GtEq, right) => {
            if let (Term::Field(i), Term::Const(_)) | (Term::Const(_), Term::Field(i)) =
                (&**left, &**right)
            {
                equal.entry(*i).or_insert(false);
            }
        }
        Term::In(field, values, false) if values.iter().all(|v| matches!(v, Term::Const(_))) => {
            if let Term::Field(i) = &**field {
                equal.entry(*i).or_insert(false);
            }
        }
        _ => {
            if let Some((i, _)) = filter.equality() {
                equal.insert(i, true);
            }
        }
    }
}

fn access(table: &Table, filter: &Term, plan: &mut Value) {
    let mut equal = BTreeMap::new();
    constraints(filter, &mut equal);
    let mut possible = vec![];
    let mut best = (false, 0, 0);
    for (key, unique, fields, widths) in table.explain_keys() {
        let n = fields
            .iter()
            .take_while(|i| equal.get(i) == Some(&true))
            .count();
        let range = fields.get(n).is_some_and(|i| equal.contains_key(i));
        let used = n + usize::from(range);
        if used == 0 {
            continue;
        }
        possible.push(key);
        let single = unique && n == fields.len();
        let rank = (single, n, used);
        if rank > best {
            best = rank;
            plan["access_type"] = json!(if single {
                "const"
            } else if range {
                "range"
            } else {
                "ref"
            });
            plan["key"] = json!(key);
            plan["key_length"] = json!(widths.iter().take(used).sum::<u64>().to_string());
            if single {
                plan["rows_examined_per_scan"] = json!(1);
                plan["rows_produced_per_join"] = json!(1);
            }
            if range {
                plan.as_object_mut().unwrap().remove("ref");
            } else {
                plan["ref"] = json!(vec!["const"; n]);
            }
        }
    }
    if !possible.is_empty() {
        plan["possible_keys"] = json!(possible);
    }
}

fn joined(value: &Value) -> Value {
    value.as_array().map_or(Value::Null, |items| {
        json!(items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(","))
    })
}

impl Database {
    fn explain_plain(&self, block: &Value, grouped: bool, ordered: bool, arrays: bool) -> Value {
        let t = &block["table"];
        let mut extra = vec![];
        if let Some(message) = block["message"].as_str() {
            extra.push(message);
        }
        if t.get("attached_condition").is_some() {
            extra.push("Using where");
        }
        if grouped {
            extra.push("Using temporary");
        }
        if ordered {
            extra.push("Using filesort");
        }
        let row = vec![
            json!(1),
            json!("SIMPLE"),
            t["table_name"].clone(),
            Value::Null,
            t["access_type"].clone(),
            joined(&t["possible_keys"]),
            t["key"].clone(),
            t["key_length"].clone(),
            joined(&t["ref"]),
            t["rows_examined_per_scan"].clone(),
            if t.is_null() {
                Value::Null
            } else {
                json!(100.0)
            },
            if extra.is_empty() {
                Value::Null
            } else {
                json!(extra.join("; "))
            },
        ];
        self.report(EXPLAIN_COLUMNS, vec![row], arrays)
    }

    // Bind the query without evaluating it. A scan estimate uses the current
    // table size, without collecting statistics or running the predicate.
    pub(crate) fn explain_select(
        &self,
        q: &Query,
        args: &mut Args,
        arrays: bool,
        as_json: bool,
    ) -> Result<Value> {
        plain(q)?;
        let SetExpr::Select(s) = q.body.as_ref() else {
            return Err("expected SELECT".into());
        };
        require(s.into.is_none(), "unsupported EXPLAIN clause")?;
        let GroupByExpr::Expressions(exprs, modifiers) = &s.group_by else {
            return Err("unsupported grouping".into());
        };
        require(modifiers.is_empty(), "unsupported grouping modifier")?;
        let metadata;
        let mut block = json!({"select_id":1});
        let (scope, hidden, source) = match s.from.as_slice() {
            [] => {
                block["message"] = json!("No tables used");
                (vec![], vec![], None)
            }
            [from] if from.joins.is_empty() => {
                let (name, alias) = relation(&from.relation)?;
                let system = matches!(&from.relation, TableFactor::Table {name,..}
                    if name.0.len()==2 && name.0[0].as_ident().expect("MySQL identifier").value.eq_ignore_ascii_case("information_schema"));
                let table = if system || self.catalog.is_some() {
                    metadata = self.metadata(&name)?;
                    &metadata
                } else {
                    self.table(&self.resolve_read_table(&from.relation)?.0)?
                };
                let rows = table.rows.size();
                let cost = format!("{:.2}", 0.25 + rows as f64 * 0.1);
                block["cost_info"] = json!({"query_cost":cost});
                block["table"] = json!({
                    "table_name":alias, "access_type":"ALL",
                    "rows_examined_per_scan": rows, "rows_produced_per_join":rows,
                    "filtered":"100.00",
                    "cost_info":{"read_cost":"0.25","eval_cost":format!("{:.2}", rows as f64 * 0.1),"prefix_cost":cost}
                });
                let scope = table.scope(&alias);
                let hidden = (0..scope.len()).map(|i| table.hidden(i)).collect();
                (scope, hidden, Some(table))
            }
            _ => return Err("unsupported EXPLAIN source".into()),
        };
        let mut sources = vec![];
        let mut outputs = projection(
            &mut grouped::Inputs::new(&scope),
            &[],
            &hidden,
            &s.projection,
            &[],
            &mut sources,
            &scope,
            self,
            args,
            arrays,
        )?;
        if let Some(filter) = &s.selection {
            let bound = Term::bind(filter, &scope, args)?;
            if let Some(source) = source {
                let table = &mut block["table"];
                access(source, &bound, table);
                table["attached_condition"] = json!(filter.to_string());
            }
        }
        let keys = positions::Keys::bind(exprs, &outputs, &sources, &scope, self, args)?;
        let visible = outputs.len();
        if let Some(mut having) = s.having.clone() {
            let projected = having_scope(&mut having, &mut outputs, &scope, &keys, self, args)?;
            Term::bind(&having, &projected, args)?;
            block["having_condition"] = json!(s.having.as_ref().unwrap().to_string());
        }
        if let Some(order) = &q.order_by {
            require(order.interpolate.is_none(), "unsupported ordering")?;
            for key in order.expressions() {
                require(
                    key.options.nulls_first.is_none() && key.with_fill.is_none(),
                    "unsupported ordering options",
                )?;
                let expr = positions::unwrap(&key.expr);
                if positions::selected(expr, &outputs[..visible], "order clause")?.is_none() {
                    Output::parse(expr, &scope, self, args)?;
                }
            }
        }
        page_bounds(q, args)?;
        if !as_json {
            return Ok(self.explain_plain(&block, !exprs.is_empty(), q.order_by.is_some(), arrays));
        }
        if let Some(table) = block.as_object_mut().unwrap().remove("table") {
            let rows = table["rows_examined_per_scan"].as_f64().unwrap_or_default();
            let mut node = json!({"table":table});
            if !exprs.is_empty() {
                node["using_temporary_table"] = json!(true);
                node["using_filesort"] = json!(false);
                node = json!({"grouping_operation":node});
            }
            if q.order_by.is_some() {
                block["cost_info"]["query_cost"] = json!(format!("{:.2}", 0.25 + rows * 1.1));
                node["using_filesort"] = json!(true);
                node["cost_info"] = json!({"sort_cost":format!("{rows:.2}")});
                node = json!({"ordering_operation":node});
            }
            block
                .as_object_mut()
                .unwrap()
                .extend(node.as_object().unwrap().clone());
        }
        let plan = json!({"query_block":block});
        Ok(self.report(
            &["EXPLAIN"],
            vec![vec![Value::String(plan.to_string())]],
            arrays,
        ))
    }
}
