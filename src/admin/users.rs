use super::*;

impl State {
    /// Credentials belong to individual accounts. All remaining options
    /// belong to the list and must validate before any account is changed.
    pub(super) fn change_users(
        &mut self,
        op: &str,
        mut tail: &[Token],
        db: &Database,
        administrator: bool,
    ) -> Result<(bool, Vec<(u16, String)>)> {
        let create = op == "CREATE";
        let drop_users = op == "DROP";
        let optional = kw(tail, 0) == "IF";
        if optional {
            let n = if create {
                require(kw(tail, 1) == "NOT", INVALID)?;
                2
            } else {
                1
            };
            require(kw(tail, n) == "EXISTS", INVALID)?;
            tail = &tail[n + 1..];
        }
        let mut changes = BTreeMap::new();
        let mut warnings = Vec::new();
        let mut notes = Vec::new();
        loop {
            let (key, rest) = account(tail)?;
            tail = rest;
            if create || drop_users {
                db.definer_warnings(&key, &mut warnings);
            }
            if !create {
                self.can_manage(&db.server, &key)?;
            }
            let existing = self.users.get(&key);
            let conflict = if create {
                existing.is_some() || changes.contains_key(&key)
            } else {
                existing.is_none() || drop_users && changes.contains_key(&key)
            };
            if conflict {
                let id = format!(
                    "'{}'@'{}'",
                    key.0.replace('\'', "''"),
                    key.1.replace('\'', "''")
                );
                if !optional {
                    return Err(format!("1396 HY000 Operation {op} USER failed for {id}"));
                }
                notes.push(if create {
                    (3163, format!("Authorization ID {id} already exists."))
                } else {
                    (3162, format!("Authorization ID {id} does not exist."))
                });
            }
            let mut user = existing.cloned().unwrap_or_default();
            let identified = kw(tail, 0) == "IDENTIFIED";
            if identified {
                require(!drop_users, INVALID)?;
                tail = &tail[1..];
                if kw(tail, 0) == "WITH" {
                    require(
                        kw(tail, 1) == "CACHING_SHA2_PASSWORD",
                        "1524 HY000 Plugin unavailable",
                    )?;
                    tail = &tail[2..]
                }
                require(kw(tail, 0) == "BY" && tail.len() >= 2, INVALID)?;
                let password = atom(&tail[1])?;
                tail = &tail[2..];
                let own = db.server.account.as_ref() == Some(&key);
                if kw(tail, 0) == "REPLACE" {
                    require(op == "ALTER", INVALID)?;
                    require(own, "3893 HY000 Do not specify the current password while changing it for other users.")?;
                    tail = user.verify_replacement(tail)?;
                } else if op == "ALTER" && own && !administrator {
                    let inherited =
                        matches!(self.vars.get("password_require_current"), Some(Num(1)));
                    require(!user.password_require_current.unwrap_or(inherited),
                            "3892 HY000 Current password needs to be specified in the REPLACE clause in order to change it.")?;
                }
                user.password(&password);
            }

            if !conflict {
                changes.insert(key, (user, identified));
            }
            if let Some((Token::Comma, rest)) = tail.split_first() {
                tail = rest;
            } else {
                break;
            }
        }
        let changed = !changes.is_empty();
        if drop_users {
            require(tail.is_empty(), INVALID)?;
            for key in changes.keys() {
                self.usage.remove(key);
                self.failed_logins.remove(key);
                roles::remove(&mut self.users, key);
            }
        } else {
            let mut defaults = BTreeSet::new();
            if create && kw(tail, 0) == "DEFAULT" && kw(tail, 1) == "ROLE" {
                tail = &tail[2..];
                loop {
                    let (role, rest) = account(tail)?;
                    self.can_delegate(&db.server, &role)?;
                    require(
                        self.users.contains_key(&role),
                        "3162 HY000 Authorization ID does not exist",
                    )?;
                    defaults.insert(role);
                    tail = rest;
                    if tail.first() != Some(&Token::Comma) {
                        break;
                    }
                    tail = &tail[1..];
                }
            }
            let options = |user: &mut User| -> Result<(bool, bool)> {
                for role in &defaults {
                    user.roles.insert(role.clone(), false);
                    user.defaults.insert(role.clone());
                }
                let mut tail = tail;
                if kw(tail, 0) == "REQUIRE" {
                    (user.transport, tail) = TransportPolicy::parse(&tail[1..])?;
                }
                let reset_usage = kw(tail, 0) == "WITH";
                if reset_usage {
                    tail = user.resource_limits(&tail[1..])?;
                }
                if op == "CREATE" && user.password_changed == 0 {
                    user.password_changed = expiration::now();
                }
                let reset_lock = tail.windows(2).any(|pair| {
                    matches!(
                        kw(pair, 0).as_str(),
                        "FAILED_LOGIN_ATTEMPTS" | "PASSWORD_LOCK_TIME"
                    ) || kw(pair, 0) == "ACCOUNT" && kw(pair, 1) == "UNLOCK"
                });
                tail = user.expiration_options(tail, db.version)?;
                require(tail.is_empty(), INVALID)?;
                Ok((reset_lock, reset_usage))
            };
            if !changed {
                options(&mut User::default())?;
            }
            let mut staged = Vec::new();
            for (key, (mut user, identified)) in changes {
                let (reset_lock, reset_usage) = options(&mut user)?;
                if identified {
                    user.record_password(self, &key)?;
                }
                staged.push((key, user, reset_lock, reset_usage));
            }
            for (key, user, reset_lock, reset_usage) in staged {
                if reset_lock || create {
                    self.failed_logins.remove(&key);
                }
                if reset_usage || create {
                    self.usage.remove(&key);
                }
                self.users.insert(key, user);
            }
        }
        warnings.extend(notes);
        Ok((changed, warnings))
    }
}

