use super::*;
use crate::program::{Definition, Security};

// Recompile a single definition without executing DDL. ALTER can change the
// security characteristics and trigger ordering can outlive a placement anchor.
fn routine(key: &str, kind: &str, s: &Security) -> Result<Value> {
    Ok(
        json!({"key":key,"kind":kind,"sql":s.source.as_deref().ok_or(UNSUPPORTED)?,
        "definer":s.definer,"mode":s.mode,"invoker":s.invoker,
        "access":s.access,"comment":s.comment,"deterministic":s.deterministic}),
    )
}

fn restore_security(s: &mut Security, item: &Value) -> Result<()> {
    s.definer = Some(serde_json::from_value(item["definer"].clone()).map_err(|_| INVALID)?);
    s.mode =
        serde_json::from_value(item.get("mode").ok_or(INVALID)?.clone()).map_err(|_| INVALID)?;
    s.invoker = item["invoker"].as_bool().ok_or(INVALID)?;
    s.deterministic = item["deterministic"].as_bool().ok_or(INVALID)?;
    s.comment = item["comment"].as_str().ok_or(INVALID)?.into();
    s.access = [
        "NO SQL",
        "CONTAINS SQL",
        "READS SQL DATA",
        "MODIFIES SQL DATA",
    ]
    .into_iter()
    .find(|a| Some(*a) == item["access"].as_str())
    .ok_or(INVALID)?;
    Ok(())
}

impl Database {
    pub(super) fn program_snapshot(&self) -> Result<Vec<Value>> {
        let mut programs = Vec::new();
        for (key, p) in self.procedures.iter() {
            programs.push(routine(key, "procedure", &p.security)?);
        }
        for (key, (_, _, s)) in self.routines.iter() {
            programs.push(routine(key, "function", s)?);
        }
        for (key, t) in self.triggers.iter() {
            programs.push(
                json!({"key":key,"kind":"trigger","sql":t.source.as_deref().ok_or(UNSUPPORTED)?,
                "definer":t.definer,"mode":t.mode,"table":t.table,"order":t.order}),
            );
        }
        Ok(programs)
    }

    pub(super) fn restore_programs(&mut self, items: &Value) -> Result<()> {
        let mut orders = std::collections::BTreeMap::new();
        for item in items.as_array().ok_or(INVALID)? {
            let key = item["key"].as_str().ok_or(INVALID)?;
            let (db, name) = schema::parts(key);
            require(
                (db == schema::DEFAULT || self.schemas.contains(db))
                    && !name.is_empty()
                    && !name.contains('\0')
                    && schema::key(db, name) == key,
                INVALID,
            )?;
            let mut commands = syntax::parse(item["sql"].as_str().ok_or(INVALID)?)?;
            require(commands.len() == 1, INVALID)?;
            let Some(program::Command::Program(definition, _)) = commands.pop() else {
                return Err(INVALID.into());
            };
            match (item["kind"].as_str(), definition) {
                (Some("procedure"), Definition::Define(n, mut p)) if n == name => {
                    require(!self.procedures.contains_key(key), INVALID)?;
                    restore_security(&mut p.security, item)?;
                    self.procedures.insert_mut(key.to_owned(), p);
                }
                (Some("function"), Definition::Function(n, sig, term, mut s)) if n == name => {
                    require(!self.routines.contains_key(key), INVALID)?;
                    restore_security(&mut s, item)?;
                    self.routines.insert_mut(key.to_owned(), (sig, term, s));
                }
                (Some("trigger"), Definition::Trigger(n, mut t, _)) if n == name => {
                    require(!self.triggers.contains_key(key), INVALID)?;
                    t.definer =
                        Some(serde_json::from_value(item["definer"].clone()).map_err(|_| INVALID)?);
                    t.mode = serde_json::from_value(item.get("mode").ok_or(INVALID)?.clone())
                        .map_err(|_| INVALID)?;
                    t.table = item["table"].as_str().ok_or(INVALID)?.into();
                    require(
                        schema::parts(&t.table).0 == db && self.tables.contains_key(&t.table),
                        INVALID,
                    )?;
                    t.order = serde_json::from_value(item["order"].clone()).map_err(|_| INVALID)?;
                    orders
                        .entry((t.table.clone(), t.before, t.event.clone()))
                        .or_insert_with(Vec::new)
                        .push(t.order);
                    self.triggers.insert_mut(key.to_owned(), t);
                }
                _ => return Err(INVALID.into()),
            }
        }
        for group in orders.values_mut() {
            group.sort_unstable();
            require(group.iter().copied().eq(1..=group.len()), INVALID)?;
        }
        Ok(())
    }
}
