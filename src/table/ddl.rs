use super::*;
use std::collections::{BTreeMap, BTreeSet};
use ReferentialAction as Action;

pub(super) fn precision(spec: ExactNumberInfo) -> Result<(u32, u32)> {
    let (p, s) = match spec {
        ExactNumberInfo::None | ExactNumberInfo::Precision(0) => (10, 0),
        ExactNumberInfo::Precision(p) => (p, 0),
        ExactNumberInfo::PrecisionAndScale(p, s) => (p, s),
    };
    require(
        p > 0 && p <= 65 && s <= p && s <= 30,
        "invalid or unsupported decimal precision",
    )?;
    Ok((p as u32, s as u32))
}

#[cfg_attr(feature = "replication", derive(serde::Serialize, serde::Deserialize))]
struct Foreign {
    fields: Vec<usize>,
    parent: ObjectName,
    targets: Vec<Ident>,
    delete: Option<Action>,
    update: Option<Action>,
}
#[derive(Default)]
#[cfg_attr(feature = "replication", derive(serde::Serialize, serde::Deserialize))]
pub(super) struct Rules {
    pub defaults: BTreeMap<usize, Term>,
    pub generated: BTreeMap<usize, Term>,
    pub checks: Vec<Term>,
    foreign: Vec<Foreign>,
}
impl Rules {
    pub fn bind(t: &Table) -> Result<Self> {
        let mut rules = Self::default();
        let c = t.definition.as_ref().unwrap();
        let scope = t.scope("");
        let bind = |e: &Expr| Term::bind(e, &scope, &mut [].iter());
        let mut names = BTreeSet::new();
        let mut stored = BTreeSet::new();
        let mut virtuals = BTreeSet::new();
        for (i, d) in c.columns.iter().enumerate() {
            let primary = t
                .indexes
                .get("primary")
                .is_some_and(|k| k.fields.contains(&i));
            let mut has_default = false;
            for opt in &d.options {
                match &opt.option {
                    ColumnOption::Null => require(!primary, "primary key cannot be nullable")?,
                    ColumnOption::Default(Expr::Nested(e)) => {
                        has_default = true;
                        let term = bind(e)?;
                        require(!term.references(i), "recursive default")?;
                        for (j, other) in c.columns.iter().enumerate() {
                            if term.references(j) {
                                require(
                                    t.auto != Some(j)
                                        && !(j > i
                                            && other.options.iter().any(|o| {
                                                matches!(
                                                    o.option,
                                                    ColumnOption::Generated { .. }
                                                        | ColumnOption::Default(Expr::Nested(_))
                                                )
                                            })),
                                    "invalid expression dependency",
                                )?;
                            }
                        }
                        rules.defaults.insert(i, term);
                    }
                    ColumnOption::Default(e) if temporal::current(e).is_some() => {
                        has_default = true;
                        rules.defaults.insert(i, bind(e)?);
                    }
                    ColumnOption::Default(_) => {
                        has_default = true;
                        require(
                            !t.columns[i].required || t.columns[i].default != Null,
                            "invalid NULL default",
                        )?;
                    }
                    ColumnOption::Generated {
                        generation_expr: Some(e),
                        generation_expr_mode,
                        ..
                    } => {
                        let term = bind(e)?;
                        require(!term.references(i), "recursive generated column")?;
                        if *generation_expr_mode == Some(GeneratedExpressionMode::Stored) {
                            stored.insert(i);
                        } else {
                            virtuals.insert(i);
                            require(!primary, "virtual primary key")?;
                        }
                        rules.generated.insert(i, term);
                    }
                    ColumnOption::Check(e) => {
                        let check = bind(e)?;
                        require(
                            !(0..scope.len()).any(|j| j != i && check.references(j)),
                            "column check references another column",
                        )?;
                        rules.checks.push(check);
                    }
                    ColumnOption::ForeignKey {
                        foreign_table,
                        referred_columns,
                        on_delete,
                        on_update,
                        ..
                    } => {
                        rules.foreign.push(Foreign {
                            fields: vec![i],
                            parent: foreign_table.clone(),
                            targets: referred_columns.clone(),
                            delete: *on_delete,
                            update: *on_update,
                        });
                    }
                    _ => {}
                }
            }
            require(
                !(rules.generated.contains_key(&i) && (has_default || t.auto == Some(i))),
                "invalid generated column options",
            )?;
        }
        for constraint in &c.constraints {
            match constraint {
                TableConstraint::Check { name, expr } => {
                    if let Some(n) = name {
                        require(
                            names.insert(n.value.to_ascii_lowercase()),
                            "duplicate CHECK name",
                        )?;
                    }
                    rules.checks.push(bind(expr)?);
                }
                TableConstraint::ForeignKey {
                    columns,
                    foreign_table,
                    referred_columns,
                    on_delete,
                    on_update,
                    ..
                } => {
                    rules.foreign.push(Foreign {
                        fields: t.fields(columns)?,
                        parent: foreign_table.clone(),
                        targets: referred_columns.clone(),
                        delete: *on_delete,
                        update: *on_update,
                    });
                }
                _ => {}
            }
        }
        for (&i, e) in &rules.generated {
            require(
                !rules.generated.keys().any(|&j| j >= i && e.references(j)),
                "forward generated dependency",
            )?;
        }
        if let Some(i) = t.auto {
            require(
                !rules.checks.iter().any(|e| e.references(i)),
                "CHECK on auto increment",
            )?;
        }
        for fk in &rules.foreign {
            require(
                fk.fields.len() == fk.targets.len() && !fk.fields.is_empty(),
                "foreign key arity",
            )?;
            for &i in &fk.fields {
                require(!virtuals.contains(&i), "virtual foreign key")?;
                let nullable =
                    fk.delete == Some(Action::SetNull) || fk.update == Some(Action::SetNull);
                require(
                    !(nullable && t.columns[i].required),
                    "SET NULL on required column",
                )?;
                if [fk.delete, fk.update].contains(&Some(Action::SetDefault))
                    || nullable
                    || fk.update == Some(Action::Cascade)
                {
                    require(!rules.checks.iter().any(|e|e.references(i)),"3823 HY000 Column used in a check constraint is needed in a foreign key referential action")?;
                }
                if nullable || fk.update == Some(Action::Cascade) {
                    require(!stored.contains(&i), "invalid cascading column")?;
                }
                if nullable || [fk.delete, fk.update].contains(&Some(Action::Cascade)) {
                    require(
                        !stored.iter().any(|j| rules.generated[j].references(i)),
                        "cascade affects stored expression",
                    )?;
                }
            }
        }
        if t.engine() != "INNODB" {
            rules.foreign.clear();
        }
        Ok(rules)
    }
}
fn key(row: &Row, fields: &[usize]) -> Row {
    fields.iter().map(|&i| row[i].clone()).collect()
}

