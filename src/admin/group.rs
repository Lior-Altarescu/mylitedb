// Local Group Replication lifecycle. No shared library or network endpoint
// is opened by INSTALL or START. The wire process coordinates local members.
use super::*;
const CONFIG: &str = "3092 HY000 Server is not configured for Group Replication";
const RUNNING: &str = "3093 HY000 Group Replication is already running";
const CHANNEL: &str = "group_replication_applier";
// Numeric plugin options (name, default, upper bound).
const NUMERIC: &[(&str, i64, i64)] = &[
    ("member_weight", 50, 100),
    ("transaction_size_limit", 150_000_000, 2_147_483_647),
    ("member_expel_timeout", 5, 3600),
    ("unreachable_majority_timeout", 0, 31536000),
    ("autorejoin_tries", 3, 2016),
];
const DEFAULT_BLOCK_SIZE: i64 = 1_000_000;
const UNKNOWN: &str = "1193 HY000 Unknown system variable";

#[derive(Clone, Default)]
pub(super) struct Group {
    online: bool,
    quorum_loss: Option<QuorumLoss>,
    members: Vec<GroupMember>,
    counters: Rc<RefCell<Counters>>,
    view: u64,
    recovery: Option<(String, Option<[u8; 32]>)>,
}

// Share only counters between peers. A membership view must not keep
// a server alive or carry counters into a new session after STOP.
#[derive(Clone)]
pub struct GroupMember {
    id: String,
    port: u16,
    counters: Rc<RefCell<Counters>>,
}

#[derive(Default)]
struct Counters {
    #[cfg(not(target_arch = "wasm32"))]
    executed: History,
    #[cfg(not(target_arch = "wasm32"))]
    validation: Validation,
    oversized: i64,
    proposed: i64,
    applied: i64,
    last: String,
}

// Synchronous local groups have applied the entire previous interval by
// the next stable-set refresh. Clean lazily on either a read or a commit.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Default)]
struct Validation {
    since: Option<std::time::Instant>,
    keys: rpds::RedBlackTreeSet<u64>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Validation {
    fn refresh(&mut self, now: std::time::Instant) {
        let start = self.since.get_or_insert(now);
        let periods = now.duration_since(*start).as_secs() / 60;
        if periods > 0 {
            *start += std::time::Duration::from_secs(periods * 60);
            self.keys = Default::default();
        }
    }
}

impl Counters {
    fn populate(&mut self, row: &mut Row) {
        row[4] = Num(self.proposed + self.applied);
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.validation.refresh(std::time::Instant::now());
            row[6] = Num(self.validation.keys.size() as i64);
        }
        row[8] = Text(self.last.clone());
        row[10] = Num(self.applied);
        row[11] = Num(self.proposed + self.oversized);
    }
}

#[derive(Clone)]
struct QuorumLoss {
    since: std::time::Instant,
    timeout: u64,
}

impl QuorumLoss {
    fn waiting(&self) -> bool {
        self.timeout == 0 || self.since.elapsed().as_secs() < self.timeout
    }
}

impl Group {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn reset_runtime(&mut self) {
        *self = Self {
            recovery: self.recovery.take(),
            ..Default::default()
        };
    }

    fn waiting_for_majority(&self) -> bool {
        self.quorum_loss.as_ref().is_some_and(QuorumLoss::waiting)
    }

    fn authenticated(&self, s: &State) -> bool {
        use subtle::ConstantTimeEq;
        let Some((name, verifier)) = &self.recovery else {
            return false;
        };
        ["127.0.0.1", "localhost", "%"]
            .iter()
            .find_map(|host| s.users.get(&(name.clone(), (*host).into())))
            .is_some_and(|u| {
                !u.locked
                    && matches!(u.transport, TransportPolicy::None)
                    && u.permits("REPLICATION SLAVE", "*", "*")
                    && u.permits("GROUP_REPLICATION_STREAM", "*", "*")
                    && !u.native
                    && match (&u.verifier, verifier) {
                        (Some(a), Some(b)) => bool::from(a.ct_eq(b)),
                        (None, None) => true,
                        _ => false,
                    }
            })
    }
}

