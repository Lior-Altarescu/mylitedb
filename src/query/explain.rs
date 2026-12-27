use super::*;

impl Database {
    // Bind the query without evaluating it. A scan estimate uses the current
    // table size, without collecting statistics or running the predicate.
    pub(crate) fn explain_json(&self, q: &Query, args: &mut Args, arrays: bool) -> Result<Value> {
        plain(q)?;
        let SetExpr::Select(s) = q.body.as_ref() else {
            return Err("expected SELECT".into());
        };
        require(
            s.into.is_none()
                && s.having.is_none()
                && matches!(&s.group_by, GroupByExpr::Expressions(v, _) if v.is_empty()),
            "unsupported EXPLAIN clause",
        )?;
        let mut block = json!({"select_id":1});
        let (scope, hidden) = match s.from.as_slice() {
            [] => {
                block["message"] = json!("No tables used");
                (vec![], vec![])
            }
            [from] if from.joins.is_empty() => {
                let (name, alias) = relation(&from.relation)?;
                let system = matches!(&from.relation, TableFactor::Table {name,..}
                    if name.0.len()==2 && name.0[0].value.eq_ignore_ascii_case("information_schema"));
                let metadata;
                let table = if system || self.catalog.is_some() {
                    metadata = self.metadata(&name)?;
                    &metadata
                } else {
                    self.table(&self.resolve_table(&from.relation)?.0)?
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
                (scope, hidden)
            }
            _ => return Err("unsupported EXPLAIN source".into()),
        };
        let outputs = projection(
            &mut grouped::Inputs::new(&scope),
            &[],
            &hidden,
            &s.projection,
            &[],
            &mut vec![],
            &scope,
            self,
            args,
            arrays,
        )?;
        if let Some(filter) = &s.selection {
            Term::bind(filter, &scope, args)?;
            if let Some(table) = block.get_mut("table") {
                table["attached_condition"] = json!(filter.to_string());
            }
        }
        if let Some(order) = &q.order_by {
            require(order.interpolate.is_none(), "unsupported ordering")?;
            for key in &order.exprs {
                require(
                    key.nulls_first.is_none() && key.with_fill.is_none(),
                    "unsupported ordering options",
                )?;
                let expr = positions::unwrap(&key.expr);
                if positions::selected(expr, &outputs, "order clause")?.is_none() {
                    Term::bind(expr, &scope, args)?;
                }
            }
            // The executor sorts the selected rows in memory, including
            // primary key order. Do not claim a covering index scan.
            if let Some(table) = block.as_object_mut().unwrap().remove("table") {
                let rows = table["rows_examined_per_scan"].as_f64().unwrap_or_default();
                block["cost_info"]["query_cost"] = json!(format!("{:.2}", 0.25 + rows * 1.1));
                block["ordering_operation"] = json!({
                    "using_filesort":true, "cost_info":{"sort_cost":format!("{rows:.2}")},
                    "table":table
                });
            }
        }
        page_bounds(q, args)?;
        let plan = json!({"query_block":block});
        Ok(self.report(
            &["EXPLAIN"],
            vec![vec![Value::String(plan.to_string())]],
            arrays,
        ))
    }
}
