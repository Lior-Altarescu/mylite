use super::*;

impl Table {
    pub(crate) fn definition_sql(&self) -> String {
        if let Some(original) = &self.options.original {
            return original.clone();
        }
        let mut definition = self.ddl().clone();
        definition.if_not_exists = false;
        for key in &self.spatial_keys {
            let field = self.indexes[key].fields[0];
            definition
                .constraints
                .push(TableConstraint::FulltextOrSpatial {
                    fulltext: false,
                    index_type_display: KeyOrIndexDisplay::Key,
                    opt_index_name: Some(Ident::with_quote('`', key)),
                    columns: vec![definition.columns[field].name.clone()],
                });
        }
        let mut sql = definition.to_string();
        if !self.options.partition.is_empty() {
            sql.push_str(" PARTITION BY ");
            sql.push_str(
                &self
                    .options
                    .partition
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        sql
    }
    pub(crate) fn spatial(&mut self, name: String, fields: Vec<usize>) -> Result<()> {
        require(
            fields.len() == 1,
            "1070 42000 spatial index needs one column",
        )?;
        let c = &self.columns[fields[0]];
        require(c.required, "1252 42000 spatial column must be NOT NULL")?;
        require(
            is_point(&c.kind),
            "1687 42000 spatial column must be geometry",
        )?;
        let key = name.to_ascii_lowercase();
        self.index(key.clone(), fields, false)?;
        self.spatial_keys.insert(key);
        Ok(())
    }
    pub(crate) fn add_index(
        &mut self,
        name: String,
        fields: Vec<usize>,
        unique: bool,
    ) -> Result<()> {
        require(
            self.options.original.is_none(),
            "cannot extend index metadata on extended CREATE syntax",
        )?;
        let columns = fields
            .iter()
            .map(|&i| self.ddl().columns[i].name.clone())
            .collect();
        self.index(name.clone(), fields, unique)?;
        let index_name = Some(Ident::with_quote('`', name));
        let constraint = if unique {
            TableConstraint::Unique {
                name: None,
                index_name,
                index_type_display: KeyOrIndexDisplay::Key,
                index_type: None,
                columns,
                index_options: vec![],
                characteristics: None,
                nulls_distinct: NullsDistinctOption::None,
            }
        } else {
            TableConstraint::Index {
                display_as_key: true,
                name: index_name,
                index_type: None,
                columns,
            }
        };
        std::rc::Rc::make_mut(self.definition.as_mut().unwrap())
            .constraints
            .push(constraint);
        Ok(())
    }
    pub(crate) fn virtual_table(names: &[&str], rows: Vec<Row>) -> Self {
        let mut table = Self::default();
        for name in names {
            table.columns.push(Column {
                collation: String::new(),
                name: (*name).into(),
                kind: DataType::Text,
                default: Null,
                required: false,
            });
        }
        for (i, row) in rows.into_iter().enumerate() {
            table.rows.insert_mut(i as u64, row);
        }
        table
    }
}

impl Database {
    pub(crate) fn permanent(&self) -> impl Iterator<Item = (&String, &Table)> {
        self.tables
            .iter()
            .filter(|(name, _)| !self.temporary.contains(*name))
    }
    pub(crate) fn metadata(&self, kind: &str) -> Result<Table> {
        let mut rows = vec![];
        if let Some(table) = self.system_table(kind)? {
            return Ok(table);
        }
        let columns: &[&str] = match kind.to_ascii_uppercase().as_str() {
            "SCHEMATA" => {
                rows.push(vec![Text("ddl_test".into())]);
                rows.extend(self.schemas.iter().map(|n| vec![Text(n.clone())]));
                &["SCHEMA_NAME"]
            }
            "TRIGGERS" => {
                for (name, t) in self.triggers.iter() {
                    rows.push(vec![
                        Text(schema::parts(name).0.into()),
                        Text(schema::parts(name).1.into()),
                        Text(t.event.clone()),
                        Text(schema::parts(&t.table).1.into()),
                        Text(
                            if !t.before.is_empty() {
                                "BEFORE"
                            } else {
                                "AFTER"
                            }
                            .into(),
                        ),
                    ]);
                }
                &[
                    "TRIGGER_SCHEMA",
                    "TRIGGER_NAME",
                    "EVENT_MANIPULATION",
                    "EVENT_OBJECT_TABLE",
                    "ACTION_TIMING",
                ]
            }
            "ROUTINES" => {
                for (name, _) in self.routines.iter() {
                    rows.push(vec![
                        Text(schema::parts(name).0.into()),
                        Text(schema::parts(name).1.into()),
                        Text("FUNCTION".into()),
                    ]);
                }
                for (name, _) in self.procedures.iter() {
                    rows.push(vec![
                        Text(schema::parts(name).0.into()),
                        Text(schema::parts(name).1.into()),
                        Text("PROCEDURE".into()),
                    ]);
                }
                &["ROUTINE_SCHEMA", "ROUTINE_NAME", "ROUTINE_TYPE"]
            }
            "VIEWS" => {
                for (name, q) in self.views.iter() {
                    rows.push(vec![
                        Text(schema::parts(name).0.into()),
                        Text(schema::parts(name).1.into()),
                        Text(q.to_string()),
                    ]);
                }
                &["TABLE_SCHEMA", "TABLE_NAME", "VIEW_DEFINITION"]
            }
            "TABLES" => {
                for (name, _) in self.views.iter() {
                    rows.push(vec![
                        Text(schema::parts(name).0.into()),
                        Text(schema::parts(name).1.into()),
                        Text("VIEW".into()),
                        Null,
                        Null,
                        Text("VIEW".into()),
                    ]);
                }
                for (key_name, t) in self.permanent() {
                    let (db_name, local) = schema::parts(key_name);
                    let name = &local.to_string();
                    let engine = match t.engine().as_str() {
                        "MYISAM" => "MyISAM",
                        "MEMORY" => "MEMORY",
                        _ => "InnoDB",
                    };
                    rows.push(vec![
                        Text(db_name.into()),
                        Text(name.clone()),
                        Text("BASE TABLE".into()),
                        Text(engine.into()),
                        Num(t.rows.size() as i64),
                        Text(match &t.ddl().comment {
                            Some(
                                CommentDef::WithEq(s)
                                | CommentDef::WithoutEq(s)
                                | CommentDef::AfterColumnDefsWithoutEq(s),
                            ) => s.clone(),
                            None => String::new(),
                        }),
                    ]);
                }
                &[
                    "TABLE_SCHEMA",
                    "TABLE_NAME",
                    "TABLE_TYPE",
                    "ENGINE",
                    "TABLE_ROWS",
                    "TABLE_COMMENT",
                ]
            }
            "PARTITIONS" => {
                for (key_name, t) in self.permanent() {
                    let (db_name, local) = schema::parts(key_name);
                    let name = &local.to_string();
                    t.partition_rows(db_name, name, &mut rows);
                }
                &[
                    "TABLE_SCHEMA",
                    "TABLE_NAME",
                    "PARTITION_NAME",
                    "SUBPARTITION_NAME",
                    "PARTITION_METHOD",
                    "SUBPARTITION_METHOD",
                    "PARTITION_DESCRIPTION",
                    "PARTITION_ORDINAL_POSITION",
                    "SUBPARTITION_ORDINAL_POSITION",
                ]
            }
            "COLUMNS" => {
                for (key_name, t) in self.permanent() {
                    let (db_name, local) = schema::parts(key_name);
                    let name = &local.to_string();
                    for (i, c) in t.columns.iter().enumerate() {
                        let ty = c.kind.to_string();
                        let simple = ty.split(['(', ' ']).next().unwrap().to_ascii_lowercase();
                        let (digits, scale) = match c.kind {
                            DataType::Decimal(spec) => {
                                let (p, s) = precision(spec)?;
                                (Num(p.into()), Num(s.into()))
                            }
                            DataType::Int(_)
                            | DataType::Integer(_)
                            | DataType::UnsignedInt(_)
                            | DataType::UnsignedInteger(_) => (Num(10), Num(0)),
                            DataType::BigInt(_) => (Num(19), Num(0)),
                            DataType::UnsignedBigInt(_) => (Num(20), Num(0)),
                            DataType::SmallInt(_) | DataType::UnsignedSmallInt(_) => {
                                (Num(5), Num(0))
                            }
                            DataType::MediumInt(_) => (Num(7), Num(0)),
                            DataType::UnsignedMediumInt(_) => (Num(8), Num(0)),
                            DataType::Double | DataType::DoublePrecision => (Num(22), Null),
                            DataType::Float(_) => (Num(12), Null),
                            DataType::UnsignedTinyInt(_) => (Num(3), Num(0)),
                            DataType::TinyInt(_) | DataType::Boolean | DataType::Bool => {
                                (Num(3), Num(0))
                            }
                            _ => (Null, Null),
                        };
                        let nullable = if c.required { "NO" } else { "YES" };
                        rows.push(vec![
                            Text(db_name.into()),
                            Text(name.clone()),
                            Text(c.name.clone()),
                            Num((i + 1) as i64),
                            Text(simple),
                            Text(ty.to_ascii_lowercase()),
                            Text(nullable.into()),
                            t.column_default(i),
                            digits,
                            scale,
                            Text(t.key_flag(i).into()),
                            Text(t.extra(i).into()),
                            if matches!(
                                c.kind,
                                DataType::Varchar(_)
                                    | DataType::Char(_)
                                    | DataType::Text
                                    | DataType::TinyText
                                    | DataType::MediumText
                                    | DataType::LongText
                                    | DataType::Enum(..)
                                    | DataType::Set(_)
                            ) {
                                Text(c.collation.clone())
                            } else {
                                Null
                            },
                        ]);
                    }
                }
                &[
                    "TABLE_SCHEMA",
                    "TABLE_NAME",
                    "COLUMN_NAME",
                    "ORDINAL_POSITION",
                    "DATA_TYPE",
                    "COLUMN_TYPE",
                    "IS_NULLABLE",
                    "COLUMN_DEFAULT",
                    "NUMERIC_PRECISION",
                    "NUMERIC_SCALE",
                    "COLUMN_KEY",
                    "EXTRA",
                    "COLLATION_NAME",
                ]
            }
            "KEY_COLUMN_USAGE" => {
                for (key_name, t) in self.permanent() {
                    let (db_name, local) = schema::parts(key_name);
                    let name = &local.to_string();
                    for (key, idx) in &t.indexes {
                        if !idx.unique {
                            continue;
                        }
                        for (j, i) in idx.fields.iter().enumerate() {
                            rows.push(vec![
                                Text(db_name.into()),
                                Text(db_name.into()),
                                Text(name.clone()),
                                Text(if key == "primary" {
                                    "PRIMARY".into()
                                } else {
                                    key.clone()
                                }),
                                Text(t.columns[*i].name.clone()),
                                Num((j + 1) as i64),
                                Null,
                                Null,
                                Null,
                            ]);
                        }
                    }
                    for (number, k) in t
                        .ddl()
                        .constraints
                        .iter()
                        .filter(|k| matches!(k, TableConstraint::ForeignKey { .. }))
                        .enumerate()
                    {
                        if let TableConstraint::ForeignKey {
                            name: label,
                            columns,
                            foreign_table,
                            referred_columns,
                            ..
                        } = k
                        {
                            let label = label.as_ref().map_or_else(
                                || format!("{}_ibfk_{}", name, number + 1),
                                |n| n.value.clone(),
                            );
                            for (j, (c, target)) in columns.iter().zip(referred_columns).enumerate()
                            {
                                rows.push(vec![
                                    Text(db_name.into()),
                                    Text(db_name.into()),
                                    Text(name.clone()),
                                    Text(label.clone()),
                                    Text(c.value.clone()),
                                    Num((j + 1) as i64),
                                    Text(if foreign_table.0.len() == 2 {
                                        foreign_table.0[0].value.clone()
                                    } else {
                                        db_name.into()
                                    }),
                                    Text(table_name(foreign_table)?.value.clone()),
                                    Text(target.value.clone()),
                                ]);
                            }
                        }
                    }
                }
                &[
                    "CONSTRAINT_SCHEMA",
                    "TABLE_SCHEMA",
                    "TABLE_NAME",
                    "CONSTRAINT_NAME",
                    "COLUMN_NAME",
                    "ORDINAL_POSITION",
                    "REFERENCED_TABLE_SCHEMA",
                    "REFERENCED_TABLE_NAME",
                    "REFERENCED_COLUMN_NAME",
                ]
            }
            "TABLE_CONSTRAINTS" => {
                for (key_name, t) in self.permanent() {
                    let (db_name, local) = schema::parts(key_name);
                    let name = &local.to_string();
                    let mut emit = |key: String, kind: &str| {
                        rows.push(vec![
                            Text(db_name.into()),
                            Text(db_name.into()),
                            Text(name.clone()),
                            Text(key),
                            Text(kind.into()),
                        ])
                    };
                    for (key, idx) in &t.indexes {
                        if key == "primary" {
                            emit("PRIMARY".into(), "PRIMARY KEY");
                        } else if idx.unique {
                            emit(key.clone(), "UNIQUE");
                        }
                    }
                    let mut checks = 0;
                    let mut foreign = 0;
                    for k in &t.ddl().constraints {
                        match k {
                            TableConstraint::Check { name: n, .. } => {
                                checks += 1;
                                emit(
                                    n.as_ref().map_or_else(
                                        || format!("{name}_chk_{checks}"),
                                        |v| v.value.clone(),
                                    ),
                                    "CHECK",
                                );
                            }
                            TableConstraint::ForeignKey { name: n, .. }
                                if t.engine() == "INNODB" =>
                            {
                                foreign += 1;
                                emit(
                                    n.as_ref().map_or_else(
                                        || format!("{name}_ibfk_{foreign}"),
                                        |v| v.value.clone(),
                                    ),
                                    "FOREIGN KEY",
                                );
                            }
                            _ => {}
                        }
                    }
                    for col in &t.ddl().columns {
                        for opt in &col.options {
                            match opt.option {
                                ColumnOption::Check(_) => {
                                    checks += 1;
                                    emit(
                                        opt.name.as_ref().map_or_else(
                                            || format!("{name}_chk_{checks}"),
                                            |n| n.value.clone(),
                                        ),
                                        "CHECK",
                                    );
                                }
                                ColumnOption::ForeignKey { .. } if t.engine() == "INNODB" => {
                                    foreign += 1;
                                    emit(format!("{name}_ibfk_{foreign}"), "FOREIGN KEY");
                                }
                                _ => {}
                            }
                        }
                    }
                }
                &[
                    "CONSTRAINT_SCHEMA",
                    "TABLE_SCHEMA",
                    "TABLE_NAME",
                    "CONSTRAINT_NAME",
                    "CONSTRAINT_TYPE",
                ]
            }
            "STATISTICS" => {
                for (key_name, t) in self.permanent() {
                    let (db_name, local) = schema::parts(key_name);
                    let name = &local.to_string();
                    for (index, idx) in &t.indexes {
                        for (i, field) in idx.fields.iter().enumerate() {
                            let label = if index == "primary" { "PRIMARY" } else { index };
                            rows.push(vec![
                                Text(db_name.into()),
                                Text(name.clone()),
                                Text(label.into()),
                                Num((!idx.unique) as i64),
                                Num((i + 1) as i64),
                                Text(t.columns[*field].name.clone()),
                                idx.prefixes[i].map_or(Null, |n| Num(n as i64)),
                                Text(
                                    if t.spatial_keys.contains(index) {
                                        "SPATIAL"
                                    } else {
                                        "BTREE"
                                    }
                                    .into(),
                                ),
                            ]);
                        }
                    }
                }
                &[
                    "TABLE_SCHEMA",
                    "TABLE_NAME",
                    "INDEX_NAME",
                    "NON_UNIQUE",
                    "SEQ_IN_INDEX",
                    "COLUMN_NAME",
                    "SUB_PART",
                    "INDEX_TYPE",
                ]
            }
            _ => return Err("unsupported information_schema relation".into()),
        };
        Ok(Table::virtual_table(columns, rows))
    }
}

fn record(names: &[&str], values: Vec<Value>, arrays: bool) -> Value {
    if arrays {
        Value::Array(values)
    } else {
        Value::Object(names.iter().map(|s| s.to_string()).zip(values).collect())
    }
}
impl Table {
    pub(crate) fn show_indexes(&self, table: &str, arrays: bool) -> Value {
        let columns = [
            "Table",
            "Non_unique",
            "Key_name",
            "Seq_in_index",
            "Column_name",
            "Collation",
            "Cardinality",
            "Sub_part",
            "Packed",
            "Null",
            "Index_type",
            "Comment",
            "Index_comment",
            "Visible",
            "Expression",
        ];
        let mut rows = Vec::new();
        let mut indexes: Vec<_> = self.indexes.iter().collect();
        indexes.sort_by_key(|(name, idx)| (name.as_str() != "primary", !idx.unique));
        for (name, idx) in indexes {
            let label = if name == "primary" { "PRIMARY" } else { name };
            let spatial = self.spatial_keys.contains(name);
            for (i, &field) in idx.fields.iter().enumerate() {
                let c = &self.columns[field];
                rows.push(record(
                    &columns,
                    vec![
                        json!(table),
                        json!(u8::from(!idx.unique)),
                        json!(label),
                        json!(i + 1),
                        json!(c.name),
                        json!("A"),
                        json!(idx.entries.size()),
                        json!(idx.prefixes[i]),
                        Value::Null,
                        json!(if c.required { "" } else { "YES" }),
                        json!(if spatial { "SPATIAL" } else { "BTREE" }),
                        json!(""),
                        json!(""),
                        json!("YES"),
                        Value::Null,
                    ],
                    arrays,
                ));
            }
        }
        json!({"columns":columns,"rows":rows})
    }
    fn key_flag(&self, i: usize) -> &'static str {
        if self
            .indexes
            .get("primary")
            .is_some_and(|k| k.fields.contains(&i))
        {
            "PRI"
        } else if self.indexes.values().any(|k| k.unique && k.fields == [i]) {
            "UNI"
        } else if self.indexes.values().any(|k| k.fields.first() == Some(&i)) {
            "MUL"
        } else {
            ""
        }
    }
    fn extra(&self, i: usize) -> &'static str {
        if self.auto == Some(i) {
            "auto_increment"
        } else if self.rules.generated.contains_key(&i) {
            if self.ddl().columns[i].to_string().contains("STORED") {
                "STORED GENERATED"
            } else {
                "VIRTUAL GENERATED"
            }
        } else if self.rules.defaults.contains_key(&i) {
            "DEFAULT_GENERATED"
        } else {
            ""
        }
    }
    fn column_default(&self, i: usize) -> Cell {
        let v = self.columns[i].default.json();
        match v {
            Value::Null => Null,
            Value::String(t) => Text(t),
            v => Text(v.to_string()),
        }
    }
    pub(crate) fn describe(&self, arrays: bool, full: bool) -> Value {
        let mut columns = vec!["Field", "Type", "Null", "Key", "Default", "Extra"];
        if full {
            columns.insert(2, "Collation");
            columns.extend(["Privileges", "Comment"]);
        }
        let rows: Vec<_> = self
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let mut values = vec![
                    json!(c.name),
                    json!(c.kind.to_string().to_ascii_lowercase()),
                    json!(if c.required { "NO" } else { "YES" }),
                    json!(self.key_flag(i)),
                    self.column_default(i).json(),
                    json!(self.extra(i)),
                ];
                if full {
                    values.insert(
                        2,
                        match c.kind {
                            DataType::Char(_)
                            | DataType::Varchar(_)
                            | DataType::Text
                            | DataType::TinyText
                            | DataType::MediumText
                            | DataType::LongText
                            | DataType::Enum(..)
                            | DataType::Set(..) => json!(c.collation),
                            _ => Value::Null,
                        },
                    );
                    let comment = self.ddl().columns[i]
                        .options
                        .iter()
                        .find_map(|o| match &o.option {
                            ColumnOption::Comment(s) => Some(s.as_str()),
                            _ => None,
                        })
                        .unwrap_or("");
                    values.extend([json!("select,insert,update,references"), json!(comment)]);
                }
                record(&columns, values, arrays)
            })
            .collect();
        if full {
            json!({"columns":columns,"rows":rows})
        } else {
            json!({"rows":rows})
        }
    }
}
impl Database {
    pub(crate) fn variable(&self, key: &str) -> Option<Cell> {
        let name = key
            .rsplit('.')
            .next()?
            .trim_start_matches('@')
            .to_ascii_lowercase();
        if !key.to_ascii_lowercase().starts_with("@@global.") {
            if let Some(v) = self.session_settings.get(&name) {
                return Some(v.clone());
            }
        }
        if let Some(cell) = self.server.variable(&name) {
            return Some(cell);
        }
        if key.to_ascii_lowercase().starts_with("@@global.") {
            match name.as_str() {
                "transaction_isolation" => return Some(Text("REPEATABLE-READ".into())),
                "autocommit" => return Some(Num(1)),
                "time_zone" => return Some(Text("SYSTEM".into())),
                "sql_mode" => return Some(Text(diagnostics::DEFAULT_MODE.into())),
                "collation_connection" => return Some(Text(collation::DEFAULT.into())),
                _ => {}
            }
        }
        Some(match name.as_str() {
            "hostname" => Text("localhost".into()),
            "socket" => Text(self.socket.clone().unwrap_or_default()),
            "lower_case_table_names" => Num(0),
            "max_allowed_packet" => Num(67108864),
            "wait_timeout" => Num(28800),
            "version" => Text(self.version.release().into()),
            "transaction_isolation" => Text(
                if self.read_committed {
                    "READ-COMMITTED"
                } else {
                    "REPEATABLE-READ"
                }
                .into(),
            ),
            "autocommit" => Num(i64::from(self.autocommit())),
            "foreign_key_checks" | "unique_checks" => Num(1),
            "character_set_server"
            | "character_set_client"
            | "character_set_connection"
            | "character_set_results" => Text("utf8mb4".into()),
            "collation_connection" => Text(
                self.connection_collation
                    .unwrap_or(collation::DEFAULT)
                    .into(),
            ),
            "collation_server" => Text("utf8mb4_0900_ai_ci".into()),
            "sql_mode" => Text(
                self.mode
                    .as_deref()
                    .unwrap_or(diagnostics::DEFAULT_MODE)
                    .into(),
            ),
            "error_count" => Num(i64::from(self.has_error)),
            "warning_count" => Num(self.warning_count() as i64),
            "version_comment" => Text("MySQL Community Server - GPL".into()),
            "version_compile_machine" => Text("x86_64".into()),
            "version_compile_os" => Text("Linux".into()),
            "version_compile_zlib" => Text("1.3.2".into()),
            "version_with_update" if !matches!(self.version, Version::V267 | Version::V84) => {
                Text(format!("{}.0", self.version.release()))
            }
            "time_zone" => Text(self.zone.clone().unwrap_or_else(|| "SYSTEM".into())),
            _ => return None,
        })
    }
    pub(crate) fn show_variable(&self, key: &str, arrays: bool) -> Value {
        let mut rows = vec![];
        if let Some(v) = self.variable(key) {
            let value = match v {
                Num(1) => json!("ON"),
                _ => v.json(),
            };
            rows.push(record(
                &["Variable_name", "Value"],
                vec![json!(key.to_ascii_lowercase()), value],
                arrays,
            ));
        }
        json!({"rows":rows})
    }
}
