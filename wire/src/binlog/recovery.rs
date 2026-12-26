// The native group applier replays effects, never SQL text. Keep the
// serialized patches in the same checksummed snapshot as the event stream.
use super::*;
use mylite::{History, LoggedQuery};
use serde::{Deserialize, Serialize};

const LIMIT: usize = 256;
const BYTES: usize = 2 * 1024 * 1024;
const BAD: &str = "Invalid group recovery history";

#[derive(Serialize, Deserialize)]
struct Change {
    file: u32,
    sid: String,
    seq: u64,
    before: String,
    ddl: Option<LoggedQuery>,
    patch: Value,
}

#[derive(Clone, Default)]
pub(super) struct Journal {
    changes: VecDeque<(usize, Rc<Change>)>,
    bytes: usize,
}

impl Journal {
    fn pop(&mut self) {
        if let Some((size, _)) = self.changes.pop_front() {
            self.bytes -= size;
        }
    }

    pub(super) fn purge(&mut self, first: u32) {
        while self.changes.front().is_some_and(|(_, c)| c.file < first) {
            self.pop();
        }
    }

    fn push(&mut self, change: Change) {
        let size = json!(change).to_string().len();
        self.bytes += size;
        self.changes.push_back((size, Rc::new(change)));
        while self.bytes > BYTES || self.changes.len() > LIMIT {
            self.pop();
        }
    }

    pub(super) fn append(
        &mut self,
        file: u32,
        sid: &str,
        seq: u64,
        old: &Database,
        new: &Database,
        ddl: Option<&LoggedQuery>,
    ) {
        // Only the verifier-based account encoder may supply account SQL.
        let account = ddl.is_some_and(|q| q.account);
        if !account && old.account_revision() != new.account_revision() {
            return;
        }
        let patch = if ddl.is_some() {
            new.relay_metadata(old)
        } else {
            new.relay_rows(old)
        };
        if let (Ok(patch), Ok(before)) = (patch, old.group_data_fingerprint()) {
            if account == patch.get("users").is_some() {
                self.push(Change {
                    file,
                    sid: sid.into(),
                    seq,
                    before,
                    ddl: ddl.cloned(),
                    patch,
                });
            }
        }
    }

    pub(super) fn save(&self) -> Value {
        Value::Array(
            self.changes
                .iter()
                .map(|(_, c)| json!(c.as_ref()))
                .collect(),
        )
    }

    pub(super) fn load(
        data: &Value,
        files: &VecDeque<File>,
        ids: &History,
        accounts: bool,
    ) -> Result<Self> {
        let mut out = Self::default();
        if data.is_null() {
            return Ok(out);
        }
        let changes = data.as_array().ok_or(BAD)?;
        for raw in changes {
            let change: Change = serde_json::from_value(raw.clone()).map_err(|_| BAD)?;
            let account = change.ddl.as_ref().is_some_and(|q| q.account);
            if account != change.patch.get("users").is_some()
                || (account && !accounts)
                || !ids.covers(&change.sid, change.seq, change.seq)
                || !files.iter().any(|f| {
                    f.index == change.file
                        && f.runs.iter().any(|r| {
                            r.origin == change.sid && (r.first..=r.last).contains(&change.seq)
                        })
                })
            {
                return Err(BAD.into());
            }
            out.push(change);
        }
        if out.changes.len() != changes.len() {
            return Err(BAD.into());
        }
        Ok(out)
    }
}

impl Binlog {
    // Build a private candidate, including this member's outbound events.
    // The caller verifies the resulting image before publishing either.
    pub(crate) fn recover_group_history(
        &self,
        local: &mut Database,
        log: &mut Self,
        from: &History,
        to: &History,
        limit: usize,
        donor: &Database,
    ) -> Result<()> {
        let mut expected = from.clone();
        let mut count = 0;
        let mut touched = std::collections::BTreeSet::new();
        for (_, change) in &self.recovery.changes {
            let Change {
                sid,
                seq,
                patch,
                ddl,
                ..
            } = change.as_ref();
            if !to.covers(sid, *seq, *seq) || from.covers(sid, *seq, *seq) {
                continue;
            }
            count += 1;
            if count > limit
                || expected.covers(sid, *seq, *seq)
                || local.group_data_fingerprint()? != change.before
            {
                return Err(BAD.into());
            }
            if let Some(users) = patch.get("users") {
                touched.extend(users.as_object().ok_or(BAD)?.keys());
            }
            *local = if ddl.is_some() {
                local.replay_channel_metadata(patch, |_, _| true, &[])?.0
            } else {
                local.replay_rows(patch)?
            };
            log.record(sid, *seq, local, ddl.as_ref());
            expected.insert(sid.clone(), *seq);
        }
        // Unrelated member-local users may differ. Every account changed
        // by the archived prefix must match the donor at startup.
        if !touched.is_empty() {
            let differences = local.relay_metadata(donor)?;
            if touched
                .iter()
                .any(|name| differences["users"].get(*name).is_some())
            {
                return Err(BAD.into());
            }
        }
        if expected != *to {
            return Err(BAD.into());
        }
        Ok(())
    }
}
