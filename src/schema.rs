use super::*;
pub(super) const DEFAULT: &str = "ddl_test";
// NUL is forbidden in MySQL identifiers. Keep legacy keys for the default schema.
pub(super) fn parts(key: &str) -> (&str, &str) {
    key.split_once('\0').unwrap_or((DEFAULT, key))
}
pub(super) fn key(schema: &str, table: &str) -> String {
    if schema == DEFAULT {
        table.into()
    } else {
        format!("{schema}\0{table}")
    }
}
pub(super) fn parent(schema: &str, name: &ObjectName) -> Result<String> {
    let local = table_name(name)?;
    Ok(key(
        if name.0.len() == 2 {
            &name.0[0].value
        } else {
            schema
        },
        &local.value,
    ))
}
impl Database {
    pub(super) fn schema_defaults(&self, name: &str) -> (String, String) {
        self.schema_defaults
            .get(name)
            .cloned()
            .unwrap_or_else(|| ("utf8mb4".into(), collation::DEFAULT.into()))
    }
    pub(super) fn define_schema(
        &mut self,
        n: &ObjectName,
        optional: bool,
        options: &syntax::Options,
    ) -> Result<Value> {
        let name = &single(n)?.value;
        require(
            !name.is_empty() && !name.contains('\0') && name.chars().count() <= 64,
            "1102 42000 Incorrect database name",
        )?;
        let exists = name == DEFAULT || self.schemas.contains(name);
        if options.schema_alter {
            require(exists, "1049 42000 Unknown database")?;
        } else if exists || name == "information_schema" {
            require(optional, "1007 HY000 Database exists")?;
            return Ok(json!({"affectedRows":1}));
        }
        // Validate both options before publishing either the schema or its defaults.
        if options.schema_charset.is_some() || options.schema_collation.is_some() {
            let collation = options
                .schema_collation
                .as_deref()
                .map(str::to_ascii_lowercase);
            let explicit = match collation.as_deref() {
                Some(c @ ("latin1_swedish_ci" | "ascii_general_ci" | "utf8mb3_general_ci")) => {
                    Some(c)
                }
                Some(c) => Some(collation::resolve(c)?),
                None => None,
            };
            let charset = options
                .schema_charset
                .as_deref()
                .or_else(|| explicit.and_then(|c| c.split_once('_').map(|(cs, _)| cs)))
                .unwrap_or("utf8mb4")
                .to_ascii_lowercase();
            let default = match charset.as_str() {
                "utf8mb4" => collation::DEFAULT,
                "utf8" | "utf8mb3" => "utf8mb3_general_ci",
                "latin1" => "latin1_swedish_ci",
                "ascii" => "ascii_general_ci",
                _ => return Err(format!("1115 42000 Unknown character set: '{charset}'")),
            };
            let canonical = explicit.unwrap_or(default);
            require(
                canonical.split('_').next() == default.split('_').next(),
                "1253 42000 COLLATION is not valid for CHARACTER SET",
            )?;
            self.schema_defaults
                .insert_mut(name.clone(), (charset, canonical.into()));
        }
        if options.schema_alter {
            return Ok(json!({"affectedRows":0}));
        }
        self.schemas.insert_mut(name.clone());
        Ok(json!({"affectedRows":1}))
    }
    pub(super) fn schema(&self) -> &str {
        self.selected.as_deref().unwrap_or(DEFAULT)
    }
    pub(super) fn table_key(&self, n: &ObjectName) -> Result<String> {
        let name = table_name(n)?;
        let schema = if n.0.len() == 2 {
            &n.0[0].value
        } else {
            self.schema()
        };
        require(!schema.is_empty(), "1046 3D000 No database selected")?;
        require(
            schema == DEFAULT || self.schemas.contains(schema),
            "1049 42000 Unknown database",
        )?;
        Ok(key(schema, &name.value))
    }
    pub(super) fn resolve_table(&self, f: &TableFactor) -> Result<(String, String)> {
        let (_, alias) = relation(f)?;
        let TableFactor::Table { name, .. } = f else {
            return Err("expected table".into());
        };
        Ok((self.table_key(name)?, alias))
    }
    pub fn use_schema(&mut self, name: &str) -> Result<()> {
        if name.eq_ignore_ascii_case("information_schema") {
            self.server.select_scope_schema(name);
            self.catalog = Some("information_schema".into());
            return Ok(());
        }
        require(
            name == DEFAULT || self.schemas.contains(name),
            "1049 42000 Unknown database",
        )?;
        self.server.select_scope_schema(name);
        self.selected = Some(name.into());
        self.catalog = None;
        Ok(())
    }
    pub(super) fn drop_schema(&mut self, n: &ObjectName, optional: bool) -> Result<Value> {
        let name = &single(n)?.value;
        require(
            name != DEFAULT && name != "information_schema",
            "1044 42000 Reserved database",
        )?;
        if !self.schemas.contains(name) {
            require(optional, "1008 HY000 Database doesn't exist")?;
        }
        self.check_drop_schema(name)?;
        self.schemas.remove_mut(name);
        self.schema_defaults.remove_mut(name);
        for (key, _) in self.procedures.clone().iter() {
            if parts(key).0 == name {
                self.procedures.remove_mut(key);
            }
        }
        for (key, _) in self.events.clone().iter() {
            if parts(key).0 == name {
                self.events.remove_mut(key);
            }
        }
        for (key, _) in self.triggers.clone().iter() {
            if parts(key).0 == name {
                self.triggers.remove_mut(key);
            }
        }
        for (key, _) in self.routines.clone().iter() {
            if parts(key).0 == name {
                self.routines.remove_mut(key);
            }
        }
        let mut count = 0;
        for (key, _) in self.views.clone().iter() {
            if parts(key).0 == name {
                self.views.remove_mut(key);
                count += 1;
            }
        }

        for (k, _) in self.tables.clone().iter() {
            if parts(k).0 == name {
                self.tables.remove_mut(k);
                self.temporary.remove_mut(k);
                count += 1;
            }
        }
        if self.schema() == name {
            self.selected = Some(String::new());
        }
        Ok(json!({"affectedRows":count}))
    }
}
