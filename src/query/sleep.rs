use super::*;

impl Database {
    // Restrict retries to a standalone SELECT. Replaying an arbitrary
    // projection could repeat side effects such as acquiring a named lock.
    pub(crate) fn sleep_query(
        &self,
        q: &Query,
        args: &mut Args,
        arrays: bool,
        labels: &[(usize, String)],
    ) -> Result<Option<Value>> {
        let SetExpr::Select(s) = q.body.as_ref() else {
            return Ok(None);
        };
        let (f, alias) = match s.projection.as_slice() {
            [SelectItem::UnnamedExpr(Expr::Function(f))] => (f, None),
            [SelectItem::ExprWithAlias {
                expr: Expr::Function(f),
                alias,
            }] => (f, Some(alias.value.as_str())),
            _ => return Ok(None),
        };
        if !matches!(f.name.0.as_slice(), [n] if n.as_ident().expect("MySQL identifier").value.eq_ignore_ascii_case("sleep"))
        {
            return Ok(None);
        }
        plain(q)?;
        require(
            s.from.is_empty()
                && s.selection.is_none()
                && s.having.is_none()
                && s.into.is_none()
                && matches!(&s.group_by, GroupByExpr::Expressions(g,_) if g.is_empty())
                && q.order_by.is_none()
                && q.limit_clause.is_none()
                && f.over.is_none()
                && f.filter.is_none(),
            "SLEEP requires a standalone SELECT",
        )?;
        let duration = Self::sleep_duration(f, args)?;
        self.wait_for_sleep(duration, SLEEP_PENDING)?;
        let interrupted = self.wait_elapsed == Some(std::time::Duration::MAX);
        let fallback = f.to_string();
        let label = alias
            .or_else(|| labels.first().map(|(_, s)| s.as_str()))
            .unwrap_or(&fallback);
        Ok(Some(self.report(
            &[label],
            vec![vec![json!(u8::from(interrupted))]],
            arrays,
        )))
    }

    pub(crate) fn sleep_duration(f: &Function, args: &mut Args) -> Result<std::time::Duration> {
        let bad = "1210 HY000 Incorrect arguments to sleep.";
        let FunctionArguments::List(list) = &f.args else {
            return Err(bad.into());
        };
        let [FunctionArg::Unnamed(FunctionArgExpr::Expr(expr))] = list.args.as_slice() else {
            return Err(
                "1582 42000 Incorrect parameter count in the call to native function 'sleep'"
                    .into(),
            );
        };
        require(
            f.over.is_none()
                && f.filter.is_none()
                && list.duplicate_treatment.is_none()
                && list.clauses.is_empty(),
            bad,
        )?;
        let v = Term::bind(expr, &vec![], args)?.eval(&[])?;
        let seconds = functions::string(&v)
            .trim()
            .parse::<f64>()
            .map_err(|_| bad)?;
        std::time::Duration::try_from_secs_f64(seconds).map_err(|_| bad.into())
    }

    pub(crate) fn wait_for_sleep(
        &self,
        duration: std::time::Duration,
        pending: &str,
    ) -> Result<()> {
        if self.wire_columns {
            if self.wait_elapsed.unwrap_or_default() < duration {
                return Err(pending.into());
            }
        } else if !duration.is_zero() {
            #[cfg(not(target_arch = "wasm32"))]
            std::thread::sleep(duration);
            #[cfg(target_arch = "wasm32")]
            return Err("1235 42000 Timed SLEEP requires the native server".into());
        }
        Ok(())
    }
}
