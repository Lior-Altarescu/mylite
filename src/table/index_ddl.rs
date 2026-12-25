use super::*;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn name_of(key: &TableConstraint) -> Option<String> {
    let name = match key {
        TableConstraint::Index { name, columns, .. } => name.as_ref().or(columns.first()),
        TableConstraint::Unique {
            index_name,
            name,
            columns,
            ..
        } => index_name.as_ref().or(name.as_ref()).or(columns.first()),
        _ => None,
    };
    name.map(|n| n.value.to_ascii_lowercase())
}

impl Table {
    // InnoDB updates persistent statistics in clause order, even though
    // the dictionary swaps names atomically. A statistics collision leaves
    // that entry in place and emits a warning for the successful ALTER.
    pub(crate) fn update_index_statistics(
        &mut self,
        before: &Table,
        changes: &syntax::Options,
        table: &str,
    ) -> Vec<(u16, String)> {
        let mut warnings = vec![];
        if (changes.rename_indexes.len() < 2 && before.stats_names.is_none())
            || changes.copy_algorithm
            || !self.engine().eq_ignore_ascii_case("INNODB")
        {
            return warnings;
        }
        let mut names = before.stats_names.clone().unwrap_or_else(|| {
            before
                .indexes
                .values()
                .map(|idx| idx.label.clone())
                .collect()
        });
        for (key, idx) in &before.indexes {
            if changes.drop_indexes.contains(key)
                || (!self.indexes.contains_key(key)
                    && !changes.rename_indexes.iter().any(|(old, _)| old == key))
            {
                names.remove(&idx.label);
            }
        }
        for (old, new) in &changes.rename_indexes {
            let Some(idx) = before.indexes.get(old) else {
                continue;
            };
            let old = &idx.label;
            let new = &new.value;
            if old == new || !names.contains(old) {
                continue;
            }
            if names.contains(new) {
                warnings.push((1025,format!("Error renaming an index of table '{table}' from '{old}' to '{new}' in InnoDB persistent statistics storage: Duplicate key")));
            } else {
                names.remove(old);
                names.insert(new.clone());
            }
        }
        for (key, idx) in &self.indexes {
            if !before.indexes.contains_key(key)
                && !changes
                    .rename_indexes
                    .iter()
                    .any(|(_, new)| new.value.eq_ignore_ascii_case(key))
            {
                names.insert(idx.label.clone());
            }
        }
        if names.len() != self.indexes.len()
            || self.indexes.values().any(|idx| !names.contains(&idx.label))
        {
            self.stats_names = Some(names);
        }
        warnings
    }

    pub(super) fn edit_indexes(
        &self,
        c: &mut CreateTable,
        options: &mut syntax::Options,
        changes: &syntax::Options,
    ) -> Result<()> {
        if changes.drop_indexes.is_empty()
            && changes.rename_indexes.is_empty()
            && changes.visibility.is_empty()
        {
            options
                .hidden_indexes
                .extend(changes.hidden_indexes.iter().cloned());
            return Ok(());
        }
        let mut remaining = self.indexes.keys().cloned().collect::<BTreeSet<_>>();
        let mut dropped = BTreeSet::new();
        for name in &changes.drop_indexes {
            require(
                name != "primary" && remaining.remove(name),
                "1091 42000 Can't DROP index",
            )?;
            dropped.insert(name.clone());
        }
        // Resolve every source against the pre-ALTER definition. Destinations
        // become occupied only after all sources have been removed (swaps).
        let mut renames = BTreeMap::new();
        for (old, new) in &changes.rename_indexes {
            require(
                remaining.remove(old),
                "1176 42000 Key doesn't exist in table",
            )?;
            require(
                old != "primary" && !new.value.eq_ignore_ascii_case("PRIMARY"),
                "1280 42000 Incorrect index name",
            )?;
            renames.insert(old.clone(), new.clone());
        }
        for (name, visible) in &changes.visibility {
            require(
                remaining.contains(name),
                "1176 42000 Key doesn't exist in table",
            )?;
            self.check_visibility(name)?;
            if *visible {
                options.hidden_indexes.remove(name);
            } else {
                options.hidden_indexes.insert(name.clone());
            }
        }
        for new in renames.values() {
            require(
                remaining.insert(new.value.to_ascii_lowercase()),
                "1061 42000 Duplicate key name",
            )?;
        }
        options.prefixes = std::mem::take(&mut options.prefixes)
            .into_iter()
            .filter(|((key, _), _)| !dropped.contains(key))
            .map(|((key, field), len)| {
                let name = renames
                    .get(&key)
                    .map_or(key, |n| n.value.to_ascii_lowercase());
                ((name, field), len)
            })
            .collect();
        options.hidden_indexes = options
            .hidden_indexes
            .iter()
            .filter(|n| !dropped.contains(*n))
            .map(|n| {
                renames
                    .get(n)
                    .map_or_else(|| n.clone(), |id| id.value.to_ascii_lowercase())
            })
            .collect();
        options
            .hidden_indexes
            .extend(changes.hidden_indexes.iter().cloned());

        // Materialize inline UNIQUE when an operation needs a separate name
        // or index option. The column's other attributes stay in place.
        for col in &mut c.columns {
            let name = col.name.value.to_ascii_lowercase();
            if !dropped.contains(&name)
                && !renames.contains_key(&name)
                && !options.hidden_indexes.contains(&name)
            {
                continue;
            }
            let Some(i) = col.options.iter().position(|o| {
                matches!(
                    o.option,
                    ColumnOption::Unique {
                        is_primary: false,
                        ..
                    }
                )
            }) else {
                continue;
            };
            col.options.remove(i);
            c.constraints.push(TableConstraint::Unique {
                name: None,
                index_name: Some(col.name.clone()),
                index_type_display: KeyOrIndexDisplay::Key,
                index_type: None,
                columns: vec![col.name.clone()],
                index_options: vec![],
                characteristics: None,
                nulls_distinct: NullsDistinctOption::None,
            });
        }
        c.constraints.retain_mut(|key| {
            let Some(name) = name_of(key) else {
                return true;
            };
            if dropped.remove(&name) {
                return false;
            }
            if let Some(new) = renames.remove(&name) {
                match key {
                    TableConstraint::Index { name, .. }
                    | TableConstraint::Unique {
                        index_name: name, ..
                    } => *name = Some(new),
                    _ => unreachable!(),
                }
            }
            true
        });
        require(
            renames.is_empty() && dropped.iter().all(|n| self.spatial_keys.contains(n)),
            "unsupported index change",
        )
    }

    fn check_visibility(&self, name: &str) -> Result<()> {
        require(
            name != "primary" && self.implicit_primary.as_deref() != Some(name),
            "3522 HY000 A primary key index cannot be invisible",
        )
    }

    pub(crate) fn hide_index(&mut self, name: &str) -> Result<()> {
        self.check_visibility(name)?;
        std::rc::Rc::make_mut(&mut self.options)
            .hidden_indexes
            .insert(name.into());
        Ok(())
    }

    pub(super) fn visibility(&self, name: &str) -> &'static str {
        if self.options.hidden_indexes.contains(name) {
            "NO"
        } else {
            "YES"
        }
    }

    pub(super) fn validate_visibility(&self) -> Result<()> {
        for name in &self.options.hidden_indexes {
            require(
                self.indexes.contains_key(name),
                "1176 42000 Key doesn't exist in table",
            )?;
            self.check_visibility(name)?;
        }
        Ok(())
    }
}
