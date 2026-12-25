use super::*;

impl Table {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn definition_sql(&self) -> String {
        self.render_definition(false)
    }

    pub(crate) fn show_create_sql(&self) -> String {
        self.render_definition(true)
    }

    fn render_definition(&self, display: bool) -> String {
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
        if !self.options.disabled_checks.is_empty() {
            for column in &mut definition.columns {
                column.options.retain(|o| {
                    if let ColumnOption::Check(e) = &o.option {
                        definition.constraints.push(TableConstraint::Check {
                            name: o.name.clone(),
                            expr: Box::new(e.clone()),
                        });
                        return false;
                    }
                    true
                });
            }
        }
        if display {
            for ident in &mut definition.name.0 {
                ident.quote_style = Some('`');
            }
            for column in &mut definition.columns {
                column.name.quote_style = Some('`');
            }
            for key in &mut definition.constraints {
                match key {
                    TableConstraint::PrimaryKey { columns, .. }
                    | TableConstraint::Unique { columns, .. }
                    | TableConstraint::Index { columns, .. } => {
                        for column in columns {
                            column.quote_style = Some('`');
                        }
                    }
                    _ => {}
                }
            }
        }
        for (i, column) in definition.columns.iter_mut().enumerate() {
            if self.hidden(i) {
                column.options.push(ColumnOptionDef {
                    name: None,
                    option: ColumnOption::DialectSpecific(vec![
                        sqlparser::tokenizer::Token::make_keyword("INVISIBLE"),
                    ]),
                });
            }
        }
        let mut sql = definition.to_string();
        // Use AST boundaries so commas inside types and literals stay intact.
        if display {
            let mut fields = definition
                .columns
                .iter()
                .map(ToString::to_string)
                .chain(definition.constraints.iter().map(ToString::to_string))
                .collect::<Vec<_>>();
            let raw = format!("({})", fields.join(", "));
            // Reflection clients use the lowercase MySQL type name as a
            // lookup key. Preserve case in ENUM members and default strings.
            for (field, column) in fields.iter_mut().zip(&definition.columns) {
                let start = column.name.to_string().len() + 1;
                let ty = column.data_type.to_string();
                let word = ty.split(['(', ' ']).next().unwrap_or_default();
                let name = match word {
                    "INTEGER" => "int".to_owned(),
                    _ => word.to_ascii_lowercase(),
                };
                if field.get(start..).is_some_and(|s| s.starts_with(word)) {
                    field.replace_range(start..start + word.len(), &name);
                }
            }
            let lines = format!("(\n  {}\n)", fields.join(",\n  "));
            sql = sql.replacen(&raw, &lines, 1);
        }
        if !self.options.prefixes.is_empty()
            || !self.options.hidden_indexes.is_empty()
            || !self.options.disabled_checks.is_empty()
        {
            // sqlparser has no visibility flag on ordinary index constraints.
            // Replace the serialized constraint list as a unit, so identical
            // text inside a column's default string is left untouched.
            let separator = if display { ",\n  " } else { ", " };
            let raw = definition
                .constraints
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(separator);
            let rendered = definition
                .constraints
                .iter()
                .map(|key| {
                    let mut s = key.to_string();
                    if let TableConstraint::Check { name: Some(n), .. } = key {
                        if self
                            .options
                            .disabled_checks
                            .contains(&n.value.to_ascii_lowercase())
                        {
                            s.push_str(" NOT ENFORCED");
                        }
                    }
                    if let TableConstraint::Index { columns, .. }
                    | TableConstraint::Unique { columns, .. }
                    | TableConstraint::PrimaryKey { columns, .. } = key
                    {
                        let name = index_ddl::name_of(key).unwrap_or_else(|| "primary".into());
                        let raw = columns
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ");
                        let parts = columns
                            .iter()
                            .map(|col| {
                                match self
                                    .options
                                    .prefixes
                                    .get(&(name.clone(), col.value.to_ascii_lowercase()))
                                {
                                    Some(len) => format!("{col}({len})"),
                                    None => col.to_string(),
                                }
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        if raw != parts {
                            s = s.replacen(&format!("({raw})"), &format!("({parts})"), 1);
                        }
                    }
                    if index_ddl::name_of(key)
                        .is_some_and(|n| self.options.hidden_indexes.contains(&n))
                    {
                        s.push_str(" INVISIBLE");
                    }
                    s
                })
                .collect::<Vec<_>>()
                .join(separator);
            if let Some(start) = sql.rfind(&raw) {
                sql.replace_range(start..start + raw.len(), &rendered);
            }
        }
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
        self.record_index(name, fields, unique)
    }

    // An implicit foreign key index is recreated by replaying the original
    // CREATE statement, even when it contains extended index syntax.
    pub(super) fn record_index(
        &mut self,
        name: String,
        fields: Vec<usize>,
        unique: bool,
    ) -> Result<()> {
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
    // Resolve declarations without evaluating view bodies or stored functions.
    pub(crate) fn view_columns(&self, key: &str) -> Option<Table> {
        self.project_view(key, &mut std::collections::BTreeMap::new(), 0)
    }

    fn project_view(
        &self,
        key: &str,
        cache: &mut std::collections::BTreeMap<String, Option<Table>>,
        depth: usize,
    ) -> Option<Table> {
        if let Some(entry) = cache.get(key) {
            return entry.clone();
        }
        let view = self.views.get(key)?;
        if depth >= 64 || view.query.with.is_some() {
            return None;
        }
        // Mark in-progress entries to break cycles and reuse completed subviews.
        cache.insert(key.to_owned(), None);
        let SetExpr::Select(select) = view.query.body.as_ref() else {
            return None;
        };
        let mut scope = expr::Scope::new();
        let mut fields = vec![];
        let mut hidden = vec![];
        let mut order = vec![];
        for (factor, op) in select.from.iter().flat_map(|from| {
            std::iter::once((&from.relation, None)).chain(
                from.joins
                    .iter()
                    .map(|j| (&j.relation, Some(&j.join_operator))),
            )
        }) {
            let TableFactor::Table { name, alias, .. } = factor else {
                return None;
            };
            let (db, table) = match name.0.as_slice() {
                [t] => (schema::parts(key).0, t),
                [d, t] => (d.value.as_str(), t),
                _ => return None,
            };
            let source = schema::key(db, &table.value);
            if self.temporary.contains(&source) {
                return None;
            }
            let nested;
            let base = if let Some(t) = self.tables.get(&source) {
                t
            } else {
                nested = self.project_view(&source, cache, depth + 1)?;
                &nested
            };
            let owner = alias
                .as_ref()
                .map_or(source.as_str(), |a| a.name.value.as_str());
            let start = scope.len();
            scope.extend(base.scope(owner));
            for (i, mut field) in base.columns.iter().cloned().enumerate() {
                if matches!(op, Some(JoinOperator::LeftOuter(_))) {
                    field.required = false;
                }
                fields.push(field);
                hidden.push(base.hidden(i));
            }
            if let Some(
                JoinOperator::Inner(JoinConstraint::Using(names))
                | JoinOperator::LeftOuter(JoinConstraint::Using(names)),
            ) = op
            {
                query::using_keys(&mut scope, start, names, &mut order).ok()?;
            }
        }
        order.extend(order.len()..scope.len());
        let lookup = |e: &Expr| fields.get(col(&scope, e).ok()?);
        let mut output = Table::default();
        for item in &select.projection {
            let (expr, label) = match item {
                SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..) => {
                    let owner = if let SelectItem::QualifiedWildcard(n, _) = item {
                        Some(n)
                    } else {
                        None
                    };
                    for (offset, &sorted) in order.iter().enumerate() {
                        let i = if owner.is_some() { offset } else { sorted };
                        if !hidden[i] && query::wildcard_matches(owner, &scope[i].0) {
                            output.columns.push(fields[i].clone());
                        }
                    }
                    continue;
                }
                SelectItem::ExprWithAlias { expr, alias } => (expr, Some(&alias.value)),
                SelectItem::UnnamedExpr(expr) => (expr, None),
            };
            let mut column = if let Some(field) = lookup(expr) {
                field.clone()
            } else {
                let signed_difference = self
                    .mode
                    .as_deref()
                    .is_some_and(|m| m.split(',').any(|s| s == "NO_UNSIGNED_SUBTRACTION"));
                let field = numeric::numeric_field(expr, &lookup, signed_difference)?;
                let kind = if field.decimal {
                    DataType::Decimal(ExactNumberInfo::PrecisionAndScale(
                        field.precision.into(),
                        field.scale.into(),
                    ))
                } else if field.unsigned {
                    DataType::UnsignedBigInt(None)
                } else {
                    DataType::BigInt(None)
                };
                Column {
                    name: expr.to_string(),
                    kind,
                    required: field.required,
                    collation: String::new(),
                    default: Null,
                }
            };
            if let Some(label) = label {
                column.name.clone_from(label);
            }
            output.columns.push(column);
        }
        cache.insert(key.to_owned(), Some(output.clone()));
        Some(output)
    }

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
                rows.push(vec![
                    Text("information_schema".into()),
                    Text("utf8mb3".into()),
                    Text("utf8mb3_general_ci".into()),
                ]);
                rows.push({
                    let (charset, collate) = self.schema_defaults("ddl_test");
                    vec![Text("ddl_test".into()), Text(charset), Text(collate)]
                });
                rows.extend(self.schemas.iter().map(|n| {
                    let (charset, collate) = self.schema_defaults(n);
                    vec![Text(n.clone()), Text(charset), Text(collate)]
                }));
                &[
                    "SCHEMA_NAME",
                    "DEFAULT_CHARACTER_SET_NAME",
                    "DEFAULT_COLLATION_NAME",
                ]
            }
            "EVENTS" => {
                rows = self.event_rows();
                events::COLUMNS
            }
            "TRIGGERS" => {
                for (name, t) in self.triggers.iter() {
                    if !self.server.can_trigger(&t.table) {
                        continue;
                    }
                    let (user, host) = t.definer.as_ref().unwrap();
                    rows.push(vec![
                        Text(schema::parts(name).0.into()),
                        Text(schema::parts(name).1.into()),
                        Text(t.event.clone()),
                        Text(schema::parts(&t.table).1.into()),
                        Text(if t.before { "BEFORE" } else { "AFTER" }.into()),
                        Num(t.order as i64),
                        Text(schema::parts(&t.table).0.into()),
                        Text("ROW".into()),
                        Text(format!("{user}@{host}")),
                        Text(
                            t.mode
                                .as_deref()
                                .unwrap_or(diagnostics::DEFAULT_MODE)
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
                    "ACTION_ORDER",
                    "EVENT_OBJECT_SCHEMA",
                    "ACTION_ORIENTATION",
                    "DEFINER",
                    "SQL_MODE",
                ]
            }
            "ROUTINES" => {
                let functions = self
                    .routines
                    .iter()
                    .map(|(name, (_, _, security))| (name, "FUNCTION", security));
                let procedures = self
                    .procedures
                    .iter()
                    .map(|(name, p)| (name, "PROCEDURE", &p.security));
                for (name, kind, security) in functions.chain(procedures) {
                    let account = security.definer.as_ref().unwrap();
                    if !self.server.can_view_routine(kind, name)
                        && self.server.principal() != *account
                    {
                        continue;
                    }
                    rows.push(vec![
                        Text(schema::parts(name).0.into()),
                        Text(schema::parts(name).1.into()),
                        Text(kind.into()),
                        Text(
                            if security.invoker {
                                "INVOKER"
                            } else {
                                "DEFINER"
                            }
                            .into(),
                        ),
                        Text(format!("{}@{}", account.0, account.1)),
                        Text(
                            security
                                .mode
                                .as_deref()
                                .unwrap_or(diagnostics::DEFAULT_MODE)
                                .into(),
                        ),
                        Text(security.comment.clone()),
                        Text(security.access.into()),
                        Text(if security.deterministic { "YES" } else { "NO" }.into()),
                        Text("SQL".into()),
                        Text("SQL".into()),
                    ]);
                }
                &[
                    "ROUTINE_SCHEMA",
                    "ROUTINE_NAME",
                    "ROUTINE_TYPE",
                    "SECURITY_TYPE",
                    "DEFINER",
                    "SQL_MODE",
                    "ROUTINE_COMMENT",
                    "SQL_DATA_ACCESS",
                    "IS_DETERMINISTIC",
                    "EXTERNAL_LANGUAGE",
                    "ROUTINE_BODY",
                ]
            }
            "VIEWS" => {
                for (name, view) in self.views.iter() {
                    let Some(definition) =
                        self.server
                            .view_metadata(name, view, self.has_column_grants(name))
                    else {
                        continue;
                    };
                    rows.push(vec![
                        Text(schema::parts(name).0.into()),
                        Text(schema::parts(name).1.into()),
                        Text(definition),
                        Text(format!("{}@{}", view.definer.0, view.definer.1)),
                        Text(if view.invoker { "INVOKER" } else { "DEFINER" }.into()),
                        Text(view.check.label().into()),
                        Text(
                            if self.updatable_view(&view.query, schema::parts(name).0) {
                                "YES"
                            } else {
                                "NO"
                            }
                            .into(),
                        ),
                    ]);
                }
                &[
                    "TABLE_SCHEMA",
                    "TABLE_NAME",
                    "VIEW_DEFINITION",
                    "DEFINER",
                    "SECURITY_TYPE",
                    "CHECK_OPTION",
                    "IS_UPDATABLE",
                ]
            }
            name @ ("CHARACTER_SETS" | "COLLATIONS" | "COLLATION_CHARACTER_SET_APPLICABILITY") => {
                // Generated by differential/export-charsets.mjs. Discovery covers
                // more collations than the comparison engine can execute.
                let data = if name == "CHARACTER_SETS" {
                    include_str!("catalog/character_sets.tsv")
                } else {
                    include_str!("catalog/collations.tsv")
                };
                let mut lines = data.lines();
                let mut fields: Vec<_> = lines.next().unwrap().split('\t').collect();
                if name == "COLLATION_CHARACTER_SET_APPLICABILITY" {
                    fields.truncate(2);
                }
                for line in lines {
                    rows.push(
                        fields
                            .iter()
                            .zip(line.split('\t'))
                            .map(|(field, value)| match *field {
                                "ID" | "MAXLEN" | "SORTLEN" => Num(value.parse().unwrap()),
                                _ => Text(value.into()).with_mode("utf8mb3_general_ci"),
                            })
                            .collect(),
                    );
                }
                return Ok(Table::virtual_table(&fields, rows));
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
                        Null,
                        Null,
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
                        Text(
                            match t.options.row_format.as_deref() {
                                Some("COMPRESSED") => "Compressed",
                                Some("REDUNDANT") => "Redundant",
                                Some("COMPACT") => "Compact",
                                _ => "Dynamic",
                            }
                            .into(),
                        ),
                        Text(t.ddl().collation.clone().unwrap_or_else(|| {
                            match t
                                .ddl()
                                .default_charset
                                .as_deref()
                                .map(str::to_ascii_lowercase)
                                .as_deref()
                            {
                                Some("latin1") => "latin1_swedish_ci",
                                Some("ascii") => "ascii_general_ci",
                                Some("utf8" | "utf8mb3") => "utf8mb3_general_ci",
                                _ => collation::DEFAULT,
                            }
                            .into()
                        })),
                    ]);
                }
                &[
                    "TABLE_SCHEMA",
                    "TABLE_NAME",
                    "TABLE_TYPE",
                    "ENGINE",
                    "TABLE_ROWS",
                    "TABLE_COMMENT",
                    "ROW_FORMAT",
                    "TABLE_COLLATION",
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
                use std::borrow::Cow;
                let tables = self.permanent().map(|(k, t)| (k, Cow::Borrowed(t)));
                let views = self
                    .views
                    .iter()
                    .filter_map(|(k, _)| self.view_columns(k).map(|t| (k, Cow::Owned(t))));
                for (key_name, t) in tables.chain(views) {
                    let (db_name, local) = schema::parts(key_name);
                    let visible = self.visible_columns(db_name, local);
                    let name = &local.to_string();
                    for (i, c) in t.columns.iter().enumerate() {
                        if visible
                            .as_ref()
                            .is_some_and(|names| !names.contains(&c.name.to_ascii_lowercase()))
                        {
                            continue;
                        }
                        let charset = c.collation.split('_').next().unwrap_or("utf8mb4");
                        let bytes = match charset {
                            "latin1" | "ascii" => 1,
                            "utf8" | "utf8mb3" => 3,
                            _ => 4,
                        };
                        let lengths = match c.kind {
                            DataType::Char(Some(CharacterLength::IntegerLength {
                                length, ..
                            }))
                            | DataType::Varchar(Some(CharacterLength::IntegerLength {
                                length,
                                ..
                            })) => Some((length, length * bytes)),
                            DataType::Char(None) => Some((1, bytes)),
                            DataType::TinyText => Some((255, 255)),
                            DataType::Text => Some((65535, 65535)),
                            DataType::MediumText => Some((16777215, 16777215)),
                            DataType::LongText => Some((4294967295, 4294967295)),
                            _ => binary::width(&c.kind).map(|size| (size, size)),
                        };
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
                            Text(t.extra(i)),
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
                            lengths.map_or(Null, |(n, _)| Num(n as i64)),
                            lengths.map_or(Null, |(_, n)| Num(n as i64)),
                            Text(t.column_comment(i).into()),
                            match c.kind {
                                DataType::Time(p, _)
                                | DataType::Datetime(p)
                                | DataType::Timestamp(p, _) => Num(p.unwrap_or(0) as i64),
                                _ => Null,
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
                    "CHARACTER_MAXIMUM_LENGTH",
                    "CHARACTER_OCTET_LENGTH",
                    "COLUMN_COMMENT",
                    "DATETIME_PRECISION",
                ]
            }
            "REFERENTIAL_CONSTRAINTS" | "KEY_COLUMN_USAGE" => {
                let usage = kind.eq_ignore_ascii_case("KEY_COLUMN_USAGE");
                for (key, t) in self.permanent() {
                    let (db, table) = schema::parts(key);
                    let identity =
                        |label: &str| vec![Text("def".into()), Text(db.into()), Text(label.into())];
                    let column = |label: &str, i: usize, field: usize| {
                        let mut row = identity(label);
                        row.extend([
                            Text("def".into()),
                            Text(db.into()),
                            Text(table.into()),
                            Text(t.columns[field].name.clone()),
                            Num((i + 1) as i64),
                        ]);
                        row
                    };
                    if usage {
                        for idx in t.indexes.values().filter(|idx| idx.unique) {
                            for (i, &field) in idx.fields.iter().enumerate() {
                                let mut row = column(&idx.label, i, field);
                                row.extend([Null, Null, Null, Null]);
                                rows.push(row);
                            }
                        }
                    }
                    if t.engine() != "INNODB" {
                        continue;
                    }
                    for fk in &t.ddl().constraints {
                        let TableConstraint::ForeignKey {
                            name: Some(n),
                            columns,
                            foreign_table,
                            referred_columns,
                            on_update,
                            on_delete,
                            ..
                        } = fk
                        else {
                            continue;
                        };
                        let parent_key = schema::parent(db, foreign_table)?;
                        let (owner, parent_name) = schema::parts(&parent_key);
                        // A dump can define the child before the parent.
                        let parent = self.tables.get(&parent_key);
                        if usage {
                            for (i, (field, target)) in t
                                .fields(columns)?
                                .into_iter()
                                .zip(referred_columns)
                                .enumerate()
                            {
                                let mut row = column(&n.value, i, field);
                                row.extend([
                                    Num((i + 1) as i64),
                                    Text(owner.into()),
                                    Text(parent_name.into()),
                                    Text(
                                        parent
                                            .and_then(|p| {
                                                p.fields(std::slice::from_ref(target))
                                                    .ok()
                                                    .map(|f| p.columns[f[0]].name.clone())
                                            })
                                            .unwrap_or_else(|| target.value.clone()),
                                    ),
                                ]);
                                rows.push(row);
                            }
                        } else {
                            let mut row = identity(&n.value);
                            let action = |a: Option<ReferentialAction>| {
                                Text(a.unwrap_or(ReferentialAction::NoAction).to_string())
                            };
                            row.extend([
                                Text("def".into()),
                                Text(owner.into()),
                                parent
                                    .and_then(|p| p.parent_index(&p.fields(referred_columns).ok()?))
                                    .map_or(Null, |idx| Text(idx.label.clone())),
                                Text("NONE".into()),
                                action(*on_update),
                                action(*on_delete),
                                Text(table.into()),
                                Text(parent_name.into()),
                            ]);
                            rows.push(row);
                        }
                    }
                }
                if usage {
                    &[
                        "CONSTRAINT_CATALOG",
                        "CONSTRAINT_SCHEMA",
                        "CONSTRAINT_NAME",
                        "TABLE_CATALOG",
                        "TABLE_SCHEMA",
                        "TABLE_NAME",
                        "COLUMN_NAME",
                        "ORDINAL_POSITION",
                        "POSITION_IN_UNIQUE_CONSTRAINT",
                        "REFERENCED_TABLE_SCHEMA",
                        "REFERENCED_TABLE_NAME",
                        "REFERENCED_COLUMN_NAME",
                    ]
                } else {
                    &[
                        "CONSTRAINT_CATALOG",
                        "CONSTRAINT_SCHEMA",
                        "CONSTRAINT_NAME",
                        "UNIQUE_CONSTRAINT_CATALOG",
                        "UNIQUE_CONSTRAINT_SCHEMA",
                        "UNIQUE_CONSTRAINT_NAME",
                        "MATCH_OPTION",
                        "UPDATE_RULE",
                        "DELETE_RULE",
                        "TABLE_NAME",
                        "REFERENCED_TABLE_NAME",
                    ]
                }
            }
            "CHECK_CONSTRAINTS" => {
                for (name, t) in self.permanent() {
                    for (n, expr) in constraints::checks(t.ddl()) {
                        let mut clause = expr.clone();
                        let _ = visit_expressions_mut(&mut clause, |e| {
                            if let Expr::Identifier(id) = e {
                                id.quote_style = Some('`');
                            }
                            std::ops::ControlFlow::<()>::Continue(())
                        });
                        let text = if matches!(clause, Expr::BinaryOp { .. }) {
                            format!("({clause})")
                        } else {
                            clause.to_string()
                        };
                        rows.push(vec![
                            Text("def".into()),
                            Text(schema::parts(name).0.into()),
                            Text(n.value.clone()),
                            Text(text),
                        ]);
                    }
                }
                &[
                    "CONSTRAINT_CATALOG",
                    "CONSTRAINT_SCHEMA",
                    "CONSTRAINT_NAME",
                    "CHECK_CLAUSE",
                ]
            }
            "TABLE_CONSTRAINTS" => {
                for (key_name, t) in self.permanent() {
                    let (db_name, local) = schema::parts(key_name);
                    let name = &local.to_string();
                    let mut emit = |key: String, kind: &str| {
                        let enabled = kind != "CHECK"
                            || !t
                                .options
                                .disabled_checks
                                .contains(&key.to_ascii_lowercase());
                        rows.push(vec![
                            Text(db_name.into()),
                            Text(db_name.into()),
                            Text(name.clone()),
                            Text(key),
                            Text(kind.into()),
                            Text(if enabled { "YES" } else { "NO" }.into()),
                        ])
                    };
                    for (key, idx) in &t.indexes {
                        if key == "primary" {
                            emit("PRIMARY".into(), "PRIMARY KEY");
                        } else if idx.unique {
                            emit(idx.label.clone(), "UNIQUE");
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
                    "ENFORCED",
                ]
            }
            "STATISTICS" => {
                for (key_name, t) in self.permanent() {
                    let (db_name, local) = schema::parts(key_name);
                    let name = &local.to_string();
                    for (index, idx) in &t.indexes {
                        for (i, field) in idx.fields.iter().enumerate() {
                            let label = idx.label.as_str();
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
                                Text(t.visibility(index).into()),
                                Text("A".into()),
                                Num(idx.cardinality(i) as i64),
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
                    "IS_VISIBLE",
                    "COLLATION",
                    "CARDINALITY",
                ]
            }
            _ => return Err("unsupported information_schema relation".into()),
        };
        // Metadata identifiers use different collations. Schema and table
        // names remain binary on case-sensitive installations.
        for (i, column) in columns.iter().enumerate() {
            let mode = match *column {
                "ROUTINE_NAME"
                | "EVENT_NAME"
                | "TRIGGER_NAME"
                | "COLLATION_NAME"
                | "TABLE_COLLATION"
                | "DEFAULT_COLLATION_NAME"
                | "DEFAULT_CHARACTER_SET_NAME" => "utf8mb3_general_ci",
                "INDEX_NAME"
                | "CONSTRAINT_NAME"
                | "UNIQUE_CONSTRAINT_NAME"
                | "COLUMN_NAME"
                | "REFERENCED_COLUMN_NAME" => "utf8mb3_tolower_ci",
                _ => continue,
            };
            for row in &mut rows {
                row[i] = row[i].with_mode(mode);
            }
        }
        let mut table = Table::virtual_table(columns, rows);
        if kind.eq_ignore_ascii_case("columns") {
            for column in &mut table.columns {
                if matches!(
                    column.name.as_str(),
                    "COLUMN_DEFAULT" | "COLUMN_TYPE" | "COLUMN_COMMENT" | "DATA_TYPE"
                ) {
                    column.collation = "utf8mb3_bin".into();
                }
            }
        }
        if kind.eq_ignore_ascii_case("triggers") {
            for column in &mut table.columns {
                let labels: &[&str] = match column.name.as_str() {
                    "ACTION_TIMING" => &["BEFORE", "AFTER"],
                    "EVENT_MANIPULATION" => &["INSERT", "UPDATE", "DELETE"],
                    _ => continue,
                };
                column.kind = DataType::Enum(
                    labels
                        .iter()
                        .map(|s| EnumMember::Name((*s).into()))
                        .collect(),
                    None,
                );
            }
        }
        Ok(table)
    }
}

fn record(names: &[&str], values: Vec<Value>, arrays: bool) -> Value {
    if arrays {
        Value::Array(values)
    } else {
        Value::Object(names.iter().map(|s| s.to_string()).zip(values).collect())
    }
}
impl Index {
    // Index keys are ordered, so each distinct prefix starts a contiguous run.
    fn cardinality(&self, field: usize) -> usize {
        if field + 1 == self.fields.len() {
            return self.entries.size();
        }
        let mut last = None;
        let mut distinct = 0;
        for key in self.entries.keys() {
            let prefix = &key[..=field];
            if last != Some(prefix) {
                distinct += 1;
                last = Some(prefix);
            }
        }
        distinct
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
            let label = idx.label.as_str();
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
                        json!(idx.cardinality(i)),
                        json!(idx.prefixes[i]),
                        Value::Null,
                        json!(if c.required { "" } else { "YES" }),
                        json!(if spatial { "SPATIAL" } else { "BTREE" }),
                        json!(""),
                        json!(""),
                        json!(self.visibility(name)),
                        Value::Null,
                    ],
                    arrays,
                ));
            }
        }
        json!({"columns":columns,"rows":rows})
    }
    pub(super) fn key_flag(&self, i: usize) -> &'static str {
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
    fn extra(&self, i: usize) -> String {
        let mut extra = self.column_attributes(i);
        if self.hidden(i) {
            if !extra.is_empty() {
                extra.push(' ');
            }
            extra.push_str("INVISIBLE");
        }
        extra
    }
    fn column_attributes(&self, i: usize) -> String {
        if self.auto == Some(i) {
            "auto_increment"
        } else if self.rules.generated.contains_key(&i) {
            if self.ddl().columns[i].to_string().contains("STORED") {
                "STORED GENERATED"
            } else {
                "VIRTUAL GENERATED"
            }
        } else if let Some(Term::Clock(_, precision)) = self.rules.updates.get(&i) {
            let prefix = if self.rules.defaults.contains_key(&i) {
                "DEFAULT_GENERATED "
            } else {
                ""
            };
            let mut extra = format!("{prefix}on update CURRENT_TIMESTAMP");
            if *precision > 0 {
                extra.push_str(&format!("({precision})"));
            }
            return extra;
        } else if self.rules.defaults.contains_key(&i) {
            "DEFAULT_GENERATED"
        } else {
            ""
        }
        .into()
    }
    fn column_comment(&self, i: usize) -> &str {
        self.definition
            .as_ref()
            .and_then(|d| d.columns.get(i))
            .and_then(|c| {
                c.options.iter().rev().find_map(|o| match &o.option {
                    ColumnOption::Comment(text) => Some(text.as_str()),
                    _ => None,
                })
            })
            .unwrap_or("")
    }
    fn column_default(&self, i: usize) -> Cell {
        if let Some(Term::Clock(name, p)) = self.rules.defaults.get(&i) {
            return Text(if *p == 0 {
                name.clone()
            } else {
                format!("{name}({p})")
            });
        }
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
                    let comment = self.column_comment(i);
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
    pub(crate) fn checked_variable(&self, key: &str) -> Result<Cell> {
        if let Some((scope, name)) = key.split_once('.') {
            if scope.eq_ignore_ascii_case("@@session") || scope.eq_ignore_ascii_case("@@local") {
                for variable in [
                    "default_password_lifetime",
                    "disconnect_on_expired_password",
                    "password_require_current",
                    "password_history",
                    "password_reuse_interval",
                ] {
                    if name.eq_ignore_ascii_case(variable) {
                        return Err(format!(
                            "1238 HY000 Variable '{variable}' is a GLOBAL variable"
                        ));
                    }
                }
            }
        }
        if key.eq_ignore_ascii_case("@@session.system_time_zone")
            || key.eq_ignore_ascii_case("@@local.system_time_zone")
        {
            return Err("1238 HY000 Variable 'system_time_zone' is a GLOBAL variable".into());
        }
        if key.eq_ignore_ascii_case("@@session.event_scheduler")
            || key.eq_ignore_ascii_case("@@local.event_scheduler")
        {
            return Err("1238 HY000 Variable 'event_scheduler' is a GLOBAL variable".into());
        }
        if key.eq_ignore_ascii_case("@@session.gtid_purged")
            || key.eq_ignore_ascii_case("@@local.gtid_purged")
        {
            return Err("1238 HY000 Variable 'gtid_purged' is a GLOBAL variable".into());
        }
        if key.eq_ignore_ascii_case("@@global.sql_log_bin") {
            return Err("1238 HY000 Variable 'sql_log_bin' is a SESSION variable".into());
        }
        if key.eq_ignore_ascii_case("@@global.gtid_next") {
            return Err("1238 HY000 Variable 'gtid_next' is a SESSION variable".into());
        }
        self.variable(key)
            .ok_or("1193 HY000 Unknown system variable".into())
    }
    pub(crate) fn variable(&self, key: &str) -> Option<Cell> {
        let name = key
            .rsplit('.')
            .next()?
            .trim_start_matches('@')
            .to_ascii_lowercase();
        if name == "time_zone" && !key.eq_ignore_ascii_case("@@global.time_zone") {
            return Some(Text(self.zone.clone().unwrap_or_else(|| "SYSTEM".into())));
        }
        if name == "gtid_owned" {
            return Some(Text(
                self.owned_gtids(key.eq_ignore_ascii_case("@@global.gtid_owned")),
            ));
        }
        if name == "foreign_key_checks" && !key.eq_ignore_ascii_case("@@global.foreign_key_checks")
        {
            return Some(Num((!self.foreign_checks_disabled).into()));
        }
        if name == "unique_checks" && !key.eq_ignore_ascii_case("@@global.unique_checks") {
            return Some(Num((!self.unique_checks_disabled).into()));
        }
        if name == "sql_log_bin" {
            return (!key.eq_ignore_ascii_case("@@global.sql_log_bin"))
                .then(|| Num(self.sql_log_bin().into()));
        }
        if name == "gtid_next" {
            if let Some(id) = &self.explicit {
                return (!key.eq_ignore_ascii_case("@@global.gtid_next")).then(|| Text(id.text()));
            }
            return (!key.eq_ignore_ascii_case("@@global.gtid_next")).then(|| {
                Text(
                    self.gtid_tag()
                        .map_or_else(|| "AUTOMATIC".into(), |tag| format!("AUTOMATIC:{tag}")),
                )
            });
        }
        if name == "innodb_lock_wait_timeout" && !key.to_ascii_lowercase().starts_with("@@global.")
        {
            return Some(Num(self.lock_wait_seconds().into()));
        }
        if name == "default_week_format" && !key.to_ascii_lowercase().starts_with("@@global.") {
            return Some(Num(self.week_format.into()));
        }
        if name == "max_execution_time" && !key.to_ascii_lowercase().starts_with("@@global.") {
            return Some(Num(self.max_execution_time.into()));
        }
        if name == "max_user_connections" && !key.to_ascii_lowercase().starts_with("@@global.") {
            if let Some(limit) = self.server.account_connection_limit() {
                return Some(Num(limit));
            }
        }
        if let Some(cell) = self.server.variable(&name) {
            return Some(cell);
        }
        if key.to_ascii_lowercase().starts_with("@@global.") {
            match name.as_str() {
                "transaction_read_only" => return Some(Num(0)),
                "transaction_isolation" => return Some(Text("REPEATABLE-READ".into())),
                "autocommit" => return Some(Num(1)),
                "sql_mode" => return Some(Text(diagnostics::DEFAULT_MODE.into())),
                "collation_connection" => return Some(Text(collation::DEFAULT.into())),
                _ => {}
            }
        }
        Some(match name.as_str() {
            "hostname" => Text("localhost".into()),
            "socket" => Text(self.socket.clone().unwrap_or_default()),
            "lower_case_table_names" => Num(0),
            "max_allowed_packet" => Num(functions::MAX_ALLOWED_PACKET as i64),
            "wait_timeout" | "interactive_timeout" => Num(28800),
            "auto_increment_increment" | "performance_schema" => Num(1),
            "init_connect" => Text(String::new()),
            "license" => Text("GPL".into()),
            "net_write_timeout" => Num(60),
            "version" => Text(self.version.release().into()),
            "transaction_read_only" => Num(self.transaction_read_only.into()),
            "transaction_isolation" => Text(self.default_isolation().to_string().replace(' ', "-")),
            "autocommit" => Num(i64::from(self.autocommit())),
            "character_set_results"
                if self.raw_results
                    && !key.eq_ignore_ascii_case("@@global.character_set_results") =>
            {
                Null
            }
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
            "system_time_zone" => Text("UTC".into()),
            _ => return None,
        })
    }
    pub(crate) fn show_variable(&self, key: &str, arrays: bool) -> Value {
        let mut rows = vec![];
        if let Some(v) = self.variable(key) {
            let value = match v {
                Num(0)
                    if key.eq_ignore_ascii_case("sql_log_bin")
                        || key.eq_ignore_ascii_case("foreign_key_checks")
                        || key.eq_ignore_ascii_case("unique_checks") =>
                {
                    json!("OFF")
                }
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