impl Database {
    pub(crate) fn check_drop_schema(&self, db: &str) -> Result<()> {
        for (name, table) in self.tables.iter() {
            let owner = schema::parts(name).0;
            if owner == db {
                continue;
            }
            for fk in &table.rules.foreign {
                require(
                    schema::parts(&schema::parent(owner, &fk.parent)?).0 != db,
                    "3730 HY000 Cannot drop table referenced by a foreign key constraint",
                )?;
            }
        }
        Ok(())
    }
    // Update both the replayable DDL and the bound constraints in the same
    // statement draft. A failed rebind leaves the original schema untouched.
    pub(crate) fn rename_references(
        &mut self,
        parent: &str,
        table: Option<&Ident>,
        column: Option<(&Ident, &Ident)>,
    ) -> Result<()> {
        for (key, child) in self.tables.clone().iter() {
            let owner = schema::parts(key).0;
            if !child.rules.foreign.iter().any(|fk| {
                schema::parent(owner, &fk.parent).as_deref() == Ok(parent)
            }) {
                continue;
            }
            require(child.options.original.is_none(), "extended foreign key definition")?;
            let rewrite = |target: &mut ObjectName, fields: &mut Vec<Ident>| -> Result<()> {
                if schema::parent(owner, target)? == parent {
                    if let Some(name) = table {
                        *target.0.last_mut().ok_or("missing parent table")? = name.clone();
                    }
                    if let Some((from, to)) = column {
                        for field in fields {
                            if field.value.eq_ignore_ascii_case(&from.value) {
                                *field = to.clone();
                            }
                        }
                    }
                }
                Ok(())
            };
            let mut ddl = child.ddl().clone();
            for constraint in &mut ddl.constraints {
                if let TableConstraint::ForeignKey { foreign_table, referred_columns, .. } = constraint {
                    rewrite(foreign_table, referred_columns)?;
                }
            }
            for column in &mut ddl.columns {
                for option in &mut column.options {
                    if let ColumnOption::ForeignKey { foreign_table, referred_columns, .. } = &mut option.option {
                        rewrite(foreign_table, referred_columns)?;
                    }
                }
            }
            let mut next = child.clone();
            next.definition = Some(std::rc::Rc::new(ddl));
            next.rules = std::rc::Rc::new(Rules::bind(&next)?);
            self.tables.insert_mut(key.clone(), next);
        }
        Ok(())
    }
    // Apply referential actions only to keys changed by this statement.
    pub(crate) fn references(&mut self, old: &Self, mutations: bool) -> Result<()> {
        let mut previous = old.tables.clone();
        for depth in 0..=15 {
            let current = self.tables.clone();
            let mut changed = false;
            for (name, t) in current.iter() {
                for fk in &t.rules.foreign {
                    let parent_key = schema::parent(schema::parts(name).0, &fk.parent)?;
                    let parent = self.table(&parent_key)?;
                    require(parent.engine() == t.engine(), "foreign key engine mismatch")?;
                    let fields = parent.fields(&fk.targets)?;
                    let idx = parent
                        .indexes
                        .values()
                        .find(|idx| {
                            idx.unique
                                && idx.fields == fields
                                && idx.prefixes.iter().all(Option::is_none)
                        })
                        .ok_or("foreign key needs unique parent index")?;
                    for (&i, &j) in fk.fields.iter().zip(&fields) {
                        let a = &t.columns[i].kind;
                        let b = &parent.columns[j].kind;
                        if matches!(
                            a,
                            DataType::Char(_)
                                | DataType::Varchar(_)
                                | DataType::Text
                                | DataType::TinyText
                                | DataType::MediumText
                                | DataType::LongText
                        ) {
                            require(
                                t.columns[i].collation == parent.columns[j].collation,
                                "3780 HY000 incompatible foreign key collations",
                            )?;
                        }
                        let string =
                            |v: &DataType| matches!(v, DataType::Char(_) | DataType::Varchar(_));
                        require(
                            a == b
                                || string(a) && string(b)
                                || matches!(a, DataType::Binary(_) | DataType::Varbinary(_))
                                    && matches!(b, DataType::Binary(_) | DataType::Varbinary(_)),
                            "foreign key type mismatch",
                        )?;
                    }
                    let mut actions = vec![];
                    for (&id, row) in t.rows.iter() {
                        let value = key(row, &fk.fields);
                        if value.contains(&Null) || idx.entries.contains_key(&value) {
                            continue;
                        }
                        let prior = previous
                            .get(&parent_key)
                            .filter(|_| mutations)
                            .ok_or("1452 23000 foreign key violation")?;
                        let pid = prior.indexes.values()
                            .find(|index| index.unique && index.fields == fields
                                && index.prefixes.iter().all(Option::is_none))
                            .and_then(|index| index.entries.get(&value))
                            .and_then(|bucket| bucket.iter().next().copied())
                            .ok_or("1452 23000 foreign key violation")?;
                        let replacement = parent.rows.get(&pid);
                        let action = if replacement.is_some() {
                            fk.update
                        } else {
                            fk.delete
                        };
                        let target = match action {
                            Some(Action::Cascade) => replacement.map(|r| key(r, &fields)),
                            Some(Action::SetNull) => Some(vec![Null; fields.len()]),
                            _ => return Err("1451 23000 parent key still referenced".into()),
                        };
                        actions.push((id, target));
                    }
                    if !actions.is_empty() {
                        require(depth < 15, "cascade depth exceeded")?;
                        changed = true;
                        let mut child = self.table(name)?.clone();
                        for (id, target) in actions {
                            interrupt::check()?;
                            if self.shared.is_some() {
                                self.touched.push((name.clone(), id));
                            }
                            let Some(mut row) = child.rows.get(&id).cloned() else {
                                continue;
                            };
                            for idx in child.indexes.values_mut() {
                                idx.change(id, &row, false)?;
                            }
                            if let Some(vals) = target {
                                for (&j, v) in fk.fields.iter().zip(vals) {
                                    row[j] = v;
                                }
                                child.put(id, row)?;
                            } else {
                                child.rows.remove_mut(&id);
                            }
                        }
                        self.tables.insert_mut(name.clone(), child);
                    }
                }
            }
            if !changed {
                return Ok(());
            }
            previous = current;
        }
        Err("cascade depth exceeded".into())
    }
}