// Persisted plugin variables are inert while the plugin is absent.
// PERSIST_ONLY can retain a numeric value outside the runtime range.
pub(super) fn stored_value(key: &str, raw: &str) -> Option<Cell> {
    let name = key.strip_prefix("group_replication_")?;
    if let Some((_, _, max)) = NUMERIC.iter().find(|v| v.0 == name) {
        return Some(Num(raw.parse::<i64>().ok()?.clamp(0, *max)));
    }
    match name {
        "bootstrap_group" | "start_on_boot" | "recovery_get_public_key" => match raw {
            "ON" => Some(Num(1)),
            "OFF" => Some(Num(0)),
            _ => None,
        },
        "gtid_assignment_block_size" => Some(Num(raw.parse::<i64>().ok()?.max(1))),
        "group_name" if raw.len() == 36 && gtid::parse(&format!("{raw}:1")).is_ok() => {
            Some(Text(raw.to_ascii_lowercase()))
        }
        "group_seeds" | "local_address" => Some(Text(raw.into())),
        _ => None,
    }
}

impl State {
    pub(super) fn group_defaults(&mut self, version: Version) {
        self.vars
            .retain(|k, _| !k.starts_with("group_replication_"));
        self.variable_sources
            .retain(|k, _| !k.starts_with("group_replication_"));
        if self.group.is_none() {
            return;
        }
        let stack = if matches!(version, Version::V80 | Version::V84 | Version::V97) {
            "XCOM"
        } else {
            "MYSQL"
        };
        for (name, default, _) in NUMERIC {
            self.vars
                .insert(format!("group_replication_{name}"), Num(*default));
        }
        for (suffix, value) in [
            ("group_name", Null),
            ("communication_stack", Text(stack.into())),
            ("bootstrap_group", Num(0)),
            ("gtid_assignment_block_size", Num(DEFAULT_BLOCK_SIZE)),
            ("single_primary_mode", Num(1)),
            ("local_address", Text(String::new())),
            ("group_seeds", Text(String::new())),
            ("recovery_get_public_key", Num(0)),
            ("start_on_boot", Num(1)),
        ] {
            self.vars
                .insert(format!("group_replication_{suffix}"), value);
        }
        for (key, stored) in &self.persisted {
            if let Some(value) = stored_value(key, stored) {
                self.vars.insert(key.clone(), value);
                self.variable_sources.insert(key.clone(), "PERSISTED");
            }
        }
    }

