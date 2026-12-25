use super::*;
use std::collections::BTreeSet;

pub(super) fn checks(c: &CreateTable) -> impl Iterator<Item = (&Ident, &Expr)> {
    c.columns
        .iter()
        .flat_map(|col| &col.options)
        .filter_map(|o| match (&o.name, &o.option) {
            (Some(name), ColumnOption::Check(expr)) => Some((name, expr)),
            _ => None,
        })
        .chain(c.constraints.iter().filter_map(|k| match k {
            TableConstraint::Check {
                name: Some(name),
                expr,
            } => Some((name, expr.as_ref())),
            _ => None,
        }))
}

fn inline(col: &mut ColumnDef) -> impl Iterator<Item = &mut Option<Ident>> {
    col.options
        .iter_mut()
        .filter_map(|o| matches!(o.option, ColumnOption::Check(_)).then_some(&mut o.name))
}

fn names(c: &mut CreateTable) -> impl Iterator<Item = &mut Option<Ident>> {
    c.columns
        .iter_mut()
        .flat_map(inline)
        .chain(c.constraints.iter_mut().filter_map(|k| match k {
            TableConstraint::Check { name, .. } => Some(name),
            _ => None,
        }))
}

fn generated(prefix: &str, next: &mut usize) -> Ident {
    *next = next.saturating_add(1);
    Ident::with_quote('`', format!("{prefix}_chk_{next}"))
}

pub(super) fn prepare(c: &mut CreateTable, opts: &mut syntax::Options) -> Result<()> {
    let prefix = table_name(&c.name)?.value.clone();
    let mut next = 0;
    let mut seen = BTreeSet::new();
    // The AST separates columns and table constraints. Reassemble their
    // original order so names and enforcement follow the SQL declaration.
    let mut columns = c.columns.iter_mut().flat_map(inline);
    let mut table = c.constraints.iter_mut().filter_map(|k| match k {
        TableConstraint::Check { name, .. } => Some(name),
        _ => None,
    });
    let mut assign = |slot: &mut Option<Ident>, enabled: bool| -> Result<()> {
        let name = slot.get_or_insert_with(|| generated(&prefix, &mut next));
        let key = name.value.to_ascii_lowercase();
        require(
            seen.insert(key.clone()),
            "3822 HY000 Duplicate check constraint name",
        )?;
        if !enabled {
            opts.disabled_checks.insert(key);
        }
        Ok(())
    };
    for (table_level, enabled) in opts.check_flags.drain(..) {
        let slot = if table_level {
            table.next()
        } else {
            columns.next()
        };
        assign(slot.ok_or("invalid CHECK declaration")?, enabled)?;
    }
    for slot in columns.chain(table) {
        assign(slot, true)?;
    }
    opts.disabled_checks.retain(|n| seen.contains(n));
    Ok(())
}

// LIKE regenerates all CHECK names. RENAME only changes generated names.
pub(super) fn rebase(
    c: &mut CreateTable,
    opts: &mut syntax::Options,
    old: &str,
    like: bool,
) -> Result<()> {
    let prefix = table_name(&c.name)?.value.clone();
    if !like {
        let old_prefix = format!("{old}_ibfk_");
        for key in &mut c.constraints {
            if let TableConstraint::ForeignKey { name: Some(n), .. } = key {
                if let Some(suffix) = n.value.strip_prefix(&old_prefix) {
                    if suffix.parse::<u64>().is_ok() {
                        n.value = format!("{prefix}_ibfk_{suffix}");
                    }
                }
            }
        }
    }
    let mut mapping = checks(c).map(|(n, _)| n.value.clone()).collect::<Vec<_>>();
    mapping.sort_by_key(|n| n.to_ascii_lowercase());
    let disabled = std::mem::take(&mut opts.disabled_checks);
    for slot in names(c) {
        let Some(name) = slot else { continue };
        let key = name.value.to_ascii_lowercase();
        if like {
            let mut next = mapping
                .binary_search_by_key(&key, |n| n.to_ascii_lowercase())
                .map_err(|_| "missing CHECK name")?;
            *name = generated(&prefix, &mut next);
        } else if let Some(suffix) = key.strip_prefix(&format!("{}_chk_", old.to_ascii_lowercase()))
        {
            if suffix.parse::<usize>().is_ok() {
                *name = Ident::with_quote('`', format!("{prefix}_chk_{suffix}"));
            }
        }
        if disabled.contains(&key) {
            opts.disabled_checks.insert(name.value.to_ascii_lowercase());
        }
    }
    Ok(())
}

