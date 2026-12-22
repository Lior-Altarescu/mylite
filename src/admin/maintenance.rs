use super::*;
impl Server {
    pub(crate) fn unlock_tables(&self) {
        self.activity.borrow_mut().tables.clear()
    }
}
impl Database {
    fn conflicting_lock(
        &mut self,
        keys: &BTreeMap<String, bool>,
        ddl: bool,
        explicit: bool,
    ) -> Result<()> {
        let mut me = self.server.activity.borrow_mut();
        me.pending = None;
        for other in self
            .server
            .state
            .borrow()
            .sessions
            .iter()
            .filter_map(Weak::upgrade)
        {
            if Rc::ptr_eq(&other, &self.server.activity) {
                continue;
            }
            let other = other.borrow();
            for (name, write) in keys {
                let busy = other
                    .tables
                    .get(name)
                    .is_some_and(|exclusive| *exclusive || *write)
                    || other
                        .metadata
                        .get(name)
                        .is_some_and(|writer| ddl || (explicit && (*write || *writer)))
                    || (!ddl
                        && !me.metadata.contains_key(name)
                        && other
                            .pending
                            .as_ref()
                            .is_some_and(|(key, kind)| key == name && kind == "EXCLUSIVE"));
                if busy {
                    let kind = if ddl {
                        "EXCLUSIVE"
                    } else if *write {
                        "SHARED_WRITE"
                    } else {
                        "SHARED_READ"
                    };
                    self.blocker = Some(other.id);
                    me.waiting = self.blocker;
                    me.pending = Some((name.clone(), kind.into()));
                    return Err("1205 HY000 Lock wait timeout exceeded".into());
                }
            }
        }
        self.blocker = None;
        me.waiting = None;
        if !ddl && !explicit && self.transaction.is_some() {
            for (key, write) in keys {
                *me.metadata.entry(key.clone()).or_default() |= *write
            }
        }
        Ok(())
    }
    pub(crate) fn check_table_locks(&mut self, c: &program::Command) -> Result<()> {
        let program::Command::Sql(stmt, _) = c else {
            return Ok(());
        };
        if matches!(stmt, Statement::StartTransaction { .. }) {
            self.server.unlock_tables()
        }
        let ddl = matches!(
            stmt,
            Statement::AlterTable { .. }
                | Statement::Drop { .. }
                | Statement::Truncate { .. }
                | Statement::CreateIndex(_)
                | Statement::CreateTable(_)
        );
        let write = !matches!(stmt, Statement::Query(_));
        if !ddl
            && !matches!(
                stmt,
                Statement::Query(_)
                    | Statement::Insert(_)
                    | Statement::Update { .. }
                    | Statement::Delete(_)
            )
        {
            return Ok(());
        }
        if !ddl
            && self.transaction.is_none()
            && !self
                .server
                .state
                .borrow()
                .sessions
                .iter()
                .filter_map(Weak::upgrade)
                .any(|a| {
                    let a = a.borrow();
                    !a.tables.is_empty() || a.pending.is_some()
                })
        {
            return Ok(());
        }
        let mut keys = BTreeMap::new();
        let result = visit_relations(stmt, |n| match self.table_key(n) {
            Ok(key) => {
                let exclusive = write && !mutation_source(stmt, n);
                *keys.entry(key).or_insert(false) |= exclusive;
                ControlFlow::Continue(())
            }
            Err(_)
                if n.0.len() == 2
                    && matches!(
                        n.0[0].value.to_ascii_lowercase().as_str(),
                        "information_schema" | "performance_schema" | "mysql"
                    ) =>
            {
                ControlFlow::Continue(())
            }
            Err(e) => ControlFlow::Break(e),
        });
        if let ControlFlow::Break(e) = result {
            return Err(e);
        }
        {
            let me = self.server.activity.borrow();
            if !me.tables.is_empty() {
                for (key, write) in &keys {
                    let exclusive = me
                        .tables
                        .get(key)
                        .ok_or("1100 HY000 Table was not locked with LOCK TABLES")?;
                    require(
                        !write || *exclusive,
                        "1099 HY000 Table was locked with a READ lock",
                    )?;
                }
            }
        }
        self.conflicting_lock(&keys, ddl, false)
    }
    pub(super) fn maintenance(&mut self, t: &[Token], arrays: bool) -> Result<Value> {
        let op = kw(t, 0);
        let ok = json!({"affectedRows":0});
        if op == "UNLOCK" {
            require(t.len() == 2, INVALID)?;
            if !self.server.activity.borrow().tables.is_empty() && self.transaction.is_some() {
                self.finish_pending()?
            }
            self.server.unlock_tables();
            return Ok(ok);
        }
        if self.transaction.is_some() {
            self.finish_pending()?
        }
        self.refresh();
        if op == "LOCK" {
            self.server.unlock_tables()
        }
        let mut keys = BTreeMap::new();
        let mut names = vec![];
        for part in t[2..].split(|v| *v == Token::Comma) {
            let (name, exclusive) = if op == "LOCK" {
                let (mode, name) = part.split_last().ok_or(INVALID)?;
                let write = match word(mode).as_str() {
                    "READ" => false,
                    "WRITE" => true,
                    _ => return Err(INVALID.into()),
                };
                (name, write)
            } else {
                (part, true)
            };
            let (db, table) = match name {
                [n] => (self.schema().to_owned(), atom(n)?),
                [d, Token::Period, n] => (atom(d)?, atom(n)?),
                _ => return Err(INVALID.into()),
            };
            require(
                self.server.permits("SELECT", &db, &table)
                    && if op == "LOCK" {
                        self.server.permits("LOCK TABLES", &db, &table)
                    } else {
                        self.server.permits("INSERT", &db, &table)
                    },
                "1142 42000 Command denied for table",
            )?;
            let key = schema::key(&db, &table);
            if op == "LOCK" {
                self.table(&key)?;
            }
            names.push((key.clone(), format!("{db}.{table}")));
            keys.insert(key, exclusive);
        }
        self.conflicting_lock(&keys, false, true)?;
        if op == "LOCK" {
            self.server.activity.borrow_mut().tables = keys;
            return Ok(ok);
        }
        let mut rows = vec![];
        for (key, name) in names {
            // Local index cardinalities are maintained with writes and already exact.
            if self.tables.contains_key(&key) {
                rows.push(vec![
                    json!(name),
                    json!("analyze"),
                    json!("status"),
                    json!("OK"),
                ])
            } else {
                rows.push(vec![
                    json!(name),
                    json!("analyze"),
                    json!("Error"),
                    json!(format!("Table '{name}' doesn't exist")),
                ]);
                rows.push(vec![
                    json!(name),
                    json!("analyze"),
                    json!("status"),
                    json!("Operation failed"),
                ]);
            }
        }
        Ok(self.report(&["Table", "Op", "Msg_type", "Msg_text"], rows, arrays))
    }
}
