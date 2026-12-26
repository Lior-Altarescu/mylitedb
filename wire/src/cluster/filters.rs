// SQL filters are runtime settings. Keep the scope of each assignment so
// performance_schema can distinguish global and per-channel changes.
use super::*;

const REWRITE: &str = "REPLICATE_REWRITE_DB";
const DO_DB: &str = "REPLICATE_DO_DB";
const IGNORE_DB: &str = "REPLICATE_IGNORE_DB";
const DO: &str = "REPLICATE_DO_TABLE";
const IGNORE: &str = "REPLICATE_IGNORE_TABLE";
const WILD_DO: &str = "REPLICATE_WILD_DO_TABLE";
const WILD_IGNORE: &str = "REPLICATE_WILD_IGNORE_TABLE";
const SYNTAX: &str = "1064 42000 Invalid replication filter";

#[derive(Clone, Default)]
pub(super) struct Filters(BTreeMap<String, Rule>);

#[derive(Clone)]
struct Rule {
    tables: Vec<(String, String)>,
    local: bool,
}

impl Filters {
    fn parse(mut tokens: &[Token], local: bool) -> Result<Self> {
        let mut filters = Self::default();
        loop {
            let [Token::Word(key), Token::Eq, Token::LParen, rest @ ..] = tokens else {
                return Err(SYNTAX.into());
            };
            let key = key.value.to_ascii_uppercase();
            if !matches!(
                key.as_str(),
                REWRITE | DO_DB | IGNORE_DB | DO | IGNORE | WILD_DO | WILD_IGNORE
            ) {
                return Err("1235 42000 Unsupported replication filter".into());
            }
            let mut tables = vec![];
            let mut end = 0;
            if key == REWRITE {
                if rest.first() != Some(&Token::RParen) {
                    loop {
                        let [Token::LParen, Token::Word(from), Token::Comma, Token::Word(to), Token::RParen, sep, ..] =
                            &rest[end..]
                        else {
                            return Err(SYNTAX.into());
                        };
                        tables.push((from.value.clone(), to.value.clone()));
                        end += 5;
                        match sep {
                            Token::Comma => end += 1,
                            Token::RParen => break,
                            _ => return Err(SYNTAX.into()),
                        }
                    }
                }
            } else if rest.first() != Some(&Token::RParen) {
                end = rest
                    .iter()
                    .position(|t| *t == Token::RParen)
                    .ok_or(SYNTAX)?;
                for name in rest[..end].split(|t| *t == Token::Comma) {
                    if matches!(key.as_str(), DO_DB | IGNORE_DB) {
                        let [Token::Word(db)] = name else {
                            return Err(SYNTAX.into());
                        };
                        tables.push((db.value.clone(), String::new()));
                        continue;
                    }
                    if matches!(key.as_str(), WILD_DO | WILD_IGNORE) {
                        let [v] = name else { return Err(SYNTAX.into()) };
                        let (db, table) =
                            binlog::literal(Some(v))?.split_once('.').ok_or(SYNTAX)?;
                        tables.push((db.to_owned(), table.to_owned()));
                        continue;
                    }
                    let [Token::Word(db), Token::Period, Token::Word(table)] = name else {
                        return Err(SYNTAX.into());
                    };
                    tables.push((db.value.clone(), table.value.clone()));
                }
            }
            filters.0.insert(key, Rule { tables, local });
            match &rest[end + 1..] {
                [] => break,
                [Token::Comma, next @ ..] => tokens = next,
                _ => return Err(SYNTAX.into()),
            }
        }
        Ok(filters)
    }
    pub(super) fn rewrites(&self) -> &[(String, String)] {
        self.0
            .get(REWRITE)
            .map_or(&[], |rule| rule.tables.as_slice())
    }

    pub(super) fn accepts_database(&self, db: &str) -> bool {
        let matches = |rule: &Rule| rule.tables.iter().any(|(name, _)| name == db);
        if let Some(allow) = self.0.get(DO_DB).filter(|r| !r.tables.is_empty()) {
            return matches(allow);
        }
        !self.0.get(IGNORE_DB).is_some_and(matches)
    }

    pub(super) fn accepts_table(&self, db: &str, table: &str) -> bool {
        let hit = |r: &Rule| r.tables.iter().any(|(d, t)| d == db && t == table);
        if self.0.get(DO).is_some_and(hit) {
            return true;
        }
        if self.0.get(IGNORE).is_some_and(hit) {
            return false;
        }
        let wild = |rule: &Rule| {
            rule.tables.iter().any(|(d, t)| {
                Database::identifier_like(&format!("{db}.{table}"), &format!("{d}.{t}"))
            })
        };
        if self.0.get(WILD_DO).is_some_and(wild) {
            return true;
        }
        if self.0.get(WILD_IGNORE).is_some_and(wild) {
            return false;
        }
        ![DO, WILD_DO]
            .iter()
            .any(|k| self.0.get(*k).is_some_and(|r| !r.tables.is_empty()))
    }
    pub(super) fn list(&self, key: &str) -> String {
        self.0
            .get(key)
            .into_iter()
            .flat_map(|r| &r.tables)
            .map(|(db, t)| {
                if key == REWRITE {
                    format!("({db},{t})")
                } else if matches!(key, DO_DB | IGNORE_DB) {
                    db.clone()
                } else {
                    format!("{db}.{t}")
                }
            })
            .collect::<Vec<_>>()
            .join(",")
    }
    pub(super) fn rows(&self) -> Vec<(String, String, String)> {
        self.0
            .iter()
            .map(|(key, r)| {
                (
                    key.clone(),
                    self.list(key),
                    if r.local {
                        "CHANGE_REPLICATION_FILTER_FOR_CHANNEL"
                    } else {
                        "CHANGE_REPLICATION_FILTER"
                    }
                    .into(),
                )
            })
            .collect()
    }
    pub(super) fn configured(&self) -> bool {
        !self.0.is_empty()
    }
}

impl Cluster {
    pub(super) fn change_filters(
        &mut self,
        i: usize,
        name: Option<&str>,
        tokens: &[Token],
    ) -> Result<()> {
        let changes = Filters::parse(tokens, name.is_some())?;
        let n = &self.0[i];
        let selected = |c: &Channel| name.is_none_or(|v| v == c.options.channel);
        if !n.channels().any(selected) {
            return Err("1794 HY000 Replica is not configured".into());
        }
        if n.channels().any(|c| selected(c) && c.running) {
            return Err("3085 HY000 Stop the replica SQL thread before changing filters".into());
        }
        if self.1.is_some() {
            return Err("1235 42000 Replication filters require an in-memory topology".into());
        }
        // A filtered link needs a source cursor even with only one channel.
        // The target's image will diverge after the first excluded write.
        if n.link.cursor.is_none() {
            let src = &self.0[n.link.source.unwrap()];
            if !n.prefix(src) || n.position() < src.base {
                return Err("1235 42000 Filters require retained source history".into());
            }
            self.0[i].link.cursor = Some((n.position(), n.published()?));
        }
        let n = &mut self.0[i];
        if name.is_none() {
            n.global_filters.0.extend(changes.0.clone());
        }
        for c in n.channels_mut().filter(|c| selected(c)) {
            c.filters.0.extend(changes.0.clone());
        }
        self.drain();
        Ok(())
    }
}