pub(super) fn rename_pairs(mut tail: &[Token]) -> Result<Vec<(Account, Account)>> {
    let mut pairs = Vec::new();
    loop {
        let (old, rest) = account(tail)?;
        require(kw(rest, 0) == "TO", INVALID)?;
        let (new, rest) = account(&rest[1..])?;
        pairs.push((old, new));
        match rest {
            [] => return Ok(pairs),
            [Token::Comma, next @ ..] => tail = next,
            _ => return Err(INVALID.into()),
        }
    }
}

impl State {
    pub(super) fn rename_users(&mut self, pairs: Vec<(Account, Account)>) -> Result<()> {
        // Resolve pairs in order against a temporary name set. A later pair
        // can reuse a vacated name, but conflicts must roll back the list.
        let mut names: BTreeSet<_> = self.users.keys().collect();
        let roles: BTreeSet<_> = self.users.values().flat_map(|u| u.roles.keys()).collect();
        for (old, new) in &pairs {
            require(
                !roles.contains(old) && !roles.contains(new),
                "3532 HY000 Renaming of a role identifier is forbidden",
            )?;
            if names.contains(new) || !names.remove(old) {
                return Err(format!(
                    "1396 HY000 Operation RENAME USER failed for '{}'@'{}'",
                    old.0.replace('\'', "''"),
                    old.1.replace('\'', "''")
                ));
            }
            names.insert(new);
        }
        for (old, new) in pairs {
            let user = self.users.remove(&old).expect("validated rename source");
            self.users.insert(new.clone(), user);
            if let Some(usage) = self.usage.remove(&old) {
                self.usage.insert(new.clone(), usage);
            }
            if let Some(failures) = self.failed_logins.remove(&old) {
                self.failed_logins.insert(new, failures);
            }
        }
        Ok(())
    }
}

impl Database {
    // Report each referenced object class once, in MySQL diagnostic order.
    pub(super) fn definer_warnings(&self, account: &Account, warnings: &mut Vec<(u16, String)>) {
        let mut warn = |kind: &str| {
            warnings.push((
                4005,
                format!(
                    "User '{}'@'{}' is referenced as a definer account in {kind}.",
                    account.0, account.1
                ),
            ));
        };
        if self.events.iter().any(|(_, e)| &e.owner == account) {
            warn("an event");
        }
        if self.views.iter().any(|(_, v)| &v.definer == account) {
            warn("a view");
        }
        if self
            .routines
            .iter()
            .any(|(_, (_, _, security))| security.definer.as_ref() == Some(account))
            || self
                .procedures
                .iter()
                .any(|(_, p)| p.security.definer.as_ref() == Some(account))
        {
            warn("a stored routine");
        }
        if self
            .triggers
            .iter()
            .any(|(_, t)| t.definer.as_ref() == Some(account))
        {
            warn("a trigger");
        }
    }
}
