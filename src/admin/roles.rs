use super::*;
type Users = BTreeMap<Account, User>;
fn accounts(mut t: &[Token]) -> Result<Vec<Account>> {
    let mut out = vec![];
    loop {
        let (a, tail) = account(t)?;
        out.push(a);
        if tail.is_empty() {
            return Ok(out);
        }
        t = tail.strip_prefix(&[Token::Comma]).ok_or(INVALID)?;
    }
}
fn closure(users: &Users, start: impl IntoIterator<Item = Account>) -> BTreeSet<Account> {
    let mut stack: Vec<_> = start.into_iter().collect();
    let mut seen = BTreeSet::new();
    while let Some(role) = stack.pop() {
        if seen.insert(role.clone()) {
            if let Some(u) = users.get(&role) {
                stack.extend(u.roles.keys().cloned())
            }
        }
    }
    seen
}
pub(super) fn remove(users: &mut Users, key: &Account) {
    users.remove(key);
    for u in users.values_mut() {
        u.roles.remove(key);
        u.defaults.remove(key);
    }
}
impl Server {
    fn principal(&self) -> Account {
        self.account
            .clone()
            .unwrap_or_else(|| ("root".into(), "localhost".into()))
    }
    pub(crate) fn reset_roles(&mut self) {
        let roles = self
            .state
            .borrow()
            .users
            .get(&self.principal())
            .map(|u| u.defaults.clone())
            .unwrap_or_default();
        self.activate(roles)
    }
    // MySQL keeps inherited database grants until the session reactivates roles.
    fn activate(&mut self, roles: BTreeSet<Account>) {
        let s = self.state.borrow();
        let mut access = User::default();
        for role in closure(&s.users, roles.iter().cloned()) {
            if let Some(u) = s.users.get(&role) {
                for (k, g) in &u.grants {
                    access
                        .grants
                        .entry(k.clone())
                        .or_default()
                        .extend(g.iter().cloned());
                }
            }
        }
        self.active = roles;
        self.role_access = Rc::new(access);
    }
    pub(super) fn allowed(&self, a: &Account, f: impl Fn(&User) -> bool) -> bool {
        self.state
            .borrow()
            .users
            .get(a)
            .is_some_and(|u| f(u) || f(&self.role_access))
    }
    pub(crate) fn current_roles(&self) -> String {
        let roles = self.active.iter().map(display).collect::<Vec<_>>();
        if roles.is_empty() {
            "NONE".into()
        } else {
            roles.join(",")
        }
    }
}
fn selected(t: &[Token], user: &User, session: bool) -> Result<BTreeSet<Account>> {
    if t.len() == 1 && t[0].to_string().eq_ignore_ascii_case("NONE") {
        return Ok(Default::default());
    }
    if session && t.len() == 1 && t[0].to_string().eq_ignore_ascii_case("DEFAULT") {
        return Ok(user.defaults.clone());
    }
    let mut all: BTreeSet<_> = user.roles.keys().cloned().collect();
    if t.first()
        .is_some_and(|v| v.to_string().eq_ignore_ascii_case("ALL"))
    {
        if t.len() > 1 {
            require(session && kw(t, 1) == "EXCEPT", INVALID)?;
            for a in accounts(&t[2..])? {
                require(all.remove(&a), "3530 HY000 Role is not granted")?
            }
        }
        return Ok(all);
    }
    let chosen: BTreeSet<_> = accounts(t)?.into_iter().collect();
    require(chosen.is_subset(&all), "3530 HY000 Role is not granted")?;
    Ok(chosen)
}
impl Database {
    pub(super) fn role_command(&mut self, t: &[Token]) -> Result<Value> {
        let ok = json!({"affectedRows":0});
        let me = self.server.principal();
        let op = kw(t, 0);
        if op == "SET" && kw(t, 1) == "ROLE" {
            let s = self.server.state.borrow();
            let roles = selected(&t[2..], s.users.get(&me).ok_or(DENIED)?, true)?;
            drop(s);
            self.server.activate(roles);
            return Ok(ok);
        }
        let admin = self.is_admin();
        self.check_write()?;
        if self.transaction.is_some() {
            self.finish_pending()?
        }
        let mut state = self.server.state.borrow_mut();
        let mut users = state.users.clone();
        if op == "CREATE" || op == "DROP" {
            require(admin, DENIED)?;
            let mut tail = &t[2..];
            let optional = kw(tail, 0) == "IF";
            if optional {
                let n = if op == "CREATE" {
                    require(kw(tail, 1) == "NOT", INVALID)?;
                    2
                } else {
                    1
                };
                require(kw(tail, n) == "EXISTS", INVALID)?;
                tail = &tail[n + 1..];
            }
            for a in accounts(tail)? {
                if users.contains_key(&a) == (op == "CREATE") {
                    require(optional, "1396 HY000 Role operation failed")?;
                    continue;
                }
                if op == "CREATE" {
                    users.insert(
                        a,
                        User {
                            locked: true,
                            ..Default::default()
                        },
                    );
                } else {
                    remove(&mut users, &a)
                }
            }
        } else {
            let sep = if op == "REVOKE" { "FROM" } else { "TO" };
            let n = t
                .iter()
                .position(|v| v.to_string().eq_ignore_ascii_case(sep))
                .ok_or(INVALID)?;
            let mut tail = &t[n + 1..];
            let delegate = op == "GRANT"
                && tail.len() >= 3
                && tail[tail.len() - 3..]
                    .iter()
                    .map(word)
                    .eq(["WITH", "ADMIN", "OPTION"].map(String::from));
            if delegate {
                tail = &tail[..tail.len() - 3]
            }
            let targets = accounts(tail)?;
            if op == "SET" {
                require(kw(t, 2) == "ROLE" && n > 3, INVALID)?;
                for a in targets {
                    require(admin || a == me, DENIED)?;
                    let u = users
                        .get_mut(&a)
                        .ok_or("3523 HY000 Unknown authorization ID")?;
                    u.defaults = selected(&t[3..n], u, false)?;
                }
            } else {
                require(n > 1, INVALID)?;
                for role in accounts(&t[1..n])? {
                    require(
                        admin
                            || state
                                .users
                                .get(&me)
                                .is_some_and(|u| u.roles.get(&role) == Some(&true)),
                        DENIED,
                    )?;
                    require(
                        users.contains_key(&role),
                        "3523 HY000 Unknown authorization ID",
                    )?;
                    let inherited = closure(&users, [role.clone()]);
                    for a in &targets {
                        let u = users
                            .get_mut(a)
                            .ok_or("3523 HY000 Unknown authorization ID")?;
                        if op == "GRANT" {
                            require(!inherited.contains(a), "3524 HY000 Role graph cycle")?;
                            *u.roles.entry(role.clone()).or_default() |= delegate;
                        } else {
                            require(
                                u.roles.remove(&role).is_some(),
                                "3530 HY000 Role is not granted",
                            )?;
                            u.defaults.remove(&role);
                        }
                    }
                }
            }
        }
        state.users = users;
        state.generation += 1;
        Ok(ok)
    }
}