impl Database {
    pub(crate) fn validate_constraint_names(&self, key: &str, t: &Table) -> Result<()> {
        if self.temporary.contains(key) {
            return Ok(());
        }
        let names = checks(t.ddl())
            .map(|(n, _)| n.value.to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        let fk_names = t
            .ddl()
            .constraints
            .iter()
            .filter_map(|k| match k {
                TableConstraint::ForeignKey { name: Some(n), .. } => {
                    Some(n.value.to_ascii_lowercase())
                }
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        if names.is_empty() && fk_names.is_empty() {
            return Ok(());
        }
        for (other, table) in self.permanent() {
            if other != key && schema::parts(other).0 == schema::parts(key).0 {
                require(!table.ddl().constraints.iter().any(|k|matches!(k,TableConstraint::ForeignKey{name:Some(n),..} if fk_names.contains(&n.value.to_ascii_lowercase()))),"1826 HY000 Duplicate foreign key constraint name")?;
                require(
                    !checks(table.ddl())
                        .any(|(n, _)| names.contains(&n.value.to_ascii_lowercase())),
                    "3822 HY000 Duplicate check constraint name",
                )?;
            }
        }
        Ok(())
    }
}

impl Table {
    pub(super) fn edit_constraints(
        &self,
        c: &mut CreateTable,
        opts: &mut syntax::Options,
        ops: &mut Vec<AlterTableOperation>,
        changes: &mut syntax::Options,
    ) -> Result<()> {
        let mut existing = checks(c)
            .map(|(n, _)| n.value.to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        let foreign = c
            .constraints
            .iter()
            .filter_map(|k| match k {
                TableConstraint::ForeignKey { name: Some(n), .. } => {
                    Some(n.value.to_ascii_lowercase())
                }
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        let resolve = |kind: &str, name: &str| -> Result<&'static str> {
            let check = existing.contains(name);
            let fk = foreign.contains(name);
            let unique = self.indexes.get(name).is_some_and(|i| i.unique);
            match kind {
                "CHECK" => {
                    require(check, "3821 HY000 Check constraint not found")?;
                    Ok("CHECK")
                }
                "FOREIGN KEY" => {
                    require(fk, "1091 42000 Can't DROP foreign key")?;
                    Ok("FOREIGN KEY")
                }
                _ => match (check, fk, unique) {
                    (true, false, false) => Ok("CHECK"),
                    (false, true, false) => Ok("FOREIGN KEY"),
                    (false, false, true) => Ok("UNIQUE"),
                    (false, false, false) => Err("3940 HY000 Constraint does not exist".into()),
                    _ => Err("3939 HY000 Multiple constraints with the same name".into()),
                },
            }
        };
        let mut drop_checks = BTreeSet::new();
        let mut drop_foreign = BTreeSet::new();
        for (kind, name) in &changes.drop_constraints {
            match resolve(kind, name)? {
                "CHECK" => {
                    drop_checks.insert(name.clone());
                    opts.disabled_checks.remove(name);
                }
                "FOREIGN KEY" => {
                    drop_foreign.insert(name.clone());
                }
                _ if name == "primary" => {
                    ops.push(AlterTableOperation::DropPrimaryKey);
                    changes.copy_algorithm = true;
                }
                _ => changes.drop_indexes.push(name.clone()),
            }
        }
        // Dropping the only column used by a check removes that check.
        // Other dependencies block the edit even when enforcement is off.
        for op in ops.iter() {
            use AlterTableOperation::*;
            let (col_name, drop) = match op {
                DropColumn { column_name, .. } => (column_name, true),
                RenameColumn {
                    old_column_name: old,
                    new_column_name: new,
                }
                | ChangeColumn {
                    old_name: old,
                    new_name: new,
                    ..
                } if !old.value.eq_ignore_ascii_case(&new.value) => (old, false),
                _ => continue,
            };
            let scope = self.scope("");
            let Some(i) = scope
                .iter()
                .position(|(_, n)| n.eq_ignore_ascii_case(&col_name.value))
            else {
                continue;
            };
            for (name, expr) in checks(c) {
                let key = name.value.to_ascii_lowercase();
                if drop_checks.contains(&key) {
                    continue;
                }
                let term = Term::bind(expr, &scope, &mut [].iter())?;
                if term.references(i) {
                    require(
                        drop && (0..scope.len()).all(|j| i == j || !term.references(j)),
                        "3959 HY000 Column referenced by CHECK cannot be dropped or renamed",
                    )?;
                    drop_checks.insert(key);
                }
            }
        }
        let mut validate = false;
        for (kind, name, on) in &changes.enforcement {
            require(
                resolve(kind, name)? == "CHECK",
                "3941 HY000 Enforcement changes require a CHECK constraint",
            )?;
            require(
                !drop_checks.contains(name),
                "3821 HY000 Check constraint not found",
            )?;
            if *on {
                opts.disabled_checks.remove(name);
            } else {
                opts.disabled_checks.insert(name.clone());
            }
        }
        for (name, _) in checks(c) {
            let n = name.value.to_ascii_lowercase();
            validate |= self.options.disabled_checks.contains(&n)
                && !opts.disabled_checks.contains(&n)
                && !drop_checks.contains(&n);
        }
        for col in &mut c.columns {
            col.options.retain(|o| {
                !matches!(o.option, ColumnOption::Check(_))
                    || !o
                        .name
                        .as_ref()
                        .is_some_and(|n| drop_checks.contains(&n.value.to_ascii_lowercase()))
            });
        }
        c.constraints.retain(|k| match k {
            TableConstraint::Check { name: Some(n), .. } => {
                !drop_checks.contains(&n.value.to_ascii_lowercase())
            }
            TableConstraint::ForeignKey { name: Some(n), .. } => {
                !drop_foreign.contains(&n.value.to_ascii_lowercase())
            }
            _ => true,
        });
        existing.retain(|n| !drop_checks.contains(n));
        let prefix = table_name(&c.name)?.value.clone();
        let pattern = format!("{}_chk_", prefix.to_ascii_lowercase());
        let mut next = existing
            .iter()
            .filter_map(|n| n.strip_prefix(&pattern)?.parse::<usize>().ok())
            .max()
            .unwrap_or(0);
        let mut add = |slot: &mut Option<Ident>| -> Result<()> {
            let name = slot.get_or_insert_with(|| generated(&prefix, &mut next));
            let key = name.value.to_ascii_lowercase();
            require(
                existing.insert(key.clone()),
                "3822 HY000 Duplicate check constraint name",
            )?;
            if matches!(changes.check_flags.pop_front(), Some((_, false))) {
                opts.disabled_checks.insert(key);
            } else {
                validate = true;
            }
            Ok(())
        };
        for op in ops {
            match op {
                AlterTableOperation::AddConstraint(TableConstraint::Check { name, .. }) => {
                    add(name)?
                }
                AlterTableOperation::AddColumn { column_def, .. } => {
                    for slot in inline(column_def) {
                        add(slot)?
                    }
                }
                _ => (),
            }
        }
        if validate {
            require(
                !changes.no_copy,
                "1845 0A000 ALGORITHM is not supported for this operation. Try ALGORITHM=COPY.",
            )?;
            require(
                !changes.lock_none,
                "1846 0A000 COPY algorithm requires a lock",
            )?;
            changes.copy_algorithm = true;
        }
        Ok(())
    }
}