    pub(super) fn group_rows(
        &self,
        version: Version,
        stats: bool,
    ) -> (&'static [&'static str], Vec<Row>) {
        let names: &[&str] = if stats {
            &[
                "CHANNEL_NAME",
                "VIEW_ID",
                "MEMBER_ID",
                "COUNT_TRANSACTIONS_IN_QUEUE",
                "COUNT_TRANSACTIONS_CHECKED",
                "COUNT_CONFLICTS_DETECTED",
                "COUNT_TRANSACTIONS_ROWS_VALIDATING",
                "TRANSACTIONS_COMMITTED_ALL_MEMBERS",
                "LAST_CONFLICT_FREE_TRANSACTION",
                "COUNT_TRANSACTIONS_REMOTE_IN_APPLIER_QUEUE",
                "COUNT_TRANSACTIONS_REMOTE_APPLIED",
                "COUNT_TRANSACTIONS_LOCAL_PROPOSED",
                "COUNT_TRANSACTIONS_LOCAL_ROLLBACK",
            ]
        } else {
            &[
                "CHANNEL_NAME",
                "MEMBER_ID",
                "MEMBER_HOST",
                "MEMBER_PORT",
                "MEMBER_STATE",
                "MEMBER_ROLE",
                "MEMBER_VERSION",
                "MEMBER_COMMUNICATION_STACK",
            ]
        };
        let Some(group) = &self.group else {
            return (names, vec![]);
        };
        let uuid = self.vars["server_uuid"].clone();
        let started = group.view != 0;
        let blank = Text(String::new());
        let channel = Text(CHANNEL.into());
        let waiting = group.waiting_for_majority();
        let members = |mut row: Row| {
            if !group.members.is_empty() {
                return group
                    .members
                    .iter()
                    .enumerate()
                    .map(|(index, GroupMember { id, port, counters })| {
                        if stats {
                            row[2] = Text(id.clone());
                            counters.borrow_mut().populate(&mut row);
                        } else {
                            row[1] = Text(id.clone());
                            row[3] = Num((*port).into());
                            let local = row[1] == self.vars["server_uuid"];
                            let role = if index == 0 { "PRIMARY" } else { "SECONDARY" };
                            row[5] = Text(role.into());
                            if group.quorum_loss.is_some() {
                                if !local {
                                    row[4] = Text("UNREACHABLE".into());
                                } else if waiting {
                                    row[4] = Text("ONLINE".into());
                                } else {
                                    row[4] = Text("ERROR".into());
                                    row[5] = Text(String::new());
                                }
                            }
                        }
                        row.clone()
                    })
                    .collect();
            }
            if stats && group.online {
                group.counters.borrow_mut().populate(&mut row);
            }
            vec![row]
        };
        if stats {
            // Synchronous members publish their common history immediately.
            // A bootstrap without peers has no installed membership vector.
            #[cfg(target_arch = "wasm32")]
            let stable = blank.clone();
            #[cfg(not(target_arch = "wasm32"))]
            let stable = if group.online {
                let mut peers = group.members.iter();
                if let Some(first) = peers.next() {
                    let mut common = first.counters.borrow().executed.clone();
                    for member in peers {
                        common.intersect(&member.counters.borrow().executed);
                    }
                    Text(common.text())
                } else {
                    self.vars.get("gtid_executed").unwrap_or(&blank).clone()
                }
            } else {
                blank.clone()
            };
            let view = if group.online {
                Text(format!("{}:1", group.view))
            } else {
                blank.clone()
            };
            return (
                names,
                members(vec![
                    channel,
                    view,
                    if started { uuid } else { blank.clone() },
                    Num(0),
                    Num(0),
                    Num(0),
                    Num(0),
                    stable,
                    blank,
                    Num(0),
                    Num(0),
                    Num(0),
                    Num(0),
                ]),
            );
        }
        let legacy = version.is_mysql8();
        let identity = started || !legacy;
        let stack = match &self.vars["group_replication_communication_stack"] {
            _ if !identity => "",
            Text(v) if v == "MYSQL" => "MySQL",
            _ => "XCom",
        };
        (
            names,
            members(vec![
                channel,
                if identity { uuid } else { blank.clone() },
                Text(if identity { "127.0.0.1" } else { "" }.into()),
                if identity {
                    self.vars["port"].clone()
                } else {
                    Null
                },
                Text(
                    if group.online {
                        "ONLINE"
                    } else if group.quorum_loss.is_some() {
                        "ERROR"
                    } else {
                        "OFFLINE"
                    }
                    .into(),
                ),
                Text(if group.online { "PRIMARY" } else { "" }.into()),
                Text(
                    if group.online || !legacy {
                        version.release()
                    } else {
                        ""
                    }
                    .into(),
                ),
                Text(stack.into()),
            ]),
        )
    }
}

