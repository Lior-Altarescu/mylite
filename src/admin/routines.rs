use super::*;

pub(super) const RIGHTS: [&str; 3] = ["EXECUTE", "CREATE ROUTINE", "ALTER ROUTINE"];
pub(super) type Grants = BTreeMap<(String, String), BTreeSet<&'static str>>;

impl User {
    pub(super) fn scope_rights(&self, db: &str) -> BTreeSet<&'static str> {
        let Some(grants) = self.grants.get(&(db.to_owned(), "*".into())) else {
            return BTreeSet::new();
        };
        RIGHTS
            .into_iter()
            .chain(["CREATE VIEW", "SHOW VIEW", "DROP"])
            .filter(|right| grants.contains(*right) || grants.contains("ALL PRIVILEGES"))
            .collect()
    }
}

impl Server {
    // Static global grants take effect at login. USE refreshes the current
    // schema. Routine-specific grants change immediately, including via roles.
    pub(crate) fn select_scope_schema(&mut self, db: &str) {
        self.scope_schema = self.account.as_ref().map(|account| {
            let rights = self
                .state
                .borrow()
                .users
                .get(account)
                .map(|u| u.scope_rights(db))
                .unwrap_or_default();
            (db.to_owned(), rights)
        });
    }
    pub(super) fn scope_access(&self, user: &User, action: &str, db: &str) -> bool {
        let schema_access = self
            .scope_schema
            .as_ref()
            .filter(|(name, _)| name == db)
            .map_or_else(
                || user.scope_rights(db).contains(action),
                |(_, rights)| rights.contains(action),
            );
        self.scope_global.contains(action)
            || schema_access
            || self.role_access.permits(action, db, "*")
    }
    fn routine_access(&self, action: &str, kind: &str, key: &str) -> bool {
        let Some(account) = &self.account else {
            return true;
        };
        let state = self.state.borrow();
        let Some(user) = state.users.get(account) else {
            return false;
        };
        let (db, _) = schema::parts(key);
        if self.scope_access(user, action, db) {
            return true;
        }
        let object = (kind.to_owned(), key.to_owned());
        let permitted = |u: &User| {
            u.routine_grants
                .get(&object)
                .is_some_and(|g| g.contains(action))
        };
        permitted(user)
            || roles::closure(&state.users, self.active.iter().cloned())
                .iter()
                .any(|role| state.users.get(role).is_some_and(permitted))
    }
    pub(crate) fn can_execute(&self, kind: &str, key: &str) -> bool {
        self.routine_access("EXECUTE", kind, key)
    }
    pub(crate) fn can_view_routine(&self, kind: &str, key: &str) -> bool {
        RIGHTS
            .iter()
            .any(|right| self.routine_access(right, kind, key))
    }
    pub(super) fn authorize_routine(
        &self,
        definition: &program::Definition,
        db: &str,
    ) -> Result<()> {
        use program::Definition::*;
        let db = match definition {
            Alter {
                schema: Some(schema),
                ..
            } => schema.as_str(),
            _ => db,
        };
        let (kind, name, security) = match definition {
            Alter { kind, name, .. } => (*kind, name, None),
            Define(n, p) => ("PROCEDURE", n, Some(&p.security)),
            Function(n, _, _, s) => ("FUNCTION", n, Some(s)),
            Remove(n, _, false) => ("PROCEDURE", n, None),
            DropFunction(n, _) => ("FUNCTION", n, None),
            _ => return Err(DENIED.into()),
        };
        let key = schema::key(db, name);
        let Some(security) = security else {
            return require(
                self.routine_access("ALTER ROUTINE", kind, &key),
                "1370 42000 Alter routine command denied for routine",
            );
        };
        require(
            self.routine_access("CREATE ROUTINE", kind, &key),
            "1044 42000 Access denied for database",
        )?;
        self.authorize_definer(security.definer.as_ref())?;
        if kind == "FUNCTION" {
            self.require_trusted_creator()?;
        }
        Ok(())
    }
    pub(crate) fn authorize_definer(&self, definer: Option<&Account>) -> Result<()> {
        let Some(account) = definer else {
            return Ok(());
        };
        if *account == self.principal() {
            return Ok(());
        }
        require(self.permits("SET_ANY_DEFINER", "*", "*"), DENIED)?;
        if !self.state.borrow().users.contains_key(account) {
            return require(self.permits("ALLOW_NONEXISTENT_DEFINER", "*", "*"), DENIED);
        }
        self.check_protected_definer(definer)
    }

