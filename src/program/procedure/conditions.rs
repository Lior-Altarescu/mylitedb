use super::*;

// Condition names share neither the variable namespace nor runtime storage.
// Resolve aliases when compiling so duplicate checks see the actual value.
#[derive(Default)]
pub(super) struct Conditions(Vec<(usize, String, Condition)>);

impl Conditions {
    pub(super) fn leave_blocks(&mut self, depth: usize) {
        while self.0.last().is_some_and(|(d, ..)| *d > depth) {
            self.0.pop();
        }
    }

    pub(super) fn declare(&mut self, depth: usize, token: &Token, rest: &[Token]) -> Result<()> {
        let [f, value @ ..] = rest else {
            return Err(UNBALANCED.into());
        };
        require(word(f) == "FOR", UNBALANCED)?;
        let (condition, tail) = literal(value)?;
        require(tail.is_empty(), UNBALANCED)?;
        let name = ident(token)?;
        require(
            !self.0.iter().any(|(d, n, _)| *d == depth && *n == name),
            "1332 42000 Duplicate condition",
        )?;
        self.0.push((depth, name, condition));
        Ok(())
    }

    fn lookup(&self, token: &Token) -> Result<Condition> {
        let name = ident(token)?;
        self.0
            .iter()
            .rev()
            .find(|(_, n, _)| *n == name)
            .map(|(_, _, c)| c.clone())
            .ok_or_else(|| format!("1319 42000 Undefined CONDITION: {name}"))
    }

    pub(super) fn handlers<'a>(
        &self,
        mut tokens: &'a [Token],
        declarations: &[Step],
        start: usize,
    ) -> Result<(Vec<Condition>, &'a [Token])> {
        let mut list = vec![];
        loop {
            let [first, rest @ ..] = tokens else {
                return Err(UNBALANCED.into());
            };
            let (condition, tail) = match (word(first).as_str(), rest) {
                ("NOT", [found, tail @ ..]) if word(found) == "FOUND" => {
                    (Condition::NotFound, tail)
                }
                ("SQLWARNING", _) => (Condition::Warning, rest),
                ("SQLEXCEPTION", _) => (Condition::Exception, rest),
                ("SQLSTATE", _) => literal(tokens)?,
                _ if matches!(first, Token::Number(..)) => literal(tokens)?,
                _ => (self.lookup(first)?, rest),
            };
            require(!list.contains(&condition) && !declarations.iter().any(|s| matches!(s,Step::Handler{conditions,scope,..} if scope.start==start && conditions.contains(&condition))),
                "1413 42000 Duplicate handler declared in the same block")?;
            list.push(condition);
            let [Token::Comma, next @ ..] = tail else {
                return Ok((list, tail));
            };
            tokens = next;
        }
    }

    pub(super) fn signal(&self, tokens: &[Token], names: &[String]) -> Result<Signal> {
        let [first, rest @ ..] = tokens else {
            return Err(UNBALANCED.into());
        };
        let (condition, tail) = if word(first) == "SQLSTATE" {
            literal(tokens)?
        } else {
            (self.lookup(first)?, rest)
        };
        let Condition::State(code) = condition else {
            return Err(
                "1646 HY000 SIGNAL/RESIGNAL can only use a CONDITION defined with SQLSTATE".into(),
            );
        };
        Signal::parse(Some(code), tail, names)
    }

    pub(super) fn resignal(&self, tokens: &[Token], names: &[String]) -> Result<Signal> {
        if tokens.first().is_none_or(|t| word(t) == "SET") {
            Signal::parse(None, tokens, names)
        } else {
            self.signal(tokens, names)
        }
    }
}

impl Signal {
    fn parse(code: Option<String>, tail: &[Token], names: &[String]) -> Result<Self> {
        let mut assignments = vec![];
        if let [set, items @ ..] = tail {
            require(word(set) == "SET", UNBALANCED)?;
            for item in items.split(|t| *t == Token::Comma) {
                let [key, Token::Eq, value] = item else {
                    return Err(UNBALANCED.into());
                };
                let key = word(key);
                require(
                    area::metadata(&key) || matches!(key.as_str(), "MYSQL_ERRNO" | "MESSAGE_TEXT"),
                    UNBALANCED,
                )?;
                if assignments.iter().any(|(k, _)| k == &key) {
                    return Err(format!(
                        "1641 42000 Duplicate condition information item '{key}'"
                    ));
                }
                let source = match value {
                    Token::Number(n, _) | Token::SingleQuotedString(n) => {
                        Source::Literal(n.clone())
                    }
                    t if word(t) == "NULL" => Source::Null,
                    Token::Word(w) => match area::Target::parse(names, value) {
                        Ok(target) => Source::Variable(target),
                        Err(_) => Source::Unknown(w.value.clone()),
                    },
                    _ => return Err(UNBALANCED.into()),
                };
                assignments.push((key, source));
            }
        }
        // MySQL checks string items before MYSQL_ERRNO even when it appears first.
        assignments.sort_by_key(|(key, _)| key == "MYSQL_ERRNO");
        Ok(Signal { code, assignments })
    }
}

#[derive(Clone)]
pub(in crate::program) struct Signal {
    code: Option<String>,
    assignments: Vec<(String, Source)>,
}

