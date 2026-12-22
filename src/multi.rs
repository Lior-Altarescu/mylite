// Resolve targets the same way for grants, table locks and execution.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

pub(super) fn factors(from: &TableWithJoins) -> impl Iterator<Item = &TableFactor> {
    std::iter::once(&from.relation).chain(from.joins.iter().map(|j| &j.relation))
}

pub(super) fn target(
    index: usize,
    factor: &TableFactor,
    set: Option<&[Assignment]>,
    delete: &[ObjectName],
) -> bool {
    let Ok((_, alias)) = relation(factor) else { return false };
    if let Some(assignments) = set {
        return assignments.iter().any(|a| match &a.target {
            AssignmentTarget::ColumnName(n) => match n.0.as_slice() {
                [_] => index == 0,
                [.., owner, _] => owner.value == alias,
                _ => false,
            },
            _ => false,
        });
    }
    if delete.is_empty() {
        index == 0
    } else {
        delete.iter().any(|n| matches!(n.0.as_slice(), [id] if id.value == alias))
    }
}

struct Target {
    key: String,
    start: usize,
    id_at: usize,
    edits: Vec<(usize, Term, bool)>,
    ids: Vec<u64>,
    matches: BTreeMap<u64, Rc<Row>>,
}

impl Database {
    pub(super) fn joined_write(
        &mut self,
        from: TableWithJoins,
        set: Option<Vec<Assignment>>,
        delete: &[ObjectName],
        filter: Option<Expr>,
        args: &mut Args,
    ) -> Result<Value> {
        let deleting = set.is_none();
        let mut targets = vec![];
        let mut seen = BTreeSet::new();
        let (key, alias) = self.resolve_table(&from.relation)?;
        let owner = if matches!(&from.relation, TableFactor::Table { alias: Some(_), .. }) {
            alias
        } else {
            key.clone()
        };
        let first = self.table(&key)?;
        let mut scope = first.scope(&owner);
        let mut hidden: Vec<_> = (0..scope.len()).map(|i| first.hidden(i)).collect();
        let mut star: Vec<_> = (0..scope.len()).collect();
        let mut rows = vec![];
        for (index, factor) in factors(&from).enumerate() {
            let track = target(index, factor, set.as_deref(), delete);
            let start = if index == 0 { 0 } else { scope.len() };
            if index == 0 {
                if track {
                    scope.push(("\0".into(), "\0row_id".into()));
                    hidden.push(true);
                }
                for (&id, values) in first.rows.iter() {
                    interrupt::check()?;
                    let mut row = values.clone();
                    if track {
                        row.push(Cell::Unsigned(id));
                    }
                    rows.push(row);
                }
            } else {
                rows = self.join_source(rows, &mut scope, &mut hidden, &mut star, factor,
                    &from.joins[index-1].join_operator, args, track, None)?;
            }
            if track {
                let (key, _) = self.resolve_table(factor)?;
                self.table(&key)?;
                require(seen.insert(key.clone()), "Not allowed to change one table through multiple aliases")?;
                targets.push(Target {
                    key, start, id_at: scope.len()-1, edits: vec![],
                    ids: vec![], matches: BTreeMap::new(),
                });
            }
        }
        require(!targets.is_empty() && (!deleting || targets.len() == delete.len()),
            "1109 42S02 Unknown table in joined write")?;
        let check = |name: &ObjectName| {
            if self.table_key(name).is_ok_and(|n| seen.contains(&n)) {
                std::ops::ControlFlow::Break(())
            } else {
                std::ops::ControlFlow::Continue(())
            }
        };
        require(visit_relations(&set, check).is_continue() && visit_relations(&filter, check).is_continue(),
            "1093 HY000 Cannot specify target table for update in FROM clause")?;

        // Bind assignments once in SQL order, even if targets are interleaved.
        for a in set.unwrap_or_default() {
            let AssignmentTarget::ColumnName(n) = a.target else { return Err("expected column".into()) };
            let field = match n.0.as_slice() {
                [id] => col(&scope, &Expr::Identifier(id.clone()))?,
                _ => col(&scope, &Expr::CompoundIdentifier(n.0))?,
            };
            let target = targets.iter_mut().find(|t| (t.start..t.id_at).contains(&field))
                .ok_or("1054 42S22 Qualify the joined target column")?;
            let default = self.table(&target.key)?.assignment_default(field-target.start, &a.value)?;
            let local = default.is_some();
            let term = match default {
                Some(value) => value,
                None => self.subterm(&a.value, &scope, args)?,
            };
            target.edits.push((field, term, local));
        }
        let test = match filter {
            Some(e) => self.subterm(&e, &scope, args)?,
            None => Term::Const(Cell::Num(1)),
        };
        for row in rows {
            if !test.matches(&row)? {
                continue;
            }
            let row = Rc::new(row);
            for target in &mut targets {
                // An unmatched side of an outer join has no physical row.
                let Cell::Unsigned(id) = row[target.id_at] else { continue };
                if let std::collections::btree_map::Entry::Vacant(slot) = target.matches.entry(id) {
                    target.ids.push(id);
                    slot.insert(row.clone());
                }
            }
        }
        let mut affected = 0;
        let mut changed = 0;
        for t in targets {
            let event = if deleting { "DELETE" } else { "UPDATE" };
            let result = self.write_rows(t.key, event, |table, touched, before, diag| {
                table.apply_batch(&t.ids, deleting, touched, before, diag, |id, old| {
                    if deleting {
                        return Ok(old.clone());
                    }
                    let mut row = (*t.matches[&id]).clone();
                    for (field, term, local) in &t.edits {
                        let input = if *local { &row[t.start..t.id_at] } else { &row[..] };
                        row[*field] = term.eval(input)?;
                    }
                    Ok(row[t.start..t.id_at].to_vec())
                })
            })?;
            affected += result["affectedRows"].as_u64().unwrap_or(0);
            changed += result["changedRows"].as_u64().unwrap_or(0);
        }
        let mut result = json!({"affectedRows": affected});
        if !deleting {
            result["changedRows"] = json!(changed);
        }
        Ok(result)
    }
}