impl Table {
    pub(crate) fn ddl(&self) -> &CreateTable {
        self.definition.as_deref().unwrap()
    }
    pub(crate) fn alter(
        &self,
        ops: Vec<AlterTableOperation>,
        changes: syntax::Options,
    ) -> Result<Self> {
        use AlterTableOperation::*;
        let mut c = self.ddl().clone();
        let mut options = (*self.options).clone();
        if changes.remove_partition {
            options.partition.clear();
        }
        if !changes.partition.is_empty() {
            options.partition = changes.partition;
        }
        if let Some(cs) = changes.charset {
            c.default_charset = Some(cs);
            c.collation = None;
        }
        if let Some(co) = changes.collation {
            c.collation = Some(co);
        }
        if let Some(name) = &changes.drop_index {
            let before = c.constraints.len();
            c.constraints.retain(|key| match key {
                TableConstraint::Index { name: Some(n), .. }
                | TableConstraint::Unique {
                    index_name: Some(n),
                    ..
                } => !n.value.eq_ignore_ascii_case(&name),
                _ => true,
            });
            require(
                c.constraints.len() != before || self.spatial_keys.contains(name),
                "unknown secondary index",
            )?;
        }
        if let Some((kind, name)) = changes.drop_constraint {
            let before = c.constraints.len();
            c.constraints.retain(|k| match k {
                TableConstraint::Check { name: Some(n), .. } if kind == "CHECK" => {
                    !n.value.eq_ignore_ascii_case(&name)
                }
                TableConstraint::ForeignKey { name: Some(n), .. } if kind == "FOREIGN KEY" => {
                    !n.value.eq_ignore_ascii_case(&name)
                }
                _ => true,
            });
            require(before != c.constraints.len(), "unknown constraint")?;
        }
        if let Some((old, new)) = changes.rename_index {
            let mut found = false;
            for k in &mut c.constraints {
                match k {
                    TableConstraint::Index { name: Some(n), .. }
                    | TableConstraint::Unique {
                        index_name: Some(n),
                        ..
                    } if n.value.eq_ignore_ascii_case(&old) => {
                        n.value = new.clone();
                        found = true;
                    }
                    _ => {}
                }
            }
            require(found, "unknown index")?;
        }
        let mut source: Vec<_> = (0..c.columns.len()).map(Some).collect();
        let ops = ops.into_iter().flat_map(|op| match op {
            ChangeColumn {
                old_name,
                new_name,
                data_type,
                options,
                column_position,
            } => vec![
                RenameColumn {
                    old_column_name: old_name,
                    new_column_name: new_name.clone(),
                },
                ModifyColumn {
                    col_name: new_name,
                    data_type,
                    options,
                    column_position,
                },
            ],
            other => vec![other],
        });
        for op in ops {
            let find = |n: &Ident| {
                c.columns
                    .iter()
                    .position(|d| d.name.value.eq_ignore_ascii_case(&n.value))
                    .ok_or("unknown column")
            };
            let mut reposition = None;
            match op {
                AlterColumn { column_name, op } => {
                    let i = find(&column_name)?;
                    options.no_default.remove(&column_name.value);
                    if matches!(op, AlterColumnOperation::DropDefault) {
                        options.no_default.insert(c.columns[i].name.value.clone());
                    }
                    let options = &mut c.columns[i].options;
                    options.retain(|o| !matches!(o.option, ColumnOption::Default(_)));
                    match op {
                        AlterColumnOperation::SetDefault { value } => {
                            options.push(ColumnOptionDef {
                                name: None,
                                option: ColumnOption::Default(value),
                            })
                        }
                        AlterColumnOperation::DropDefault => {}
                        _ => return Err("unsupported ALTER COLUMN".into()),
                    }
                }
                DropPrimaryKey => {
                    require(self.indexes.contains_key("primary"), "no primary key")?;
                    c.constraints
                        .retain(|k| !matches!(k, TableConstraint::PrimaryKey { .. }));
                    for column in &mut c.columns {
                        column.options.retain(|o| {
                            !matches!(
                                o.option,
                                ColumnOption::Unique {
                                    is_primary: true,
                                    ..
                                }
                            )
                        });
                    }
                }
                ModifyColumn {
                    col_name,
                    data_type,
                    options,
                    column_position,
                } => {
                    let i = find(&col_name)?;
                    reposition = column_position.map(|pos| (i, pos));
                    let column = &mut c.columns[i];
                    column.data_type = data_type;
                    column
                        .options
                        .retain(|o| matches!(o.option, ColumnOption::Unique { .. }));
                    column.options.extend(
                        options
                            .into_iter()
                            .map(|option| ColumnOptionDef { name: None, option }),
                    );
                }
                AddColumn {
                    column_def,
                    column_position,
                    ..
                } => {
                    reposition = column_position.map(|pos| (c.columns.len(), pos));
                    c.columns.push(column_def);
                    source.push(None);
                }
                DropColumn { column_name, .. } => {
                    let i = find(&column_name)?;
                    options.no_default.remove(&column_name.value);
                    c.columns.remove(i);
                    source.remove(i);
                    c.constraints.retain_mut(|k| match k {
                        TableConstraint::Index { columns, .. }
                        | TableConstraint::Unique { columns, .. }
                        | TableConstraint::PrimaryKey { columns, .. } => {
                            columns.retain(|n| !n.value.eq_ignore_ascii_case(&column_name.value));
                            !columns.is_empty()
                        }
                        _ => true,
                    });
                }
                RenameColumn {
                    old_column_name,
                    new_column_name,
                } => {
                    let i = find(&old_column_name)?;
                    c.columns[i].name = new_column_name.clone();
                    for constraint in &mut c.constraints {
                        match constraint {
                            TableConstraint::Index { columns, .. }
                            | TableConstraint::PrimaryKey { columns, .. }
                            | TableConstraint::Unique { columns, .. }
                            | TableConstraint::ForeignKey { columns, .. } => {
                                for n in columns {
                                    if n.value.eq_ignore_ascii_case(&old_column_name.value) {
                                        *n = new_column_name.clone();
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                AddConstraint(k) => c.constraints.push(k),
                _ => return Err("unsupported ALTER TABLE operation".into()),
            }
            if let Some((i, position)) = reposition {
                let definition = c.columns.remove(i);
                let from = source.remove(i);
                let at = match position {
                    MySQLColumnPosition::First => 0,
                    MySQLColumnPosition::After(n) => {
                        c.columns
                            .iter()
                            .position(|d| d.name.value.eq_ignore_ascii_case(&n.value))
                            .ok_or("unknown AFTER column")?
                            + 1
                    }
                };
                c.columns.insert(at, definition);
                source.insert(at, from);
            }
        }
        require(
            self.options.original.is_none(),
            "ALTER on extended syntax unsupported",
        )?;
        let mut new = Table::create(c, options)?;
        for key in self.spatial_keys.iter() {
            if changes.drop_index.as_ref() == Some(key) {
                continue;
            }
            let fields = self.indexes[key]
                .fields
                .iter()
                .map(|i| {
                    source
                        .iter()
                        .position(|j| *j == Some(*i))
                        .ok_or("spatial column dropped".to_string())
                })
                .collect::<Result<Vec<_>>>()?;
            new.spatial(key.clone(), fields)?;
        }
        new.serial = self.serial;
        new.next = self.next;
        for (&id, row) in self.rows.iter() {
            let values = source
                .iter()
                .enumerate()
                .map(|(i, j)| j.map_or_else(|| new.columns[i].default.clone(), |j| row[j].clone()))
                .collect();
            new.put(id, values)?;
        }
        Ok(new)
    }
}

impl Table {
    pub(crate) fn empty_copy(&self, name: ObjectName, like: bool, temporary: bool) -> Result<Self> {
        let mut ddl = self.ddl().clone();
        let mut opts = (*self.options).clone();
        if like {
            require(
                opts.original.is_none(),
                "LIKE with extended definition unsupported",
            )?;
            ddl.name = name;
            ddl.temporary = temporary;
            ddl.constraints
                .retain(|k| !matches!(k, TableConstraint::ForeignKey { .. }));
            for c in &mut ddl.columns {
                c.options
                    .retain(|o| !matches!(o.option, ColumnOption::ForeignKey { .. }));
            }
            opts.original = None;
        }
        let mut copy = Table::create(ddl, opts)?;
        for key in &self.spatial_keys {
            if !copy.indexes.contains_key(key) {
                copy.spatial(key.clone(), self.indexes[key].fields.clone())?;
            }
        }
        Ok(copy)
    }
    pub(crate) fn renamed(&self, name: ObjectName) -> Result<Self> {
        require(
            self.options.original.is_none(),
            "rename with extended definition unsupported",
        )?;
        let mut next = self.clone();
        let mut ddl = self.ddl().clone();
        ddl.name = name;
        next.definition = Some(std::rc::Rc::new(ddl));
        Ok(next)
    }
}