#[derive(Clone)]
enum Source {
    Literal(String),
    Null,
    Variable(area::Target),
    Unknown(String),
}

impl Signal {
    // Capture values at execution, including changes made since an earlier
    // invocation. Conversion errors are ordinary conditions visible to handlers.
    pub(super) fn resolve(&self, frame: &[Cell], session: &prepared::Cache) -> Result<Record> {
        let code = self.code.as_ref().ok_or(UNBALANCED)?;
        let mut record = Self::defaults(code);
        self.assign(&mut record, frame, session)?;
        Ok(record)
    }

    fn defaults(code: &str) -> Record {
        let (default_errno, default_message) = if code.starts_with("01") {
            (1642, "Unhandled user-defined warning condition")
        } else if code.starts_with("02") {
            (1643, "Unhandled user-defined not found condition")
        } else {
            (1644, "Unhandled user-defined exception condition")
        };
        Record {
            is_error: !code.starts_with("01"),
            errno: default_errno,
            state: code.to_owned(),
            message: default_message.to_owned(),
            fields: Some(Default::default()),
        }
    }

    pub(super) fn rethrow(
        &self,
        active: &[HandlerFrame],
        frame: &[Cell],
        session: &prepared::Cache,
        current: &mut Vec<Record>,
        warnings: &mut Vec<(u16, String)>,
    ) -> Result<()> {
        let h = active
            .last()
            .ok_or("1645 0K000 RESIGNAL when handler not active")?;
        current.clone_from(&h.records);
        let original = current.last().ok_or(UNBALANCED)?;
        // A replacement SQLSTATE appends a fresh condition, inheriting only
        // the message. SET alone edits the handled condition in place.
        let mut record = if let Some(code) = &self.code {
            let mut r = Self::defaults(code);
            r.message.clone_from(&original.message);
            r
        } else {
            original.clone()
        };
        if let Err(e) = self.assign(&mut record, frame, session) {
            let mut parts = e.splitn(3, ' ');
            if let (Some(errno), Some(state), Some(msg)) = (
                parts.next().and_then(|n| n.parse().ok()),
                parts.next(),
                parts.next(),
            ) {
                current.push(Record::generated(errno, state, msg));
            } else {
                current.clear();
            }
            return Err(e);
        }
        let warning = if self.code.is_some() {
            record.state.starts_with("01")
        } else {
            current.pop();
            h.warning
        };
        current.push(record);
        if !warning {
            return Err(current.last().unwrap().error());
        }
        warnings.extend(current.iter().map(|r| (r.errno, r.message.clone())));
        Ok(())
    }

    fn assign(&self, record: &mut Record, frame: &[Cell], session: &prepared::Cache) -> Result<()> {
        for (key, source) in &self.assignments {
            let invalid = |value: &str| {
                format!("1231 42000 Variable '{key}' can't be set to the value of '{value}'")
            };
            let value = match source {
                Source::Literal(s) => s.clone(),
                Source::Unknown(name) => {
                    return Err(format!(
                        "1054 42S22 Unknown column '{name}' in 'field list'"
                    ))
                }
                Source::Null => return Err(invalid("NULL")),
                Source::Variable(target) => {
                    let cell = match target {
                        area::Target::Local(i) => frame[*i].clone(),
                        area::Target::User(name) => session.user_value(name)?,
                    };
                    if matches!(cell, Cell::Null) {
                        return Err(invalid("NULL"));
                    }
                    functions::string(&cell)
                }
            };
            if key == "MYSQL_ERRNO" {
                record.errno = value
                    .trim()
                    .parse::<u16>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| invalid(&value))?;
            } else {
                let limit = if key == "MESSAGE_TEXT" { 128 } else { 64 };
                if value.chars().count() > limit {
                    return Err(format!(
                        "1648 HY000 Data too long for condition item '{key}'"
                    ));
                }
                if key == "MESSAGE_TEXT" {
                    record.message = value;
                } else {
                    record
                        .fields
                        .get_or_insert_with(|| {
                            [
                                ("CLASS_ORIGIN".to_owned(), "ISO 9075".to_owned()),
                                ("SUBCLASS_ORIGIN".to_owned(), "ISO 9075".to_owned()),
                            ]
                            .into_iter()
                            .collect()
                        })
                        .insert(key.clone(), value);
                }
            }
        }
        Ok(())
    }
}

fn literal(tokens: &[Token]) -> Result<(Condition, &[Token])> {
    match tokens {
        [Token::Number(n, _), rest @ ..] => {
            let n = n
                .parse::<u32>()
                .ok()
                .filter(|n| *n != 0)
                .ok_or("1525 HY000 Incorrect CONDITION value")?;
            Ok((Condition::Errno(n), rest))
        }
        [state, tail @ ..] if word(state) == "SQLSTATE" => {
            let tail = match tail {
                [value, rest @ ..] if word(value) == "VALUE" => rest,
                _ => tail,
            };
            let [Token::SingleQuotedString(code), rest @ ..] = tail else {
                return Err(UNBALANCED.into());
            };
            require(
                code.len() == 5
                    && !code.starts_with("00")
                    && code.bytes().all(|b| b.is_ascii_alphanumeric()),
                "1407 42000 Bad SQLSTATE",
            )?;
            Ok((Condition::State(code.clone()), rest))
        }
        _ => Err(UNBALANCED.into()),
    }
}