    // For ALTER and DROP, check the refreshed catalog after implicit commit.
    pub(crate) fn check_protected_definer(&self, definer: Option<&Account>) -> Result<()> {
        let state = self.state.borrow();
        let protected = definer
            .and_then(|a| state.users.get(a))
            .is_some_and(|user| user.permits("SYSTEM_USER", "*", "*"));
        require(!protected || self.permits("SYSTEM_USER", "*", "*"), DENIED)
    }
    pub(super) fn require_trusted_creator(&self) -> Result<()> {
        require(
            !matches!(self.variable("log_bin"), Some(Num(1)))
                || matches!(
                    self.variable("log_bin_trust_function_creators"),
                    Some(Num(1))
                ),
            "1419 HY000 You do not have the SUPER privilege and binary logging is enabled",
        )
    }
}

impl Database {
    // Called only after a successful DDL commit, never for a skipped GTID.
    pub(crate) fn grant_creator(&self, kind: &str, key: String) {
        let Some(account) = &self.server.account else {
            return;
        };
        if self.is_admin()
            || !matches!(
                self.server.variable("automatic_sp_privileges"),
                Some(Num(1))
            )
        {
            return;
        }
        // MySQL grants the pair together when either privilege is missing.
        let pair = ["EXECUTE", "ALTER ROUTINE"];
        if pair
            .iter()
            .all(|a| self.server.routine_access(a, kind, &key))
        {
            return;
        }
        let mut state = self.server.state.borrow_mut();
        if let Some(user) = state.users.get_mut(account) {
            user.routine_grants
                .entry((kind.into(), key))
                .or_default()
                .extend(pair);
            state.generation += 1;
        }
    }
    pub(super) fn change_routine_grants(
        &mut self,
        t: &[Token],
        on: usize,
        grant: bool,
    ) -> Result<Value> {
        require(self.is_admin(), DENIED)?;
        require(on > 1, INVALID)?;
        let mut rights = BTreeSet::new();
        for tokens in t[1..on].split(|x| *x == Token::Comma) {
            match tokens
                .iter()
                .map(word)
                .collect::<Vec<_>>()
                .join(" ")
                .as_str()
            {
                "EXECUTE" => {
                    rights.insert("EXECUTE");
                }
                "ALTER ROUTINE" => {
                    rights.insert("ALTER ROUTINE");
                }
                _ => return Err("1144 42000 Illegal GRANT/REVOKE command".into()),
            }
        }
        let object = kw(t, on + 1);
        let (db, name, tail) = match &t[on + 2..] {
            [d, Token::Period, n, tail @ ..] => (atom(d)?, atom(n)?, tail),
            [n, tail @ ..] => (self.schema().to_owned(), atom(n)?, tail),
            _ => return Err(INVALID.into()),
        };
        require(kw(tail, 0) == if grant { "TO" } else { "FROM" }, INVALID)?;
        let (account, rest) = account(&tail[1..])?;
        require(rest.is_empty(), INVALID)?;
        let key = schema::key(&db, &name.to_ascii_lowercase());
        self.refresh();
        if grant {
            require(
                self.routine_exists(&object, &key),
                "1305 42000 Routine does not exist",
            )?;
        }
        let mut state = self.server.state.borrow_mut();
        let user = state
            .users
            .get_mut(&account)
            .ok_or("1410 42000 Unknown account")?;
        let id = (object, key);
        if grant {
            user.routine_grants.entry(id).or_default().extend(rights);
        } else {
            let current = user
                .routine_grants
                .get_mut(&id)
                .ok_or("1403 42000 No such routine grant")?;
            require(
                rights.is_subset(current),
                "1403 42000 No such routine grant",
            )?;
            current.retain(|r| !rights.contains(r));
            if current.is_empty() {
                user.routine_grants.remove(&id);
            }
        }
        state.generation += 1;
        Ok(json!({"affectedRows":0}))
    }
}
