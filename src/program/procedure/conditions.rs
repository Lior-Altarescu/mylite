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

    pub(super) fn signal(&self, tokens: &[Token]) -> Result<Step> {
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
        let mut message = None;
        let mut number = None;
        let mut fields = std::collections::BTreeMap::new();
        let mut invalid = None;
        let mut seen = std::collections::BTreeSet::new();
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
                if !seen.insert(key.clone()) {
                    return Err(format!(
                        "1641 42000 Duplicate condition information item '{key}'"
                    ));
                }
                // Invalid values are raised when the statement runs so an
                // enclosing handler can catch them.
                match value {
                    Token::Number(n, _) if key == "MYSQL_ERRNO" => number = Some(n.as_str()),
                    Token::SingleQuotedString(text) if key != "MYSQL_ERRNO" => {
                        let limit = if key == "MESSAGE_TEXT" { 128 } else { 64 };
                        if text.chars().count() > limit {
                            invalid.get_or_insert_with(|| {
                                format!("1648 HY000 Data too long for condition item '{key}'")
                            });
                        }
                        if key == "MESSAGE_TEXT" {
                            message = Some(text.as_str());
                        } else {
                            fields.insert(key, text.clone());
                        }
                    }
                    t if word(t) == "NULL" => {
                        invalid.get_or_insert_with(|| {
                            format!(
                                "1231 42000 Variable '{key}' can't be set to the value of 'NULL'"
                            )
                        });
                    }
                    _ => return Err(UNBALANCED.into()),
                }
            }
        }
        if let Some(error) = invalid {
            return Ok(Step::InvalidSignal(error));
        }
        let (default_errno, default_message) = if code.starts_with("01") {
            (1642, "Unhandled user-defined warning condition")
        } else if code.starts_with("02") {
            (1643, "Unhandled user-defined not found condition")
        } else {
            (1644, "Unhandled user-defined exception condition")
        };
        let errno = match number {
            Some(n) => match n.parse::<u16>() {
                Ok(value) if value > 0 => value,
                _ => {
                    return Ok(Step::InvalidSignal(format!(
                        "1231 42000 Variable 'MYSQL_ERRNO' can't be set to the value of '{n}'"
                    )))
                }
            },
            None => default_errno,
        };
        let message = message.unwrap_or(default_message);
        Ok(Step::Signal(Box::new(Record {
            errno,
            state: code,
            message: message.to_owned(),
            fields: Some(fields),
        })))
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
