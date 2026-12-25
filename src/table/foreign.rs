use super::*;
use std::{collections::BTreeSet, rc::Rc};

// sqlparser keeps column references separate. Normalize them once, after
// the version-specific handling of inline REFERENCES.
pub(super) fn prepare(
    c: &mut CreateTable,
    opts: &mut syntax::Options,
    retained: usize,
) -> Result<Vec<(Option<String>, Vec<Ident>)>> {
    for col in &mut c.columns {
        col.options.retain(|opt| {
            let ColumnOption::ForeignKey {
                foreign_table,
                referred_columns,
                on_delete,
                on_update,
                characteristics,
            } = &opt.option
            else {
                return true;
            };
            c.constraints.push(TableConstraint::ForeignKey {
                name: opt.name.clone(),
                columns: vec![col.name.clone()],
                foreign_table: foreign_table.clone(),
                referred_columns: referred_columns.clone(),
                on_delete: *on_delete,
                on_update: *on_update,
                characteristics: *characteristics,
            });
            false
        });
    }
    let table = &table_name(&c.name)?.value;
    let prefix = format!("{table}_ibfk_");
    let mut seq = c
        .constraints
        .iter()
        .filter_map(|k| match k {
            TableConstraint::ForeignKey { name: Some(n), .. } => {
                n.value.strip_prefix(&prefix)?.parse::<u64>().ok()
            }
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let mut candidates = vec![];
    for key in &mut c.constraints {
        if let TableConstraint::ForeignKey { name, columns, .. } = key {
            let hint = if candidates.len() >= retained {
                opts.foreign_index_names.pop_front().flatten()
            } else {
                None
            };
            candidates.push((
                name.as_ref().map(|n| n.value.clone()).or(hint),
                columns.clone(),
            ));
            if name.is_none() {
                seq = seq.checked_add(1).ok_or("invalid foreign key suffix")?;
                *name = Some(Ident::with_quote('`', format!("{prefix}{seq}")));
            }
        }
    }
    Ok(candidates)
}

impl Index {
    fn supports(&self, fields: &[usize]) -> bool {
        self.fields.starts_with(fields)
            && self.prefixes.iter().take(fields.len()).all(Option::is_none)
    }
}

impl Table {
    pub(super) fn parent_index(&self, fields: &[usize]) -> Option<&Index> {
        self.indexes
            .get("primary")
            .into_iter()
            .chain(self.indexes.values())
            .find(|idx| idx.unique && idx.fields.len() == fields.len() && idx.supports(fields))
    }

    // Only new constraints can request an automatic index. Dropping the
    // last usable index for an existing constraint must fail instead.
    pub(super) fn install_foreign_indexes(
        &mut self,
        candidates: Vec<(Option<String>, Vec<Ident>)>,
        retained: usize,
    ) -> Result<()> {
        if self.engine() != "INNODB" {
            return Ok(());
        }
        let mut needed = vec![];
        for (i, (name, columns)) in candidates.into_iter().enumerate() {
            let fields = self.fields(&columns).map_err(|_| {
                if i < retained {
                    "1828 HY000 Cannot drop column needed in a foreign key constraint"
                } else {
                    "1072 42000 Key column doesn't exist in table"
                }
            })?;
            require(!fields.is_empty(), "empty foreign key")?;
            needed.push((i, name, fields));
        }
        // Prefer a longer supporting index and, for equal keys, the last
        // declaration. Explicit indexes always take precedence.
        needed.sort_by_key(|(i, _, f)| std::cmp::Reverse((f.len(), *i)));
        let old = self.options.auto_indexes.clone();
        for (i, name, fields) in &needed {
            if *i < retained {
                continue;
            }
            if self.indexes.iter().any(|(key, idx)| {
                idx.supports(fields)
                    && (!self.options.auto_indexes.contains(key)
                        || idx.fields.len() > fields.len()
                        || !old.contains(key))
            }) {
                continue;
            }
            // A new foreign key can replace an earlier automatically named
            // index on the same fields, including after DROP FOREIGN KEY.
            let replaced = old
                .iter()
                .filter(|key| {
                    self.indexes
                        .get(*key)
                        .is_some_and(|idx| idx.fields == *fields)
                })
                .cloned()
                .collect();
            self.remove_auto(&replaced);
            let base = name.as_ref().unwrap_or(&self.columns[fields[0]].name);
            let mut label = base.clone();
            let mut suffix = 1;
            while self.indexes.contains_key(&label.to_ascii_lowercase()) {
                require(name.is_none(), "1061 42000 Duplicate key name")?;
                suffix += 1;
                label = format!("{base}_{suffix}");
            }
            self.record_index(label.clone(), fields.clone(), false)?;
            Rc::make_mut(&mut self.options)
                .auto_indexes
                .insert(label.to_ascii_lowercase());
        }
        self.prune_foreign_indexes();
        for (_, _, fields) in needed {
            require(
                self.indexes.values().any(|idx| idx.supports(&fields)),
                "1553 HY000 Cannot drop index needed in a foreign key constraint",
            )?;
        }
        let mut seen = BTreeSet::new();
        for k in &self.ddl().constraints {
            if let TableConstraint::ForeignKey { name: Some(n), .. } = k {
                require(
                    seen.insert(n.value.to_ascii_lowercase()),
                    "1826 HY000 Duplicate foreign key constraint name",
                )?;
            }
        }
        Ok(())
    }

    pub(crate) fn prune_foreign_indexes(&mut self) {
        if self.options.auto_indexes.is_empty() {
            return;
        }
        let mut remove = BTreeSet::new();
        for key in &self.options.auto_indexes {
            let Some(index) = self.indexes.get(key) else {
                remove.insert(key.clone());
                continue;
            };
            if self.indexes.iter().any(|(other, idx)| {
                other != key
                    && idx.supports(&index.fields)
                    && (!self.options.auto_indexes.contains(other)
                        || idx.fields.len() > index.fields.len())
            }) {
                remove.insert(key.clone());
            }
        }
        self.remove_auto(&remove);
    }

    fn remove_auto(&mut self, remove: &BTreeSet<String>) {
        if remove.is_empty() {
            return;
        }
        let opts = Rc::make_mut(&mut self.options);
        for key in remove {
            opts.auto_indexes.remove(key);
            opts.hidden_indexes.remove(key);
            self.indexes.remove(key);
        }
        Rc::make_mut(self.definition.as_mut().unwrap())
            .constraints
            .retain(|k| !index_ddl::name_of(k).is_some_and(|n| remove.contains(&n)));
    }
}

impl Database {
    pub(crate) fn check_truncate_references(&self, parent: &str) -> Result<()> {
        if self.foreign_checks_disabled {
            return Ok(());
        }
        for (key, child) in self.permanent() {
            if key == parent || child.engine() != "INNODB" {
                continue;
            }
            for constraint in &child.ddl().constraints {
                if let TableConstraint::ForeignKey { foreign_table, .. } = constraint {
                    require(
                        schema::parent(schema::parts(key).0, foreign_table)? != parent,
                        "1701 42000 Cannot truncate a table referenced in a foreign key constraint",
                    )?;
                }
            }
        }
        Ok(())
    }

    // Rebind the rules on the statement draft, including self-references.
    // No row or index data is changed by a referenced name change.
    pub(crate) fn rename_references(
        &mut self,
        old: &str,
        new: &str,
        columns: &[(Ident, Ident)],
    ) -> Result<()> {
        if old == new && columns.is_empty() {
            return Ok(());
        }
        let (db, table) = schema::parts(new);
        for (key, child) in self.tables.clone().iter() {
            if child.engine() != "INNODB" || self.temporary.contains(key) {
                continue;
            }
            let owner = schema::parts(key).0;
            let prior_owner = if key == new {
                schema::parts(old).0
            } else {
                owner
            };
            let mut changed = None;
            for (i, k) in child.ddl().constraints.iter().enumerate() {
                let TableConstraint::ForeignKey { foreign_table, .. } = k else {
                    continue;
                };
                let parent = schema::parent(prior_owner, foreign_table)?;
                if parent != old && prior_owner == owner {
                    continue;
                }
                let ddl = changed.get_or_insert_with(|| child.ddl().clone());
                let TableConstraint::ForeignKey {
                    foreign_table,
                    referred_columns,
                    ..
                } = &mut ddl.constraints[i]
                else {
                    unreachable!()
                };
                let (target_db, target) = if parent == old {
                    (db, table)
                } else {
                    schema::parts(&parent)
                };
                let mut path = vec![];
                if target_db != owner || foreign_table.0.len() == 2 {
                    path.push(Ident::with_quote('`', target_db));
                }
                path.push(Ident::with_quote('`', target));
                *foreign_table = ObjectName(path);
                if parent == old {
                    for column in referred_columns {
                        if let Some((_, replacement)) = columns
                            .iter()
                            .find(|(from, _)| from.value.eq_ignore_ascii_case(&column.value))
                        {
                            *column = replacement.clone();
                        }
                    }
                }
            }
            if let Some(ddl) = changed {
                let mut next = child.clone();
                next.definition = Some(Rc::new(ddl));
                next.rules = Rc::new(Rules::bind(&next)?);
                self.tables.insert_mut(key.clone(), next);
            }
        }
        Ok(())
    }
}
