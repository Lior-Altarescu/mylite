// Dump tools save a setting into a user variable and change it in the
// same SET. Every right-hand side reads the pre-statement session.
use super::*;

pub(crate) fn target(lhs: &[Token]) -> Option<&'static str> {
    let key = match lhs {
        [k] => word(k),
        [scope, k] if matches!(word(scope).as_str(), "LOCAL" | "SESSION") => word(k),
        [scope, Token::Period, k] if matches!(word(scope).as_str(), "@@LOCAL" | "@@SESSION") => {
            word(k)
        }
        _ => return None,
    };
    match key.strip_prefix("@@").unwrap_or(&key) {
        "FOREIGN_KEY_CHECKS" => Some("foreign_key_checks"),
        "UNIQUE_CHECKS" => Some("unique_checks"),
        _ => None,
    }
}

pub(crate) fn handles(t: &[Token]) -> bool {
    t[1..].split(|v| *v == Token::Comma).any(|part| {
        part.iter()
            .position(|v| *v == Token::Eq)
            .is_some_and(|i| target(&part[..i]).is_some())
    })
}

impl Database {
    pub(crate) fn default_checks_disabled(&self, name: &str) -> bool {
        matches!(self.server.variable(name), Some(Num(0)))
    }

    pub(super) fn set_checks(&mut self, t: &[Token]) -> Result<Value> {
        let mut saved = vec![];
        let mut foreign = self.foreign_checks_disabled;
        let mut unique = self.unique_checks_disabled;
        for part in t[1..].split(|v| *v == Token::Comma) {
            let eq = part.iter().position(|v| *v == Token::Eq).ok_or(INVALID)?;
            let lhs = &part[..eq];
            let rhs = &part[eq + 1..];
            let qualified;
            let value = match rhs {
                [v] => v,
                [scope, Token::Period, key]
                    if matches!(word(scope).as_str(), "@@SESSION" | "@@LOCAL" | "@@GLOBAL") =>
                {
                    qualified = Token::make_keyword(&format!("{}.{}", word(scope), word(key)));
                    &qualified
                }
                _ => return Err(INVALID.into()),
            };
            if let Some(name) = target(lhs) {
                // Explicit DEFAULT uses the inverse of the global bit on
                // all tested releases. Fresh connections inherit it directly.
                let disabled =
                    !self.boolean_setting(name, value, self.default_checks_disabled(name))?;
                if name == "foreign_key_checks" {
                    foreign = disabled
                } else {
                    unique = disabled
                }
            } else {
                let [var] = lhs else {
                    return Err(INVALID.into());
                };
                let name = word(var).to_ascii_lowercase();
                require(name.starts_with('@') && !name.starts_with("@@"), INVALID)?;
                let cell = match value {
                    Token::Word(_) if word(value).starts_with("@@") => {
                        self.checked_variable(&word(value))?
                    }
                    Token::Word(_) if word(value).starts_with('@') => {
                        self.cache.user_value(&word(value).to_ascii_lowercase())?
                    }
                    Token::Number(n, _) => Num(n.parse().map_err(|_| INVALID)?),
                    Token::SingleQuotedString(s) | Token::DoubleQuotedString(s) => Text(s.clone()),
                    _ => return Err(INVALID.into()),
                };
                saved.push((name, cell.json()));
            }
        }
        for (name, v) in saved {
            self.cache.set_user_value(name, v)
        }
        self.foreign_checks_disabled = foreign;
        self.unique_checks_disabled = unique;
        self.warnings.clear();
        self.has_error = false;
        Ok(json!({"affectedRows":0}))
    }
}
