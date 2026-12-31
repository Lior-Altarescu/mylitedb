// Interleaved sessions on a single native thread or Wasm instance.
// Readers retain persistent snapshots. A revision check prevents a writer
// from publishing a stale snapshot over another session's committed changes.
use super::*;
use program::Command;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::{Rc, Weak},
};
type Key = (String, u64);

// Writes take an exclusive lock and wait. A joined read can specify a
// different strength and wait policy for each source.
#[derive(Clone, Copy, Default)]
pub(crate) struct LockMode {
    pub share: bool,
    pub nowait: bool,
}

#[derive(Clone, Default)]
pub(crate) struct LockTarget {
    pub name: Option<String>,
    pub mode: LockMode,
    pub busy: std::collections::BTreeSet<u64>,
}

enum RoutineGrants {
    Create(&'static str, String),
    Drop(&'static str, String),
    Prune,
    None,
}
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LoggedQuery {
    // Database-level DDL uses its operand for replication filters even
    // when the session has selected a different schema.
    pub database_ddl: Option<String>,
    pub unqualified_table: bool,
    pub schema: String,
    pub sql: String,
    pub account: bool,
    pub check_flags: u16,
    pub sql_mode: u64,
}

// An optional native encoder stages a log image without publishing it.
// Dropping the prepared value on any storage error leaves the live log intact.
#[cfg(not(target_arch = "wasm32"))]
pub struct PreparedLog {
    /// Null when only the live transaction index is enabled.
    pub archive: Value,
    pub publish: Box<dyn FnOnce()>,
}
#[cfg(not(target_arch = "wasm32"))]
pub type LogEncoder =
    dyn Fn(&Database, &History, &str, u64, Option<&LoggedQuery>) -> Result<PreparedLog>;

// Persistent roots let a dirty read see only a writer's successful statements.
// The hub keeps weak references so a disconnected writer leaves no live image.
struct Pending {
    base: Tree<String, Table>,
    rows: Tree<String, Table>,
}
struct Hub {
    pending: Vec<Weak<Pending>>,
    committed: Database,
    claims: BTreeMap<String, Weak<u32>>,
    #[cfg(not(target_arch = "wasm32"))]
    group_blocks: Rc<RefCell<GroupBlocks>>,
    #[cfg(not(target_arch = "wasm32"))]
    encoder: Option<Box<LogEncoder>>,
    #[cfg(not(target_arch = "wasm32"))]
    capture_ddl: bool,
    #[cfg(not(target_arch = "wasm32"))]
    capture_accounts: bool,
    #[cfg(not(target_arch = "wasm32"))]
    ddl: Option<(Option<LoggedQuery>, Option<Box<Database>>)>,
    #[cfg(not(target_arch = "wasm32"))]
    applied_revision: u64,
    revision: u64,
    ranges: Vec<(String, Term, Weak<u32>)>,
    locks: BTreeMap<Key, Weak<u32>>,
    readers: BTreeMap<Key, Vec<Weak<u32>>>,
}
#[derive(Clone)]
pub(super) struct Session {
    pending: Option<Rc<Pending>>,
    hub: Rc<RefCell<Hub>>,
    owner: Rc<u32>,
    revision: u64,
    dirty: bool,
}
impl Session {
    fn fresh(hub: Rc<RefCell<Hub>>, id: u32) -> Self {
        let revision = hub.borrow().revision;
        Self {
            hub,
            pending: None,
            owner: Rc::new(id),
            revision,
            dirty: false,
        }
    }
}
// Private definitions live in the session's ordinary snapshot so row edits
// follow transaction and savepoint semantics. Only permanent roots cross the hub.
fn public_tables(
    tables: &Tree<String, Table>,
    private: &rpds::RedBlackTreeSet<String>,
) -> Tree<String, Table> {
    let mut result = tables.clone();
    for name in private.iter() {
        result.remove_mut(name);
    }
    result
}

fn with_private_tables(
    committed: &Tree<String, Table>,
    local: &Tree<String, Table>,
    private: &rpds::RedBlackTreeSet<String>,
) -> Tree<String, Table> {
    let mut result = committed.clone();
    for name in private.iter() {
        if let Some(table) = local.get(name) {
            result.insert_mut(name.clone(), table.clone());
        }
    }
    result
}

impl Database {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn commit_image(&self) -> Self {
        let mut image = self.fork();
        image.tables = public_tables(&image.tables, &image.temporary);
        image.temporary = Default::default();
        image
    }

    pub(super) fn connect(&mut self) -> Result<Self> {
        require(
            self.transaction.is_none() && (self.shared.is_some() || self.temporary.is_empty()),
            "connect outside transactions and temporary tables",
        )?;
        let hub = if let Some(s) = &self.shared {
            s.hub.clone()
        } else {
            let hub = Rc::new(RefCell::new(Hub {
                pending: vec![],
                committed: self.fork(),
                claims: Default::default(),
                #[cfg(not(target_arch = "wasm32"))]
                group_blocks: Default::default(),
                #[cfg(not(target_arch = "wasm32"))]
                encoder: None,
                #[cfg(not(target_arch = "wasm32"))]
                capture_ddl: false,
                #[cfg(not(target_arch = "wasm32"))]
                capture_accounts: false,
                #[cfg(not(target_arch = "wasm32"))]
                ddl: None,
                #[cfg(not(target_arch = "wasm32"))]
                applied_revision: 0,
                revision: 0,
                ranges: vec![],
                locks: Default::default(),
                readers: Default::default(),
            }));
            self.shared = Some(Session::fresh(hub.clone(), self.session_id));
            hub
        };
        let mut other = hub.borrow().committed.fork();
        #[cfg(not(target_arch = "wasm32"))]
        {
            other.table_store = self.table_store.clone();
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            other.row_log = Default::default();
        }
        other.selected = None;
        other.advisory = std::cell::OnceCell::from(Advisory {
            owner: Rc::new(()),
            locks: self.advisory.get_or_init(Advisory::default).locks.clone(),
        });
        other.server = self.server.session();
        other.week_format = self.default_week_format();
        other.metadata_lock_timeout = self.default_metadata_lock_timeout();
        other.server_charset = self.default_server_charset();
        other.max_execution_time = self.default_execution_time();
        other.stats_expiry = self.default_stats_expiry();
        other.group_concat_max_len = self.default_concat_length();
        other.foreign_checks_disabled = self.default_checks_disabled("foreign_key_checks");
        other.unique_checks_disabled = self.default_checks_disabled("unique_checks");
        other.catalog = None;
        other.connection_collation = None;
        other.raw_results = false;
        other.manual_commit = false;
        other.zone = self.default_zone();
        other.isolation = None;
        other.transaction_read_only = false;
        other.lock_timeout = Some(self.lock_wait_seconds());
        other.relaxed = false;
        other.unquoted_show_create = false;
        other.default_storage_engine = None;
        other.mode = None;
        other.shared = Some(Session::fresh(hub, other.session_id));
        Ok(other)
    }
    pub(super) fn shared_revision(&self) -> u64 {
        self.shared.as_ref().map_or(0, |s| s.hub.borrow().revision)
    }
    pub(super) fn refresh(&mut self) {
        if let Some(s) = &mut self.shared {
            let hub = s.hub.borrow();
            self.schemas = hub.committed.schemas.clone();
            self.schema_defaults = hub.committed.schema_defaults.clone();
            self.tables = with_private_tables(&hub.committed.tables, &self.tables, &self.temporary);
            self.views = hub.committed.views.clone();
            self.routines = hub.committed.routines.clone();
            self.procedures = hub.committed.procedures.clone();
            self.triggers = hub.committed.triggers.clone();
            self.events = hub.committed.events.clone();
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.row_log = Default::default();
            }
            s.revision = hub.revision;
            s.dirty = false;
            s.pending = None;
            s.owner = Rc::new(self.session_id);
        }
    }
    fn dirty_view(&self) -> Result<Tree<String, Table>> {
        let mut view = self.tables.clone();
        let Some(session) = &self.shared else {
            return Ok(view);
        };
        let hub = session.hub.borrow();
        for writer in hub.pending.iter().filter_map(Weak::upgrade) {
            if session
                .pending
                .as_ref()
                .is_some_and(|own| Rc::ptr_eq(&writer, own))
            {
                continue;
            }
            for (key, base) in writer.base.iter() {
                let Some(changed) = writer.rows.get(key) else {
                    continue;
                };
                if base.rows.ptr_eq(&changed.rows) {
                    continue;
                }
                let latest = view.get(key).ok_or("1412 HY000 table definition changed")?;
                let merged = changed.merge_rows(base, latest)?;
                view.insert_mut(key.clone(), merged);
            }
        }
        Ok(view)
    }
    fn unavailable_rows(&self, name: &str, exclusive: bool) -> std::collections::BTreeSet<u64> {
        let mut busy = std::collections::BTreeSet::new();
        if let Some(session) = &self.shared {
            let hub = session.hub.borrow();
            let me = Rc::downgrade(&session.owner);
            let other = |owner: &Weak<u32>| owner.strong_count() > 0 && !owner.ptr_eq(&me);
            for ((table, id), owner) in &hub.locks {
                if table == name && other(owner) {
                    busy.insert(*id);
                }
            }
            if exclusive {
                for ((table, id), readers) in &hub.readers {
                    if table == name && readers.iter().any(other) {
                        busy.insert(*id);
                    }
                }
            }
        }
        busy
    }

    fn locking_read(
        &mut self,
        q: &mut Query,
        args: &[Value],
        opts: &mut syntax::Options,
    ) -> Result<Option<(String, Term)>> {
        let SetExpr::Select(s) = &*q.body else {
            return Err("expected SELECT".into());
        };
        require(
            !s.from.is_empty() && q.with.is_none(),
            "expected base tables for locking read",
        )?;
        let mut sources = vec![];
        for factor in s
            .from
            .iter()
            .flat_map(|f| std::iter::once(&f.relation).chain(f.joins.iter().map(|j| &j.relation)))
        {
            let (name, alias) = self.resolve_read_table(factor)?;
            self.table(&name)?;
            sources.push((name, alias));
        }
        let mut targets = vec![LockTarget::default(); sources.len()];
        for lock in &q.locks {
            let mut resolved = false;
            for ((name, alias), target) in sources.iter().zip(&mut targets) {
                if let Some(of) = &lock.of {
                    let selected = match of.0.as_slice() {
                        [n] => n.as_ident().expect("MySQL identifier").value == *alias,
                        [db, n] => {
                            schema::parts(name).0 == db.as_ident().expect("MySQL identifier").value
                                && n.as_ident().expect("MySQL identifier").value == *alias
                        }
                        _ => false,
                    };
                    if !selected {
                        continue;
                    }
                }
                resolved = true;
                if target.name.is_some() {
                    return Err(format!(
                        "3569 HY000 Table `{alias}` appears in multiple locking clauses."
                    ));
                }
                target.name = Some(name.clone());
                target.mode = LockMode {
                    share: lock.lock_type == LockType::Share,
                    nowait: lock.nonblock == Some(NonBlock::Nowait),
                };
                if lock.nonblock == Some(NonBlock::SkipLocked) {
                    target.busy = self.unavailable_rows(name, !target.mode.share);
                }
            }
            if !resolved {
                if let Some(of) = &lock.of {
                    return Err(format!(
                        "3568 HY000 Unresolved table name `{of}` in locking clause."
                    ));
                }
            }
        }
        if targets.len() > 1 {
            // The executor resolves predicates, ordering and LIMIT once. Physical
            // row identities follow their result rows until lock acquisition.
            opts.join_locks = Some(Box::new(query::JoinLocks::new(targets)));
            q.locks.clear();
            return Ok(None);
        }
        require(
            s.projection.iter().all(|i| !i.to_string().contains('?')),
            "unsupported locking read projection",
        )?;
        let (name, alias) = sources.pop().unwrap();
        let mode = targets[0].mode;
        for id in &targets[0].busy {
            let table = self.tables.get_mut(&name).unwrap();
            if table.rows.get(id).is_some() {
                table.remove_row(*id)?;
            }
        }
        let t = self.table(&name)?;
        let scope = t.scope(&alias);
        let mut params = args.iter();
        let filter = predicate(s.selection.as_ref(), &scope, &mut params)?;
        let mut ids = t.matching(&filter)?;
        if q.limit_clause.is_some() {
            let (limit, offset) = query::page_bounds(q, &mut params)?;
            if let Some(order) = &q.order_by {
                let keys = order
                    .expressions()
                    .iter()
                    .map(|e| {
                        Ok((
                            col(&scope, &e.expr)?,
                            e.options.sort != Some(OrderBySort::Desc),
                        ))
                    })
                    .collect::<Result<Vec<_>>>()?;
                ids.sort_by(|a, b| {
                    let (l, r) = (t.rows.get(a).unwrap(), t.rows.get(b).unwrap());
                    for &(i, asc) in &keys {
                        let cmp = l[i].cmp(&r[i]);
                        if !cmp.is_eq() {
                            return if asc { cmp } else { cmp.reverse() };
                        }
                    }
                    std::cmp::Ordering::Equal
                });
            }
            // A locking scan also visits rows consumed by OFFSET.
            ids.truncate(if limit == 0 {
                0
            } else {
                offset.saturating_add(limit)
            });
        }
        self.touched
            .extend(ids.into_iter().map(|id| ((name.clone(), id), mode)));
        q.locks.clear();
        Ok((matches!(
            self.effective_isolation(),
            TransactionIsolationLevel::RepeatableRead | TransactionIsolationLevel::Serializable
        ) && q.limit_clause.is_none())
        .then_some((name, filter)))
    }
    pub fn claimed_gtids(&self) -> Vec<(String, u64)> {
        let Some(s) = &self.shared else { return vec![] };
        let hub = s.hub.borrow();
        hub.claims
            .iter()
            .filter(|(_, owner)| owner.strong_count() > 0)
            .filter_map(|(key, _)| {
                let (sid, n) = key.rsplit_once(':')?;
                Some((sid.to_owned(), n.parse().ok()?))
            })
            .collect()
    }
    pub fn gtid_claimed(&self, sid: &str, sequence: u64) -> bool {
        self.shared.as_ref().is_some_and(|s| {
            let hub = s.hub.borrow();
            !hub.claims.is_empty()
                && hub
                    .claims
                    .get(&format!("{sid}:{sequence}"))
                    .is_some_and(|owner| owner.strong_count() > 0)
        })
    }

    pub(super) fn claim_gtid(&mut self, key: String) -> Result<Rc<u32>> {
        let session = self.shared.as_ref().ok_or("3062 HY000 GTID mode is off")?;
        let mut hub = session.hub.borrow_mut();
        hub.claims.retain(|_, v| v.strong_count() > 0);
        require(!hub.claims.contains_key(&key), gtid::CLAIM_PENDING)?;
        let owner = Rc::new(self.session_id);
        hub.claims.insert(key, Rc::downgrade(&owner));
        Ok(owner)
    }
    pub(super) fn owned_gtids(&self, global: bool) -> String {
        if !global {
            return self
                .explicit
                .as_ref()
                .filter(|id| matches!(&id.state, gtid::Assignment::Owned(owner) if **owner==self.session_id))
                .map(|id| id.text())
                .unwrap_or_default();
        }
        let Some(s) = &self.shared else {
            return String::new();
        };
        let hub = s.hub.borrow();
        hub.claims
            .iter()
            .filter_map(|(id, v)| v.upgrade().map(|owner| format!("{id}#{owner}")))
            .collect::<Vec<_>>()
            .join(",")
    }

    pub(super) fn command(&mut self, c: Command, args: &[Value], arrays: bool) -> Result<Value> {
        self.command_with_protocol(c, args, arrays, false)
    }
    pub(super) fn command_with_protocol(
        &mut self,
        c: Command,
        args: &[Value],
        arrays: bool,
        prepared: bool,
    ) -> Result<Value> {
        if let Command::Diagnostic(t) = &c {
            require(args.is_empty(), "unused parameters")?;
            if syntax::word(&t[0]) == "GET" {
                let result = self.get_diagnostics(&t[1..]);
                self.refresh_thread_diagnostics();
                return result;
            }
        }
        let settings = matches!(&c,Command::Admin(t) if syntax::word(&t[0])=="SET")
            || matches!(
                &c,
                Command::Sql(
                    Statement::Set(sqlparser::ast::Set::SetTransaction { .. })
                        | Statement::Set(sqlparser::ast::Set::SingleAssignment { .. })
                        | Statement::Set(sqlparser::ast::Set::SetNames { .. })
                        | Statement::Set(sqlparser::ast::Set::SetNamesDefault {}),
                    _
                )
            );
        let event = admin::threads::statement_event(&c);
        let preserve = matches!(c, Command::Warnings(_));
        if !preserve {
            self.diag_records.clear();
        }
        let result = match c {
            Command::Diagnostic(t) => self.session_signal(&t),
            _ => self.dispatch_command(c, args, arrays, prepared),
        };
        if !preserve {
            self.diag_row_count = match &result {
                Ok(v) if v.get("rows").is_none() => v["affectedRows"].as_i64().unwrap_or(0),
                _ => -1,
            };
        }
        if let Err(msg) = &result {
            let mut parts = msg.splitn(3, ' ');
            if let (Some(code), Some(state), Some(message)) =
                (parts.next(), parts.next(), parts.next())
            {
                if let Ok(code) = code.parse::<u16>() {
                    if state.len() == 5 {
                        self.has_error = true;
                        if self.diag_records.last().is_none_or(|r| {
                            r.errno != code || r.state != state || r.message != message
                        }) {
                            self.diag_records =
                                vec![program::Record::generated(code, state, message)];
                        }
                        self.warnings = self
                            .diag_records
                            .iter()
                            .map(|r| (r.errno, r.message.clone()))
                            .collect();
                    }
                }
            }
        }

        if settings {
            self.refresh_thread_settings();
        }
        self.refresh_thread_diagnostics();
        if let Some((event, _)) = event {
            self.record_statement(event, &result);
        }
        result
    }
    fn dispatch_command(
        &mut self,
        c: Command,
        args: &[Value],
        arrays: bool,
        prepared: bool,
    ) -> Result<Value> {
        use gtid::Assignment::*;
        use Statement::*;
        let Some(id) = &self.explicit else {
            return self.run_command(c, args, arrays, prepared);
        };
        let commit = matches!(&c, Command::Sql(Commit { .. }, _));
        let rollback = matches!(
            &c,
            Command::Sql(
                Rollback {
                    savepoint: None,
                    ..
                },
                _
            )
        );
        let dml = matches!(
            &c,
            Command::Sql(Insert(_) | Update(_) | Delete(_) | Call(_), _)
        );
        let account = matches!(&c, Command::Admin(t) if admin::account_change(t));
        let ddl = account
            || matches!(
                &c,
                Command::Program(..)
                    | Command::Sql(
                        CreateDatabase { .. }
                            | CreateView(_)
                            | AlterTable(_)
                            | CreateIndex(_)
                            | Truncate(_)
                            | Drop { .. }
                            | CreateTable(_),
                        _
                    )
            );
        if self.transaction.is_some()
            && (ddl || matches!(&c, Command::Sql(StartTransaction { .. }, _)))
        {
            return Err("1778 HY000 Cannot execute statements with implicit commit inside a transaction when @@SESSION.GTID_NEXT == 'UUID:NUMBER'.".into());
        }
        if !commit && !rollback && !dml && !ddl {
            match &c {
                Command::Admin(t) if !matches!(syntax::word(&t[0]).as_str(), "SHOW" | "SET") => {
                    return Err(
                        "1235 42000 Unsupported administrative command with explicit GTID".into(),
                    )
                }
                Command::Control(prepared::Control::Set(_)) => {
                    return self.run_command(c, args, arrays, prepared)
                }
                Command::Control(_) => {
                    self.check_sql_prepare_state()?;
                    return self.run_command(c, args, arrays, prepared);
                }
                Command::Sql(Set(sqlparser::ast::Set::SingleAssignment { .. }), _) => {
                    return Err("1235 42000 Unsupported command with explicit GTID".into())
                }
                _ => return self.run_command(c, args, arrays, prepared),
            }
        }
        if matches!(id.state, Spent | Committed) {
            if commit || rollback {
                return self.run_command(c, args, arrays, prepared);
            }
            return Err(id.consumed_error());
        }
        let duplicate = matches!(id.state, Duplicate);
        if duplicate && (dml || ddl) {
            self.authorize(&c)?;
            return Ok(json!({"affectedRows":0}));
        }
        // A replica may have received this transaction since SET GTID_NEXT.
        if !duplicate && !rollback && self.already_executed(id)? {
            self.abort();
            self.refresh();
            self.explicit.as_mut().unwrap().state = Spent;
            return Err("1213 40001 GTID already applied during transaction".into());
        }
        let before = self.shared.as_ref().map(|s| s.hub.borrow().revision);
        let result = self.run_command(c, args, arrays, prepared);
        if self.transaction.is_none() && !result.as_ref().is_err_and(|e| e.starts_with("1205 ")) {
            // Account statements commit even when IF EXISTS matched no user.
            // An autocommit CALL may publish its first write before a later error.
            let published = before != self.shared.as_ref().map(|s| s.hub.borrow().revision);
            let success = result.is_ok() && !duplicate;
            if success && commit || self.sql_log_bin() && (published || success && account) {
                self.explicit.as_mut().unwrap().state = Committed;
            } else if result.is_err() || rollback || duplicate {
                self.explicit.as_mut().unwrap().state = Spent;
            }
        }
        result
    }
    fn run_command(
        &mut self,
        c: Command,
        args: &[Value],
        arrays: bool,
        prepared: bool,
    ) -> Result<Value> {
        if self.blockers.is_empty() && self.global_blocker().is_none() && self.wait_elapsed.is_none() {
            self.server.count(&c, prepared)?;
        }
        self.clear_global_wait();
        self.server.observe(self);
        if let Command::Admin(mut t) = c {
            self.server.resolve_password_target(&mut t)?;
            if admin::zones::global_assignment(&t) {
                return self.set_global_zone(&t, args);
            }
            require(args.is_empty(), "unexpected parameters")?;
            #[cfg(not(target_arch = "wasm32"))]
            if admin::account_change(&t)
                && self
                    .shared
                    .as_ref()
                    .is_some_and(|s| self.table_store.is_some() || s.hub.borrow().capture_accounts)
            {
                let before = self.server.account_backup();
                let generation = self.account_revision();
                let session = self.shared.as_ref().unwrap();
                let pending = session.dirty;
                let capture = session.hub.borrow().capture_accounts;
                let result = self.admin(&t, arrays)?;
                if generation != self.account_revision() {
                    let query = if capture {
                        admin::binlog::statement(&t, self.schema()).map(|sql| LoggedQuery {
                            database_ddl: None,
                            unqualified_table: false,
                            schema: self.schema().to_owned(),
                            sql,
                            account: true,
                            check_flags: self.check_flags(),
                            sql_mode: self.sql_mode_flags(),
                        })
                    } else {
                        None
                    };
                    if self.table_store.is_some() {
                        let image = self.commit_image();
                        let hub = self.shared.as_ref().unwrap().hub.borrow();
                        if let Err(e) = self.save_session_commit(&image, &hub, query.as_ref()) {
                            self.server.rollback_accounts(&before);
                            return Err(e);
                        }
                    }
                    // Keep the pre-DDL commit distinct even if account capture
                    // is disabled and the account statement has no query event.
                    let prior = if pending {
                        let mut image = self.commit_image();
                        image.server = before;
                        Some(Box::new(image))
                    } else {
                        None
                    };
                    self.shared.as_ref().unwrap().hub.borrow_mut().ddl = Some((query, prior));
                }
                return Ok(result);
            }
            return self.admin(&t, arrays);
        }
        // Authorization resolves qualified names before execute_command
        // refreshes its draft. A pooled session may predate the schema.
        if self.transaction.is_none()
            && self
                .shared
                .as_ref()
                .is_some_and(|s| s.revision != s.hub.borrow().revision)
        {
            self.refresh();
        }
        self.authorize(&c)?;
        self.blockers.clear();
        if let Command::Warnings(request) = c {
            require(args.is_empty(), "unused parameters")?;
            return Ok(self.show_warnings(arrays, request));
        }
        let reading = matches!(&c, Command::Sql(Statement::Query(_) | Statement::Explain { .. }, _));
        if !reading {
            self.warnings.clear();
            self.has_error = false;
        }
        if let Command::ShowEvents(t) = c {
            require(args.is_empty(), "unused parameters")?;
            if self.transaction.is_none() {
                self.refresh();
            }
            return self.show_events(&t, arrays);
        }
        self.function_warnings.get_mut().clear();
        let definer_note = self.server.definer_note(&c);
        let grants = self.routine_grant_change(&c);
        let (result, warnings) =
            diagnostics::command_warnings(prepared, || self.execute_command(c, args, arrays));
        if result.is_ok() {
            self.apply_routine_grants(grants);
            if let Some(message) = definer_note {
                self.warnings.push((1449, message));
            }
        }
        self.server.observe(self);
        if reading {
            self.warnings.clear();
            self.has_error = false;
        }
        self.warnings.append(self.function_warnings.get_mut());
        self.warnings.extend(warnings);
        result
    }
    fn routine_grant_change(&self, c: &Command) -> RoutineGrants {
        use program::Definition::*;
        let change = match c {
            Command::Program(Define(n, _), ..) => Some(("PROCEDURE", n, true)),
            Command::Program(Function(n, ..), ..) => {
                let key = n.key(self.schema());
                // IF NOT EXISTS must never grant EXECUTE on an existing function.
                return if self.routines.contains_key(&key) {
                    RoutineGrants::None
                } else {
                    RoutineGrants::Create("FUNCTION", key)
                };
            }
            Command::Program(Remove(n, _, false), ..) => Some(("PROCEDURE", n, false)),
            Command::Program(DropFunction(n, _), ..) => {
                return RoutineGrants::Drop("FUNCTION", n.key(self.schema()));
            }
            _ => None,
        }
        .map(|(kind, n, create)| (kind, schema::key(self.schema(), n), create));
        let drop_db = matches!(
            c,
            Command::Sql(
                Statement::Drop {
                    object_type: ObjectType::Database,
                    ..
                },
                _
            )
        );
        match change {
            Some((kind, key, true)) => RoutineGrants::Create(kind, key),
            Some((kind, key, false)) => RoutineGrants::Drop(kind, key),
            None if drop_db => RoutineGrants::Prune,
            _ => RoutineGrants::None,
        }
    }
    fn apply_routine_grants(&self, change: RoutineGrants) {
        match change {
            RoutineGrants::Create(kind, key) => self.grant_creator(kind, key),
            RoutineGrants::Drop(kind, key) => self.prune_routine_grants(Some((kind, key))),
            RoutineGrants::Prune => self.prune_routine_grants(None),
            RoutineGrants::None => {}
        }
    }
    pub(super) fn execute_command(
        &mut self,
        mut c: Command,
        args: &[Value],
        arrays: bool,
    ) -> Result<Value> {
        if let Command::Control(control) = c {
            return self.prepared_control(control, args, arrays);
        }
        if let Command::Sql(
            Statement::Set(sqlparser::ast::Set::SingleAssignment {
                variable: name,
                values: value,
                ..
            }),
            _,
        ) = &c
        {
            if matches!(
                name.to_string().to_ascii_lowercase().as_str(),
                "autocommit" | "@@autocommit" | "@@session.autocommit"
            ) {
                require(
                    args.is_empty() && value.len() == 1,
                    "1231 42000 Invalid autocommit value",
                )?;
                let enabled = match value[0]
                    .to_string()
                    .trim_matches('\'')
                    .to_ascii_uppercase()
                    .as_str()
                {
                    "ON" | "TRUE" | "1" | "DEFAULT" => true,
                    "OFF" | "FALSE" | "0" => false,
                    _ => {
                        return Err(
                            "1231 42000 Variable 'autocommit' can't be set to that value".into(),
                        )
                    }
                };
                if self.manual_commit && enabled && self.transaction.is_some() {
                    self.finish_pending()?;
                }
                self.manual_commit = !enabled;
                return Ok(json!({"affectedRows":0}));
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        let mut preceding_commit = None;
        use Statement::*;
        let implicit_commit = matches!(
            &c,
            Command::Program(..)
                | Command::Sql(
                    CreateDatabase { .. }
                        | CreateView(_)
                        | AlterTable(_)
                        | CreateIndex(_)
                        | Truncate(_)
                        | Drop {
                            temporary: false,
                            ..
                        }
                        | StartTransaction { .. },
                    _
                )
        ) || matches!(&c, Command::Sql(CreateTable(t),_) if !t.temporary);
        if implicit_commit && self.shared.is_some() && self.transaction.is_some() && args.is_empty()
        {
            #[cfg(not(target_arch = "wasm32"))]
            let split = self
                .shared
                .as_ref()
                .is_some_and(|s| s.dirty && s.hub.borrow().capture_ddl);
            self.finish_pending()?;
            #[cfg(not(target_arch = "wasm32"))]
            if split {
                preceding_commit = Some(Box::new(self.commit_image()));
            }
        }
        // Authorization and the DDL implicit commit still apply. The general
        // log belongs to this server only, outside table snapshots and replay.
        #[cfg(not(target_arch = "wasm32"))]
        if let Command::Sql(
            Truncate(sqlparser::ast::Truncate {
                table_names,
                partitions: None,
                if_exists: false,
                identity: None,
                cascade: None,
                on_cluster: None,
                ..
            }),
            _,
        ) = &c
        {
            if let [target] = table_names.as_slice() {
                if matches!(target.name.0.as_slice(), [schema, name]
                    if schema.as_ident().unwrap().value.eq_ignore_ascii_case("mysql")
                        && name.as_ident().unwrap().value.eq_ignore_ascii_case("general_log"))
                {
                    require(args.is_empty(), "unused parameters")?;
                    self.clear_general_log()?;
                    return Ok(json!({"affectedRows":0}));
                }
            }
        }
        let mut table_read = false;
        let mut access = false;
        if let Command::Sql(stmt, _) = &c {
            // Reading metadata or a scalar does not establish an InnoDB view.
            // A nested table read still counts even with no outer FROM.
            if let Query(q) = stmt {
                use std::ops::ControlFlow;
                table_read = visit_relations(q.as_ref(), |name| {
                    let schema = if name.0.len() == 2 {
                        Some(
                            name.0[0]
                                .as_ident()
                                .expect("MySQL identifier")
                                .value
                                .as_str(),
                        )
                    } else {
                        self.catalog.as_deref()
                    };
                    if schema.is_some_and(|s| {
                        ["information_schema", "performance_schema", "mysql"]
                            .iter()
                            .any(|k| s.eq_ignore_ascii_case(k))
                    }) {
                        ControlFlow::Continue(())
                    } else {
                        ControlFlow::Break(())
                    }
                })
                .is_break();
            }
            if matches!(stmt,Query(q) if q.locks.iter().any(|l|l.lock_type==LockType::Update))
                && !self.private_rows_only(stmt)
            {
                self.require_writable_transaction()?;
            }
            access = matches!(
                stmt,
                Insert(_) | Update(_) | Delete(_) | Savepoint { .. } | Call(_)
            ) || table_read;
            if self.manual_commit && access && self.transaction.is_none() {
                self.refresh();
                self.begin();
            }
        }
        functions::uuid::set_server(self.server.variable("server_id"));
        collation::begin_statement(self.connection_collation);
        numbers::begin_statement(self.mode.as_deref());
        temporal::begin_statement(
            self.zone.as_deref(),
            self.mode.as_deref(),
            self.week_format,
            self.version,
        );
        // CALL itself is not an atomic DML statement. Each body write needs
        // its own draft, locks and (in autocommit) publication boundary.
        if matches!(&c, Command::Sql(Call(_), _)) {
            if self.transaction.is_none() {
                self.refresh();
            }
            return self.local_command(c, args, arrays);
        }
        let isolation = self.effective_isolation();
        // Autocommit SELECT is a nonlocking read even at SERIALIZABLE.
        if table_read
            && self.transaction.is_some()
            && isolation == TransactionIsolationLevel::Serializable
        {
            if let Command::Sql(Query(q), _) = &mut c {
                if q.locks.is_empty() {
                    q.locks.push(LockClause {
                        lock_type: LockType::Share,
                        of: None,
                        nonblock: None,
                    });
                }
            }
        }
        let locking = matches!(&c,Command::Sql(Statement::Query(q),_) if !q.locks.is_empty());
        if self.shared.is_none() && !locking {
            let result = self.local_command(c, args, arrays)?;
            if access && self.transaction.is_none() {
                self.next_read_only = None;
                self.next_isolation = None;
            }
            return Ok(result);
        }
        let mut draft = self.clone();
        let active = draft.transaction.is_some();
        if !active {
            draft.refresh()
        }
        let finishing = matches!(&c, Command::Sql(Statement::Commit { .. }, _));
        // A role change can make this node read-only during an open transaction.
        if finishing && self.shared.as_ref().is_some_and(|s| s.dirty) {
            self.check_write()?
        }
        let aborting = matches!(
            &c,
            Command::Sql(
                Statement::Rollback {
                    savepoint: None,
                    ..
                },
                _
            )
        );
        let consistent = active
            && !locking
            && isolation == TransactionIsolationLevel::RepeatableRead
            && table_read;
        let dirty_read =
            table_read && !locking && isolation == TransactionIsolationLevel::ReadUncommitted;
        let fresh = matches!(
            isolation,
            TransactionIsolationLevel::ReadCommitted | TransactionIsolationLevel::ReadUncommitted
        );
        let current = locking
            || matches!(
                &c,
                Command::Sql(
                    Statement::Insert(_) | Statement::Update(_) | Statement::Delete(_),
                    _
                )
            );
        let initial = consistent
            && draft
                .transaction
                .as_ref()
                .is_some_and(|tx| tx.view.is_none());
        if active && !aborting && (fresh || finishing || current || initial) {
            if let Some(session) = &draft.shared {
                let hub = session.hub.borrow();
                if session.revision != hub.revision {
                    let tx = draft.transaction.as_mut().unwrap();
                    let latest =
                        with_private_tables(&hub.committed.tables, &tx.start, &draft.temporary);
                    if let Err(error) = tx.rebase(&mut draft.tables, &latest) {
                        // An incoming group commit may win a key while our
                        // transaction still holds its local locks.
                        #[cfg(not(target_arch = "wasm32"))]
                        if finishing
                            && session.dirty
                            && session.revision < hub.applied_revision
                            && self.group_online()
                            && (error.starts_with("1062 ") || error.starts_with("1213 "))
                        {
                            drop(hub);
                            self.abort();
                            self.refresh();
                            return Err("1180 HY000 Got error 149 - 'Lock deadlock; Retry transaction' during COMMIT".into());
                        }
                        return Err(error);
                    }
                    // A concurrent schema change can publish a new catalog
                    // while this writer retains its record locks.
                    draft.schemas = hub.committed.schemas.clone();
                    draft.schema_defaults = hub.committed.schema_defaults.clone();
                    draft.views = hub.committed.views.clone();
                    draft.triggers = hub.committed.triggers.clone();
                    draft.events = hub.committed.events.clone();
                    draft.procedures = hub.committed.procedures.clone();
                    draft.routines = hub.committed.routines.clone();
                    let revision = hub.revision;
                    drop(hub);
                    draft.shared.as_mut().unwrap().revision = revision;
                    draft.references(self, false)?;
                }
            }
        }
        let mut range = None;
        let original = if dirty_read {
            let view = draft.dirty_view()?;
            Some(std::mem::replace(&mut draft.tables, view))
        } else if consistent {
            let tables = draft.tables.clone();
            draft.tables = draft.transaction.as_mut().unwrap().consistent(
                &tables,
                !draft.temporary.is_empty() || draft.shared.as_ref().is_some_and(|s| s.dirty),
            )?;
            Some(tables)
        } else if locking {
            Some(draft.tables.clone())
        } else {
            None
        };
        if let Command::Sql(Statement::Query(q), opts) = &mut c {
            if locking {
                range = draft.locking_read(q, args, opts)?;
            }
        }
        // An ordinary DROP still commits before execution. Once resolved to
        // private tables it must not publish a DROP for a permanent namesake.
        if !draft.temporary.is_empty() {
            if let Command::Sql(
                Drop {
                    object_type: ObjectType::Table,
                    names,
                    temporary,
                    ..
                },
                _,
            ) = &mut c
            {
                let private_count = names
                    .iter()
                    .filter(|n| {
                        draft
                            .table_key(n)
                            .is_ok_and(|k| draft.temporary.contains(&k))
                    })
                    .count();
                require(
                    *temporary || private_count == 0 || private_count == names.len(),
                    "1235 42000 Mixed permanent and temporary DROP unsupported",
                )?;
                *temporary |= private_count == names.len();
            }
        }
        let private_ddl = matches!(&c, Command::Sql(stmt, _) if draft.temporary_change(stmt))
            || matches!(&c, Command::Sql(CreateTable(t), _) if t.temporary)
            || matches!(
                &c,
                Command::Sql(
                    Drop {
                        temporary: true,
                        ..
                    },
                    _
                )
            );
        let ddl = !private_ddl
            && !matches!(
                &c,
                Command::Sql(
                    Query(_)
                        | Use(_)
                        | Explain { .. }
                        | ExplainTable { .. }
                        | ShowColumns { .. }
                        | ShowVariable { .. }
                        | Set(sqlparser::ast::Set::SetNames { .. })
                        | Set(sqlparser::ast::Set::SetNamesDefault {})
                        | ShowVariables { .. }
                        | ShowDatabases { .. }
                        | ShowTables { .. }
                        | ShowCreate { .. }
                        | Set(sqlparser::ast::Set::SetTransaction { .. })
                        | Set(sqlparser::ast::Set::SingleAssignment { .. })
                        | Insert(_)
                        | Update(_)
                        | Delete(_)
                        | Call(_)
                        | StartTransaction { .. }
                        | Commit { .. }
                        | Rollback { .. }
                        | Savepoint { .. }
                        | ReleaseSavepoint { .. },
                    _
                )
            );
        let rollback = matches!(
            &c,
            Command::Sql(
                Rollback {
                    savepoint: None,
                    ..
                },
                _
            )
        );
        let boundary = matches!(
            &c,
            Command::Sql(
                Commit { .. }
                    | Rollback {
                        savepoint: None,
                        ..
                    }
                    | StartTransaction { .. },
                _
            )
        );
        if draft.shared.is_some() {
            if ddl && !draft.temporary.is_empty() {
                if let Command::Sql(stmt, _) = &c {
                    use std::ops::ControlFlow;
                    let private = visit_relations(stmt, |name| {
                        if draft
                            .table_key(name)
                            .is_ok_and(|k| draft.temporary.contains(&k))
                        {
                            ControlFlow::Break(())
                        } else {
                            ControlFlow::Continue(())
                        }
                    });
                    require(
                        private.is_continue(),
                        "1235 42000 Persistent DDL referencing a temporary table is unsupported",
                    )?;
                }
            }
            require(
                !active || !(ddl || matches!(&c, Command::Sql(StartTransaction { .. }, _))),
                "commit before shared DDL or BEGIN",
            )?;
        }
        // Share allocation counters even when transactions keep different read snapshots.
        let allocating = matches!(
            c,
            Command::Sql(Insert(_) | Update(_) | Delete(_) | Call(_), _)
        );
        if allocating && active {
            if let Some(session) = &draft.shared {
                let hub = session.hub.borrow();
                for (name, table) in hub.committed.tables.iter() {
                    if let Some(t) = draft.tables.get_mut(name) {
                        t.reserve_from(table)
                    }
                }
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        let log_query = match &mut c {
            Command::Sql(_, opts) => opts.binlog_ddl.take(),
            Command::Program(_, sql) => sql.take(),
            _ => None,
        }
        .map(|sql| {
            (
                LoggedQuery {
                    unqualified_table: match &c {
                        Command::Sql(CreateTable(t), _) => t.name.0.len() == 1,
                        Command::Sql(AlterTable(sqlparser::ast::AlterTable { name, .. }), _) => {
                            name.0.len() == 1
                        }
                        Command::Sql(CreateIndex(index), _) => index.table_name.0.len() == 1,
                        Command::Sql(Truncate(sqlparser::ast::Truncate { table_names, .. }), _) => {
                            table_names.iter().all(|t| t.name.0.len() == 1)
                        }
                        Command::Sql(
                            Drop {
                                object_type: ObjectType::Table,
                                names,
                                ..
                            },
                            _,
                        ) => names.iter().all(|name| name.0.len() == 1),
                        _ => false,
                    },
                    database_ddl: match &c {
                        Command::Sql(CreateDatabase { db_name, .. }, _) => db_name.0.first(),
                        Command::Sql(
                            Drop {
                                object_type: ObjectType::Database,
                                names,
                                ..
                            },
                            _,
                        ) => names.first().and_then(|n| n.0.first()),
                        _ => None,
                    }
                    .map(|ident| ident.as_ident().expect("MySQL identifier").value.clone()),
                    schema: draft.schema().to_owned(),
                    sql,
                    account: false,
                    check_flags: draft.check_flags(),
                    sql_mode: draft.sql_mode_flags(),
                },
                preceding_commit,
            )
        });
        let before_write = (active && allocating).then(|| draft.tables.clone());
        #[cfg(not(target_arch = "wasm32"))]
        let grants = self
            .table_store
            .as_ref()
            .map(|_| self.routine_grant_change(&c));
        // Creating a namespace touches no existing table. ALTER DATABASE
        // shares this parser variant but can change existing defaults.
        let creates_schema = matches!(&c, Command::Sql(CreateDatabase { .. }, opts) if !opts.schema_alter);
        let dropped_schema = match &c {
            Command::Sql(Drop { object_type: ObjectType::Database, names, .. }, _) =>
                names.first().map(single).transpose()?.map(|ident| ident.value.clone()),
            _ => None,
        };
        let result = draft.local_command(c, args, arrays);
        #[cfg(not(target_arch = "wasm32"))]
        if active && result.as_ref().is_err_and(|e| e == table::changes::WRITE_SET_LIMIT) {
            // MySQL discards the statement's rows but retains space used by
            // fingerprints accepted before the limit. A savepoint restores it.
            if let Some(limit) = self.group_size_limit() {
                self.row_log.retain_full_write_set(limit);
            }
        }
        let result = result?;
        if let Some(original) = original {
            draft.tables = original;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let group_size = draft.row_log.group_size(draft.version);
        if let Some(s) = &mut draft.shared {
            draft
                .touched
                .retain(|((name, _), _)| !draft.temporary.contains(name));
            range = range.filter(|(name, _)| !draft.temporary.contains(name));
            let has_writes = !locking && !draft.touched.is_empty();
            let mut scans = std::mem::take(&mut draft.scan_locks);
            scans.retain(|name| !draft.temporary.contains(name));
            for name in &scans {
                if let Some(table) = draft.tables.get(name) {
                    let matched: std::collections::HashSet<_> = draft.touched.iter()
                        .filter(|((n, _), _)| n == name)
                        .map(|((_, id), _)| *id)
                        .collect();
                    draft.touched.extend(table.rows.iter()
                        .filter(|(id, _)| !matched.contains(*id))
                        .map(|(id, _)| ((name.clone(), *id), LockMode::default())));
                }
            }
            let mut hub = s.hub.borrow_mut();
            hub.readers.retain(|_, readers| {
                readers.retain(|o| o.strong_count() > 0);
                !readers.is_empty()
            });
            hub.locks.retain(|_, owner| owner.strong_count() > 0);
            let owner = Rc::downgrade(&s.owner);
            hub.ranges.retain(|(_, _, o)| o.strong_count() > 0);
            // A statement stops on its first blocked row. All incompatible
            // owners of that one row are visible at the same time.
            for (key, mode) in &draft.touched {
                let mut add = |other: &Weak<u32>| {
                    if !other.ptr_eq(&owner) {
                        if let Some(id) = other.upgrade() {
                            if !self.blockers.contains(&*id) {
                                self.blockers.push(*id);
                            }
                        }
                    }
                };
                if let Some(holder) = hub.locks.get(key) {
                    add(holder);
                }
                if !mode.share {
                    if let Some(readers) = hub.readers.get(key) {
                        for reader in readers {
                            add(reader);
                        }
                    }
                }
                // A predicate also protects inserts and updates that move
                // an existing row into a locked range.
                if !locking {
                    if let Some(row) = draft.tables.get(&key.0).and_then(|t| t.rows.get(&key.1)) {
                        for (table, filter, other) in &hub.ranges {
                            if table == &key.0 && !other.ptr_eq(&owner) && filter.matches(row)? {
                                add(other);
                            }
                        }
                    }
                }
                if !self.blockers.is_empty() {
                    return Err(if mode.nowait{"3572 HY000 Statement aborted because lock(s) could not be acquired immediately and NOWAIT is set"}else{"1205 HY000 Lock wait timeout exceeded"}.into());
                }
            }
            if ddl && !creates_schema {
                // DROP DATABASE only conflicts with locks in the target schema.
                // Other DDL retains the existing conservative lock check.
                let conflicts = |key: &str| {
                    dropped_schema.as_deref().is_none_or(|db| schema::parts(key).0 == db)
                };
                require(
                    !hub.locks.keys().chain(hub.readers.keys()).any(|(key, _)| conflicts(key))
                        && !hub.ranges.iter().any(|(key, _, _)| conflicts(key)),
                    "1205 HY000 Lock wait timeout exceeded",
                )?;
            }
            if allocating && active {
                for ((name, _), _) in &draft.touched {
                    if let (Some(committed), Some(local)) =
                        (hub.committed.tables.get_mut(name), draft.tables.get(name))
                    {
                        committed.reserve_from(local)
                    }
                }
            }
            if has_writes || ddl {
                s.dirty = true
            }
            if !rollback && (locking || (s.dirty && boundary)) {
                require(
                    hub.revision == s.revision,
                    "1213 40001 stale transaction snapshot, retry transaction",
                )?;
            }
            if !active && draft.transaction.is_none() || boundary {
                if s.dirty && !rollback {
                    #[cfg(not(target_arch = "wasm32"))]
                    if self.group_commit_too_large(group_size) {
                        // Discard the entire transaction and release the old
                        // lock owner before returning the observer error.
                        drop(hub);
                        self.abort();
                        self.refresh();
                        return Err("3100 HY000 Error on observer while running replication hook 'before_commit'.".into());
                    }
                    let mut next = hub.committed.fork();
                    next.schemas = draft.schemas.clone();
                    next.schema_defaults = draft.schema_defaults.clone();
                    next.tables = public_tables(&draft.tables, &draft.temporary);
                    next.views = draft.views.clone();
                    next.routines = draft.routines.clone();
                    next.procedures = draft.procedures.clone();
                    next.triggers = draft.triggers.clone();
                    // A transaction may predate a scheduler invocation.
                    // Only DDL can replace the committed event catalog.
                    if ddl {
                        next.events = draft.events.clone();
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        next.row_log = std::mem::take(&mut draft.row_log);
                        if self.table_store.is_some() {
                            next.server = self.server.fork();
                            if let Some(change) = grants {
                                next.apply_routine_grants(change);
                            }
                            self.save_session_commit(
                                &next,
                                &hub,
                                log_query.as_ref().map(|(q, _)| q),
                            )?;
                        }
                        hub.ddl = log_query.map(|(query, prior)| (Some(query), prior));
                    }
                    hub.committed = next;
                    hub.revision += 1;
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    draft.row_log = Default::default();
                }
                s.owner = Rc::new(self.session_id);
                s.dirty = false;
                s.pending = None;
            } else {
                if let Some(tx) = draft.transaction.as_ref().filter(|_| s.dirty) {
                    if s.pending
                        .as_ref()
                        .is_none_or(|p| !p.rows.ptr_eq(&draft.tables) || !p.base.ptr_eq(&tx.start))
                    {
                        let image = Rc::new(Pending {
                            base: public_tables(&tx.start, &draft.temporary),
                            rows: public_tables(&draft.tables, &draft.temporary),
                        });
                        hub.pending.retain(|p| p.strong_count() > 0);
                        hub.pending.push(Rc::downgrade(&image));
                        s.pending = Some(image);
                    }
                }
                // Protect the gaps as well as the scanned records until transaction end.
                for name in scans {
                    hub.ranges.push((name, Term::Const(Cell::Num(1)), owner.clone()));
                }
                if let Some((name, filter)) = range {
                    hub.ranges.push((name, filter, owner.clone()));
                }
                for (k, mode) in &draft.touched {
                    let share = mode.share;
                    if let Some(tx) = &mut draft.transaction {
                        let (existing, changed) = if let Some(before) = &before_write {
                            let old = before.get(&k.0).and_then(|table| table.rows.get(&k.1));
                            let new = draft
                                .tables
                                .get(&k.0)
                                .and_then(|table| table.rows.get(&k.1));
                            (old.is_some(), old != new)
                        } else {
                            (true, false)
                        };
                        let new_lock = if share {
                            !hub.readers
                                .get(k)
                                .is_some_and(|r| r.iter().any(|o| o.ptr_eq(&owner)))
                        } else {
                            !hub.locks.contains_key(k)
                        };
                        tx.work.record(k, share, existing, new_lock, changed);
                    }
                    if share {
                        let readers = hub.readers.entry(k.clone()).or_default();
                        if !readers.iter().any(|r| r.ptr_eq(&owner)) {
                            readers.push(owner.clone());
                        }
                    } else {
                        hub.locks.insert(k.clone(), owner.clone());
                    }
                }
            }
        }
        if access && draft.transaction.is_none() {
            draft.next_read_only = None;
            draft.next_isolation = None;
        }
        draft.touched.clear();
        *self = draft;
        Ok(result)
    }
}

// Advisory locks survive transaction boundaries but belong to one connection.
// The map holds weak references so disconnects release every acquisition.
#[derive(Default, Clone)]
pub(super) struct Advisory {
    owner: Rc<()>,
    locks: Rc<RefCell<BTreeMap<String, (Weak<()>, u32, u32)>>>,
}
impl Advisory {
    pub(super) fn reset(&mut self) {
        self.owner = Rc::new(());
    }
    pub(super) fn apply(&self, id: u32, function: &str, args: &[Cell]) -> Result<Cell> {
        use Cell::*;
        require(
            args.len() == if function == "GET_LOCK" { 2 } else { 1 },
            "1582 42000 Incorrect parameter count",
        )?;
        if args.contains(&Null) {
            return Ok(Null);
        }
        let Text(name) = args[0].raw() else {
            return Err("3579 HY000 Incorrect user-level lock name".into());
        };
        require(
            !name.is_empty() && name.chars().count() <= 64,
            "3579 HY000 Incorrect user-level lock name",
        )?;
        let mut locks = self.locks.borrow_mut();
        locks.retain(|_, (owner, _, _)| owner.strong_count() > 0);
        let key = name.to_lowercase();
        let me = Rc::downgrade(&self.owner);
        let Some((owner, holder, count)) = locks.get_mut(&key) else {
            return Ok(match function {
                "GET_LOCK" => {
                    locks.insert(key, (me, id, 1));
                    Num(1)
                }
                "IS_FREE_LOCK" => Num(1),
                _ => Null,
            });
        };
        Ok(match function {
            "IS_FREE_LOCK" => Num(0),
            "IS_USED_LOCK" => Num(*holder as i64),
            _ if !owner.ptr_eq(&me) => Num(0),
            "GET_LOCK" => {
                *count = count.checked_add(1).ok_or("lock count overflow")?;
                Num(1)
            }
            _ => {
                *count -= 1;
                if *count == 0 {
                    locks.remove(&key);
                }
                Num(1)
            }
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Database {
    pub(crate) fn committed_validation_keys(&self) -> rpds::RedBlackTreeSet<u64> {
        match &self.shared {
            Some(s) => s.hub.borrow().committed.row_log.validation.clone(),
            None => self.row_log.validation.clone(),
        }
    }

    pub(super) fn copy_committed_log(&mut self) {
        if let Some(s) = &self.shared {
            self.row_log = s.hub.borrow().committed.row_log.clone();
        }
    }

    pub(crate) fn capture_rows(&self) -> bool {
        self.sql_log_bin()
            && self
                .shared
                .as_ref()
                .is_some_and(|s| s.hub.borrow().capture_ddl)
    }

    pub(crate) fn check_flags(&self) -> u16 {
        (u16::from(self.foreign_checks_disabled) << 1)
            | (u16::from(self.unique_checks_disabled) << 2)
    }

    fn save_session_commit(
        &self,
        next: &Database,
        hub: &Hub,
        query: Option<&LoggedQuery>,
    ) -> Result<()> {
        if let Some(store) = &self.table_store {
            let mut ids = store.ids.borrow().clone();
            let mut reservation = None;
            let origin = if let Some(id) = &self.import_origin {
                Some(id.clone())
            } else if !self.sql_log_bin() {
                None
            } else if let Some(id) = &self.explicit {
                Some((id.sid.clone(), id.sequence))
            } else {
                let sid = self.automatic_sid(&store.uuid, self.gtid_tag());
                let claimed = |n| {
                    hub.claims
                        .get(&format!("{sid}:{n}"))
                        .is_some_and(|claim| claim.strong_count() > 0)
                };
                let seq = if let Some(size) = self.group_gtid_block_size(&sid) {
                    // A failed snapshot must not consume a reserved sequence.
                    let mut blocks = hub.group_blocks.borrow().clone();
                    let seq = blocks.allocate(&ids, &sid, &store.uuid, size, claimed);
                    reservation = Some(blocks);
                    seq
                } else {
                    ids.next_free(&sid, claimed)
                };
                Some((sid, seq))
            };
            if let Some((sid, seq)) = &origin {
                ids.insert(sid.clone(), *seq);
            }
            let prepared = match (&hub.encoder, origin) {
                (Some(encode), Some((sid, seq))) => Some(encode(next, &ids, &sid, seq, query)?),
                _ => None,
            };
            next.save_commit(store, &ids, prepared)?;
            if let Some(blocks) = reservation {
                hub.group_blocks.replace(blocks);
            }
        }
        Ok(())
    }

    pub fn share_group_blocks(&self, blocks: Rc<RefCell<GroupBlocks>>) {
        self.shared
            .as_ref()
            .expect("group requires a hub")
            .hub
            .borrow_mut()
            .group_blocks = blocks;
    }

    pub fn replace_group_blocks(&self, blocks: GroupBlocks) -> GroupBlocks {
        self.shared
            .as_ref()
            .expect("group requires a hub")
            .hub
            .borrow()
            .group_blocks
            .replace(blocks)
    }

    pub fn allocate_group_sequence(
        &self,
        ids: &History,
        sid: &str,
        writer: &str,
        size: u64,
        claimed: impl Fn(u64) -> bool,
    ) -> u64 {
        self.shared
            .as_ref()
            .expect("group requires a hub")
            .hub
            .borrow()
            .group_blocks
            .borrow_mut()
            .allocate(ids, sid, writer, size, claimed)
    }

    pub fn install_log_encoder(&self, encoder: Box<LogEncoder>) -> Result<()> {
        let session = self.shared.as_ref().ok_or("server requires a hub")?;
        session.hub.borrow_mut().encoder = Some(encoder);
        Ok(())
    }
    pub fn enable_ddl_capture(&self, accounts: bool) {
        if let Some(s) = &self.shared {
            let mut hub = s.hub.borrow_mut();
            hub.capture_ddl = true;
            hub.capture_accounts = accounts;
        }
    }

    pub fn take_committed_ddl(&self) -> Option<(Option<LoggedQuery>, Option<Box<Database>>)> {
        self.shared.as_ref()?.hub.borrow_mut().ddl.take()
    }

    // Retain only explicitly supported DDL. Administrative SQL can contain
    // credentials and must never enter the binary log as raw text.
    pub(super) fn capture_ddl(&self, sql: &str, cmd: &mut Command) {
        use Statement::*;
        let explicit = match cmd {
            Command::Sql(CreateView(_), opts) => opts.view_definer.is_some(),
            Command::Program(program::Definition::Event(e), _) => e.definer.is_some(),
            Command::Program(program::Definition::Trigger(_, t, _), _) => t.definer.is_some(),
            Command::Program(program::Definition::Define(_, p), _) => p.security.definer.is_some(),
            Command::Program(program::Definition::Function(_, _, _, s), _) => s.definer.is_some(),
            _ => false,
        };
        let needs_definer =
            !explicit && matches!(cmd, Command::Program(..) | Command::Sql(CreateView(_), _));
        let target = match cmd {
            Command::Program(_, text) => text,
            Command::Sql(stmt, opts)
                if matches!(&*stmt,CreateTable(t) if !t.temporary && t.query.is_none())
                    || matches!(
                        stmt,
                        AlterTable(_)
                            | CreateView(_)
                            | CreateIndex(_)
                            | Truncate(_)
                            | CreateDatabase { .. }
                            | Drop {
                                temporary: false,
                                object_type: ObjectType::Database
                                    | ObjectType::Table
                                    | ObjectType::Index
                                    | ObjectType::View,
                                ..
                            }
                    ) =>
            {
                &mut opts.binlog_ddl
            }
            _ => return,
        };
        if self
            .shared
            .as_ref()
            .is_some_and(|s| s.hub.borrow().capture_ddl)
        {
            // Use the same account token boundaries as the command parser
            // for a quoted definer account.
            let spaced;
            let sql = if explicit {
                spaced = admin::separate_host(sql);
                &spaced
            } else {
                sql
            };
            *target = syntax::ddl_text(sql).map(|mut text| {
                // Replication threads have no originating client identity.
                // MySQL rejects replicated CREATE TRIGGER without a DEFINER.
                if needs_definer {
                    let prefix = if text
                        .get(..18)
                        .is_some_and(|s| s.eq_ignore_ascii_case("CREATE OR REPLACE "))
                    {
                        18
                    } else if text
                        .get(..7)
                        .is_some_and(|s| s.eq_ignore_ascii_case("CREATE "))
                    {
                        7
                    } else {
                        return text;
                    };
                    text.insert_str(
                        prefix,
                        &format!("DEFINER={} ", self.server.binlog_definer()),
                    );
                }
                text
            });
        }
    }

    pub(crate) fn claim_event(
        &self,
        utc: time::PlainDateTime,
    ) -> Option<(String, events::Event)> {
        let mut hub = self.shared.as_ref()?.hub.borrow_mut();
        let mut events = hub.committed.events.clone();
        let (changed, due) = events::worker::claim(&mut events, utc);
        if changed {
            // Persist the claim before running any body statements. Expiring
            // an event without firing it is also a catalog change, not a GTID.
            if let Some(store) = &self.table_store {
                let mut next = hub.committed.fork();
                next.server = self.server.fork();
                next.events = events.clone();
                let ids = store.ids.borrow().clone();
                if next.save_tables(store, &ids).is_err() {
                    return None;
                }
            }
            hub.committed.events = events;
        }
        due
    }
    pub fn committed_revision(&self) -> (u64, u64) {
        (self.shared_revision(), self.account_revision())
    }
    // Install one persistent committed image without replacing session-local state.
    pub fn apply_commit(&mut self, image: &Self) -> Result<()> {
        let ids = self
            .table_store
            .as_ref()
            .map(|s| s.ids.borrow().clone())
            .unwrap_or_default();
        self.apply_commit_with_history(image, &ids)
    }
    pub fn apply_commit_with_history(&mut self, image: &Self, ids: &History) -> Result<()> {
        self.apply_logged_commit(image, ids, None)
    }
    pub fn apply_logged_commit(
        &mut self,
        image: &Self,
        ids: &History,
        origin: Option<(&str, u64, Option<&LoggedQuery>)>,
    ) -> Result<()> {
        let _reset = origin.is_none().then(|| self.stage_reseed());
        self.apply_image(image, ids, origin, None, None)
    }

    pub fn apply_seed(
        &mut self,
        image: &Self,
        ids: &History,
        archive: Option<serde_json::Value>,
    ) -> Result<()> {
        let _reset = self.stage_reseed();
        self.apply_image(image, ids, None, archive, None)
    }

    /// Publish a verified replay over the receiver's current snapshot.
    /// Its independent import cursors remain valid across incremental recovery.
    pub fn apply_recovered_commits(
        &mut self,
        image: &Self,
        previous: &History,
        ids: &History,
        archive: Option<Value>,
    ) -> Result<()> {
        require(
            self.history_saved(previous) && previous.subset(ids),
            "Invalid recovery history",
        )?;
        self.apply_image(image, ids, None, archive, None)
    }

    pub fn apply_cluster_seed(
        &mut self,
        image: &Self,
        ids: &History,
        archive: Option<Value>,
        mut select: impl FnMut(bool) -> Result<()>,
    ) -> Result<()> {
        require(self.table_store.is_some(), "Missing cluster node store")?;
        let _reset = self.stage_reseed();
        self.apply_image(image, ids, None, archive, Some(&mut select))
    }

    fn apply_image(
        &mut self,
        image: &Self,
        ids: &History,
        origin: Option<(&str, u64, Option<&LoggedQuery>)>,
        archive: Option<serde_json::Value>,
        select: Option<&mut dyn FnMut(bool) -> Result<()>>,
    ) -> Result<()> {
        let session = self.shared.as_ref().ok_or("server requires a hub")?;
        let mut hub = session.hub.borrow_mut();
        if let Some(store) = &self.table_store {
            // Persist the account set as seen by this replica, including its
            // own launcher identity, before publishing the new state.
            let mut local = image.fork();
            local.server = self.server.fork();
            local.replicate_accounts(image);
            if select.is_some() {
                local.save_snapshot(store, ids, archive, select)?;
            } else {
                let prepared = match (&hub.encoder, origin) {
                    (Some(encode), Some((sid, seq, ddl))) => {
                        Some(encode(&local, ids, sid, seq, ddl)?)
                    }
                    _ => archive.map(|archive| PreparedLog {
                        archive,
                        publish: Box::new(|| {}),
                    }),
                };
                local.save_commit(store, ids, prepared)?;
            }
        }
        hub.committed.tables = image.tables.clone();
        hub.committed.row_log = image.row_log.clone();
        hub.committed.views = image.views.clone();
        hub.committed.schemas = image.schemas.clone();
        hub.committed.schema_defaults = image.schema_defaults.clone();
        hub.committed.triggers = image.triggers.clone();
        hub.committed.events = image.events.clone();
        hub.committed.procedures = image.procedures.clone();
        hub.committed.routines = image.routines.clone();
        hub.revision += 1;
        hub.applied_revision = hub.revision;
        self.replicate_accounts(image);
        Ok(())
    }
    pub fn set_connection_id(&mut self, id: u32) {
        self.session_id = id;
    }
}
