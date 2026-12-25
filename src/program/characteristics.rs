use super::*;

#[derive(Clone, Default)]
pub(crate) struct Characteristics {
    invoker: Option<bool>,
    deterministic: Option<bool>,
    access: Option<&'static str>,
    comment: Option<String>,
}

impl Characteristics {
    // CREATE accepts characteristics before the body, in any order. ALTER
    // accepts the same list except for determinism and has no body.
    pub(super) fn parse(mut t: &[Token], alter: bool) -> Result<(Self, &[Token])> {
        let mut options = Self::default();
        while let Some(first) = t.first() {
            let n = match word(first).as_str() {
                "SQL" if keyword(t, 1, "SECURITY") => {
                    options.invoker = Some(if keyword(t, 2, "INVOKER") {
                        true
                    } else if keyword(t, 2, "DEFINER") {
                        false
                    } else {
                        return Err("1064 42000 Invalid SQL SECURITY".into());
                    });
                    3
                }
                "COMMENT" => {
                    let Some(Token::SingleQuotedString(s) | Token::DoubleQuotedString(s)) =
                        t.get(1)
                    else {
                        return Err("1064 42000 Expected a routine comment".into());
                    };
                    options.comment = Some(s.clone());
                    2
                }
                "LANGUAGE" => {
                    if alter && matches!(t.get(1), Some(Token::Word(_))) && !keyword(t, 1, "SQL") {
                        return Err("6004 HY000 Altering the language of an existing routine is not possible.".into());
                    }
                    require(keyword(t, 1, "SQL"), "1064 42000 Expected LANGUAGE SQL")?;
                    2
                }
                "DETERMINISTIC" if !alter => {
                    options.deterministic = Some(true);
                    1
                }
                "NOT" if !alter && keyword(t, 1, "DETERMINISTIC") => {
                    options.deterministic = Some(false);
                    2
                }
                "NO" if keyword(t, 1, "SQL") => {
                    options.access = Some("NO SQL");
                    2
                }
                "CONTAINS" if keyword(t, 1, "SQL") => {
                    options.access = Some("CONTAINS SQL");
                    2
                }
                "READS" if keyword(t, 1, "SQL") && keyword(t, 2, "DATA") => {
                    options.access = Some("READS SQL DATA");
                    3
                }
                "MODIFIES" if keyword(t, 1, "SQL") && keyword(t, 2, "DATA") => {
                    options.access = Some("MODIFIES SQL DATA");
                    3
                }
                _ if alter => return Err("1064 42000 Invalid ALTER routine characteristic".into()),
                _ => break,
            };
            t = &t[n..];
        }
        Ok((options, t))
    }

    pub(super) fn apply(self, security: &mut Security) {
        if let Some(invoker) = self.invoker {
            security.invoker = invoker;
        }
        if let Some(deterministic) = self.deterministic {
            security.deterministic = deterministic;
        }
        if let Some(access) = self.access {
            security.access = access;
        }
        // MySQL ignores an empty ALTER comment.
        if let Some(comment) = self.comment.filter(|c| !c.is_empty()) {
            security.comment = comment;
        }
    }
}

fn keyword(t: &[Token], i: usize, expected: &str) -> bool {
    t.get(i).is_some_and(|token| word(token) == expected)
}