impl Database {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn group_empty_target(&self) -> bool {
        let db = self.fork();
        db.tables.is_empty()
            && db.views.is_empty()
            && db.triggers.is_empty()
            && db.procedures.is_empty()
            && db.routines.is_empty()
            && db.events.is_empty()
            && db.schemas.is_empty()
            && db.schema_defaults.is_empty()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn group_size_limit(&self) -> Option<usize> {
        let s = self.server.state.borrow();
        s.group.as_ref().filter(|g| g.online)?;
        match s.vars.get("group_replication_transaction_size_limit") {
            Some(Num(n)) if *n > 0 => Some(*n as usize),
            _ => None,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn group_commit_too_large(&self, size: usize) -> bool {
        if size == 0 {
            return false;
        }
        let Some(limit) = self.group_size_limit() else {
            return false;
        };
        if size <= limit {
            return false;
        }
        // A before_commit rejection counts as a proposal only. It never
        // reaches certification and does not count as a conflict rollback.
        if let Some(group) = &self.server.state.borrow().group {
            group.counters.borrow_mut().oversized += 1;
        }
        true
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn group_online(&self) -> bool {
        self.server
            .state
            .borrow()
            .group
            .as_ref()
            .is_some_and(|g| g.online)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn group_join_requested(&self) -> bool {
        let s = self.server.state.borrow();
        s.group.as_ref().is_some_and(|g| !g.online)
            && s.vars["group_replication_bootstrap_group"] == Num(0)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn group_seed(&self, member: &Database) -> bool {
        let s = self.server.state.borrow();
        let peer = member.server.state.borrow();
        matches!((s.vars.get("group_replication_group_seeds"), peer.vars.get("group_replication_local_address")),
            (Some(Text(seeds)), Some(Text(source))) if !source.is_empty() && seeds.split(',').any(|seed| seed.trim() == source))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn can_join_group(&self, donor: &Database) -> bool {
        let s = self.server.state.borrow();
        let peer = donor.server.state.borrow();
        let Some(group) = &s.group else { return false };
        if !peer.group.as_ref().is_some_and(|g| g.online)
            || self.version.release() != donor.version.release()
            || s.vars["group_replication_group_name"] != peer.vars["group_replication_group_name"]
            || s.vars["group_replication_communication_stack"]
                != peer.vars["group_replication_communication_stack"]
            || s.vars["group_replication_gtid_assignment_block_size"]
                != peer.vars["group_replication_gtid_assignment_block_size"]
            || !group.authenticated(&peer)
        {
            return false;
        }
        let (Text(addr), Text(source)) = (
            &s.vars["group_replication_local_address"],
            &peer.vars["group_replication_local_address"],
        ) else {
            return false;
        };
        let Some((host, port)) = addr.rsplit_once(':') else {
            return false;
        };
        let Ok(port) = port.parse::<u16>() else {
            return false;
        };
        matches!(host, "127.0.0.1" | "localhost")
            && port != 0
            && addr != source
            && (s.vars["group_replication_communication_stack"] != Text("MYSQL".into())
                || (s.vars["port"] == Num(port.into()) && group.authenticated(&s)))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn interrupted_group(&self) -> Option<Vec<String>> {
        let s = self.server.state.borrow();
        let g = s.group.as_ref()?;
        (g.quorum_loss.is_some() && !g.members.is_empty())
            .then(|| g.members.iter().map(|m| m.id.clone()).collect())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn group_rejoin_attempts(&self) -> u32 {
        let state = self.server.state.borrow();
        if !state
            .group
            .as_ref()
            .is_some_and(|group| group.quorum_loss.is_some())
        {
            return 0;
        }
        match state.vars.get("group_replication_autorejoin_tries") {
            Some(Num(n)) => *n as u32,
            _ => 0,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn group_waits_for_majority(&self) -> bool {
        let state = self.server.state.borrow();
        state
            .group
            .as_ref()
            .is_some_and(Group::waiting_for_majority)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn group_recovery_failed(&self) {
        if let Some(group) = self.server.state.borrow_mut().group.as_mut() {
            group.members.clear();
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn group_lost_quorum(&self) {
        let mut s = self.server.state.borrow_mut();
        let Some(Num(timeout)) = s
            .vars
            .get("group_replication_unreachable_majority_timeout")
            .cloned()
        else {
            return;
        };
        let Some(group) = s.group.as_mut() else {
            return;
        };
        group.online = false;
        group.quorum_loss.get_or_insert_with(|| QuorumLoss {
            since: std::time::Instant::now(),
            timeout: timeout as u64,
        });
        s.set_runtime("super_read_only".into(), Num(1));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn group_gtid_block_size(&self, sid: &str) -> Option<u64> {
        let s = self.server.state.borrow();
        if !s.group.as_ref().is_some_and(|g| g.online)
            || !matches!(s.vars.get("group_replication_group_name"), Some(Text(id)) if id == sid)
        {
            return None;
        }
        match s.vars.get("group_replication_gtid_assignment_block_size") {
            Some(Num(n)) => Some(*n as u64),
            _ => None,
        }
    }

    pub(super) fn group_fenced(&self) -> bool {
        let s = self.server.state.borrow();
        // A secondary defaults to super_read_only, which an administrator
        // can override. Loss of quorum fences writes regardless of that flag.
        s.group.as_ref().is_some_and(|g| g.quorum_loss.is_some())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn group_weight(&self) -> i64 {
        match self.server.variable("group_replication_member_weight") {
            Some(Num(weight)) => weight,
            _ => 50,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn group_view_number(&self) -> u64 {
        self.server
            .state
            .borrow()
            .group
            .as_ref()
            .map_or(0, |g| g.view)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn group_member(&self, id: &str, port: u16, ids: &History) -> GroupMember {
        let s = self.server.state.borrow();
        let group = s.group.as_ref().expect("installed group member");
        group.counters.borrow_mut().executed = ids.clone();
        GroupMember {
            id: id.into(),
            port,
            counters: group.counters.clone(),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn group_committed(&self, sid: &str, seq: u64, remote: bool, image: Option<&Self>) {
        let s = self.server.state.borrow();
        let Some(group) = s.group.as_ref().filter(|g| g.online) else {
            return;
        };
        let mut counters = group.counters.borrow_mut();
        if remote {
            counters.applied += 1;
        } else {
            counters.proposed += 1;
        }
        let keys = image.unwrap_or(self).committed_validation_keys();
        counters.validation.refresh(std::time::Instant::now());
        for &key in keys.iter() {
            counters.validation.keys.insert_mut(key);
        }
        counters.executed.insert(sid.into(), seq);
        counters.last = format!("{sid}:{seq}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn group_view(&self, members: &[GroupMember], view: u64) {
        let mut s = self.server.state.borrow_mut();
        let primary = members
            .first()
            .is_some_and(|m| s.vars["server_uuid"] == Text(m.id.clone()));
        let Some(group) = s.group.as_mut() else {
            return;
        };
        group.quorum_loss = None;
        group.members = members.to_vec();
        group.online = !members.is_empty();
        if let Some(donor) = members.first() {
            // New members inherit the certification history, not the
            // donor's transaction counters. Persistent sets share storage.
            if !Rc::ptr_eq(&group.counters, &donor.counters) {
                group.counters.borrow_mut().validation = donor.counters.borrow().validation.clone();
            }
        } else {
            group.counters = Default::default();
        }
        group.view = view;
        if primary {
            s.set_runtime("read_only".into(), Num(0));
        } else {
            s.set_runtime("super_read_only".into(), Num(1));
        }
    }

    /// Automatic GTIDs use the group's UUID while this member is online.
    /// Explicit and imported transactions retain their original source.
    pub fn automatic_sid(&self, server_uuid: &str, tag: Option<&str>) -> String {
        let s = self.server.state.borrow();
        let uuid = match (&s.group, s.vars.get("group_replication_group_name")) {
            (Some(group), Some(Text(name))) if group.online => name.as_str(),
            _ => server_uuid,
        };
        tag.map_or_else(|| uuid.to_owned(), |t| format!("{uuid}:{t}"))
    }

    pub(super) fn group_plugin(&mut self, t: &[Token]) -> Result<Value> {
        let install = kw(t, 0) == "INSTALL";
        require(
            kw(t, 2) == "GROUP_REPLICATION"
                && if install {
                    t.len() == 5 && kw(t, 3) == "SONAME" && atom(&t[4])? == "group_replication.so"
                } else {
                    t.len() == 3
                },
            INVALID,
        )?;
        require(self.is_admin(), DENIED)?;
        self.check_write()?;
        self.require_writable_ddl()?;
        if self.transaction.is_some() {
            self.finish_pending()?;
        }
        let mut s = self.server.state.borrow_mut();
        require(
            s.vars.contains_key("server_uuid"),
            "1235 42000 Group Replication requires a native server",
        )?;
        if install {
            require(
                s.group.is_none(),
                "1125 HY000 Function 'group_replication' already exists",
            )?;
        } else {
            let group = s
                .group
                .as_ref()
                .ok_or("1305 42000 PLUGIN group_replication does not exist")?;
            require(!group.online, RUNNING)?;
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.save_group_plugin(install, None)?;
        s.group = install.then(Group::default);
        s.group_defaults(self.version);
        Ok(json!({"affectedRows":0}))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn restore_group_plugin(&self, recovery: Option<(String, Option<[u8; 32]>)>) {
        let mut s = self.server.state.borrow_mut();
        s.group = Some(Group {
            recovery,
            ..Group::default()
        });
        s.group_defaults(self.version);
    }

    pub(super) fn group_setting(&self, key: String, v: &Token, scope: &str) -> Result<Value> {
        let only = scope == "PERSIST_ONLY";
        require(self.has_global_privilege("SYSTEM_VARIABLES_ADMIN"), DENIED)?;
        let raw = atom(v)?;
        let s = self.server.state.borrow();
        let group = s.group.as_ref().ok_or(UNKNOWN)?;
        require(s.vars.contains_key(&key), UNKNOWN)?;
        let name = &key["group_replication_".len()..];
        let value = if let Some((_, default, max)) = NUMERIC.iter().find(|v| v.0 == name) {
            let value = if kw(std::slice::from_ref(v), 0) == "DEFAULT" {
                *default
            } else {
                raw.parse::<i64>().map_err(|_| "1231 42000 Invalid value")?
            };
            Num(if only { value } else { value.clamp(0, *max) })
        } else {
            match name {
                "bootstrap_group" | "start_on_boot" | "recovery_get_public_key" => Num(self
                    .boolean_setting(&key, v, key.ends_with("start_on_boot"))?
                    .into()),
                "gtid_assignment_block_size" => {
                    require(
                        only || (!group.online && !group.waiting_for_majority()),
                        RUNNING,
                    )?;
                    let size = raw
                        .parse::<i64>()
                        .map_err(|_| "1231 42000 Invalid block size")?;
                    require(only || size > 0, "1231 42000 Invalid block size")?;
                    Num(size)
                }
                "group_name" => {
                    require(only || !group.online, RUNNING)?;
                    require(
                        raw.len() == 36 && gtid::parse(&format!("{raw}:1")).is_ok(),
                        "1231 42000 Invalid group UUID",
                    )?;
                    Text(raw.to_ascii_lowercase())
                }
                "local_address" | "group_seeds" => {
                    require(only || !group.online, RUNNING)?;
                    Text(raw)
                }
                _ => return Err("1235 42000 Unsupported Group Replication setting".into()),
            }
        };
        drop(s);
        let mut s = self.server.state.borrow_mut();
        if only || scope == "PERSIST" {
            let stored = Self::variable_text(&key, value.clone());
            s.persist(|records| {
                records.insert(key.clone(), stored);
            })?;
            if only {
                return Ok(json!({"affectedRows":0}));
            }
        }
        if let ("unreachable_majority_timeout", Num(seconds)) = (name, &value) {
            // A new timeout can adjust a pending wait, never revive an expired view.
            if let Some(loss) = s.group.as_mut().and_then(|g| g.quorum_loss.as_mut()) {
                if loss.waiting() {
                    loss.timeout = *seconds as u64;
                }
            }
        }
        s.set_runtime(key, value);
        Ok(json!({"affectedRows":0}))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn group_installed(&self) -> bool {
        self.server.state.borrow().group.is_some()
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_group_recovery(&self, user: &str, password: &str) -> Result<()> {
        require(self.has_global_privilege("REPLICATION_SLAVE_ADMIN"), DENIED)?;
        let mut s = self.server.state.borrow_mut();
        let group = s
            .group
            .as_mut()
            .ok_or("3139 HY000 Cannot configure a Group Replication channel")?;
        require(!group.online, RUNNING)?;
        let mut candidate = User::default();
        candidate.password(password);
        let recovery = (user.into(), candidate.verifier);
        self.save_group_plugin(true, Some(&recovery))?;
        group.recovery = Some(recovery);
        Ok(())
    }

    fn bootstrap_group(s: &mut State) -> Result<()> {
        let group = s.group.as_ref().ok_or(CONFIG)?;
        require(!group.online, RUNNING)?;
        require(
            s.replication.is_empty()
                && s.vars["group_replication_bootstrap_group"] == Num(1)
                && matches!(s.vars["group_replication_group_name"], Text(_)),
            CONFIG,
        )?;
        let Text(addr) = &s.vars["group_replication_local_address"] else {
            return Err(CONFIG.into());
        };
        let (host, port) = addr.rsplit_once(':').ok_or(CONFIG)?;
        let port = port.parse::<u16>().map_err(|_| CONFIG)?;
        require(
            matches!(host, "127.0.0.1" | "localhost") && port > 0,
            CONFIG,
        )?;
        if s.vars["group_replication_communication_stack"] == Text("MYSQL".into()) {
            require(
                s.vars["port"] == Num(port.into()) && group.authenticated(s),
                CONFIG,
            )?;
        }
        let group = s.group.as_mut().unwrap();
        group.quorum_loss = None;
        group.members.clear();
        group.online = true;
        #[cfg(not(target_arch = "wasm32"))]
        group.counters.borrow_mut().validation.refresh(std::time::Instant::now());
        group.view += 1;
        s.set_runtime("read_only".into(), Num(0));
        Ok(())
    }

    /// Start only after restoring persisted variables and setting the actual
    /// listener address. Return true when the wire process must find a donor.
    /// A failed configured attempt must not enable writes.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn prepare_group_boot(&self) -> bool {
        let mut s = self.server.state.borrow_mut();
        if !s.group.as_ref().is_some_and(|g| !g.online)
            || s.vars["group_replication_start_on_boot"] != Num(1)
            || !matches!(s.vars["group_replication_group_name"], Text(_))
            || !matches!(&s.vars["group_replication_local_address"], Text(addr) if !addr.is_empty())
        {
            return false;
        }
        s.set_runtime("super_read_only".into(), Num(1));
        if s.vars["group_replication_bootstrap_group"] == Num(1) {
            let _ = Self::bootstrap_group(&mut s);
            return false;
        }
        true
    }

    pub(super) fn group_control(&self, t: &[Token]) -> Result<Value> {
        require(t.len() == 2, INVALID)?;
        require(self.has_global_privilege("GROUP_REPLICATION_ADMIN"), DENIED)?;
        let mut s = self.server.state.borrow_mut();
        let group = s.group.as_ref().ok_or(CONFIG)?;
        if kw(t, 0) == "STOP" {
            if group.online || group.quorum_loss.is_some() {
                let group = s.group.as_mut().unwrap();
                group.online = false;
                group.quorum_loss = None;
                group.members.clear();
                group.counters = Default::default();
                s.set_runtime("super_read_only".into(), Num(1));
            }
        } else {
            Self::bootstrap_group(&mut s)?;
        }
        Ok(json!({"affectedRows":0}))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn validation_refresh_tracks_group_intervals_across_idle_periods() {
    use std::time::{Duration, Instant};
    let mut validation = Validation::default();
    let start = Instant::now();
    validation.refresh(start);
    validation.keys.insert_mut(1);
    validation.refresh(start + Duration::from_secs(59));
    assert_eq!(validation.keys.size(), 1);
    validation.refresh(start + Duration::from_secs(60));
    assert!(validation.keys.is_empty());
    validation.refresh(start + Duration::from_secs(239));
    validation.keys.insert_mut(2);
    validation.refresh(start + Duration::from_secs(240));
    assert!(validation.keys.is_empty());
}
