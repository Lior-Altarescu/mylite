use super::*;
use BinaryOperator as Op;
use Term::{Binary, Const, Field, IsNull};

// A key fixed by a conjunction can be completed by grouped fields. Never
// infer uniqueness from an OR branch, an observed row count, or a nullable
// unique key unless the filter excludes NULL.
struct Facts {
    known: Vec<bool>,
    required: Vec<bool>,
    equal: Vec<(usize, usize)>,
}

impl Facts {
    fn filter(&mut self, filter: &Term, columns: &[Column]) {
        match filter {
            Binary(left, Op::And, right) => {
                self.filter(left, columns);
                self.filter(right, columns);
            }
            Binary(left, op, right) if matches!(op, Op::Eq | Op::NotEq | Op::Gt | Op::GtEq | Op::Lt | Op::LtEq) => {
                for side in [left, right] {
                    if let Field(i) = side.as_ref() {
                        self.required[*i] = true;
                    }
                }
                if *op != Op::Eq {
                    return;
                }
                match (left.as_ref(), right.as_ref()) {
                    (Field(i), Const(v)) | (Const(v), Field(i)) if *v != Null => {
                        // Numeric coercion of text can match several different
                        // strings, even if the column has a unique index.
                        if numbers::bounds(&columns[*i].kind).is_some() || matches!(v, Text(_) | Collated(_)) {
                            self.known[*i] = true;
                        }
                    }
                    (Field(i), Field(j)) => {
                        let (a,b) = (&columns[*i], &columns[*j]);
                        if (a.kind == b.kind && a.collation == b.collation)
                            || (numbers::bounds(&a.kind).is_some() && numbers::bounds(&b.kind).is_some()) {
                            self.equal.push((*i,*j));
                        }
                    }
                    _ => {}
                }
            }
            IsNull(expr, true) => {
                if let Field(i) = expr.as_ref() {
                    self.required[*i] = true;
                }
            }
            _ => {}
        }
    }
}

// A complete unique key determines the rest of its own relation. The
// positions below belong to the physical join scope, even for USING keys.
struct Relation {
    columns: std::ops::Range<usize>,
    keys: Vec<Vec<usize>>,
}

struct OuterRule {
    preserved: Vec<usize>,
    targets: Vec<usize>,
}

#[derive(Default)]
pub(crate) struct JoinFacts {
    columns: Vec<Column>,
    relations: Vec<Relation>,
    equalities: Vec<Term>,
    outer: Vec<(std::ops::Range<usize>, Term)>,
    unsupported: bool,
    virtual_first: bool,
}

impl JoinFacts {
    fn relation(&mut self, table: &Table) {
        let start = self.columns.len();
        self.columns.extend_from_slice(&table.columns);
        self.relations.push(Relation {
            columns: start..self.columns.len(),
            keys: table.indexes.values()
                .filter(|idx| idx.unique && idx.expression.is_none() && !idx.fields.is_empty()
                    && idx.prefixes.iter().all(Option::is_none))
                .map(|idx| idx.fields.iter().map(|i| start+i).collect()).collect(),
        });
    }

    pub fn new(first: &Table) -> Self {
        let mut facts = Self::default();
        facts.virtual_first = first.definition.is_none();
        facts.relation(first);
        facts
    }

    pub fn skip(&mut self) {
        self.unsupported = true;
    }

    pub fn add(&mut self, table: &Table, op: &JoinOperator, test: &Term) {
        if self.unsupported { return; }
        let start = self.columns.len();
        // Virtual tables have placeholder types, so a cross-source equality
        // cannot prove that coercion preserves a unique key.
        if table.definition.is_none() || self.virtual_first {
            self.skip();
            return;
        }
        self.relation(table);
        match op {
            JoinOperator::LeftOuter(_) => self.outer.push((start..self.columns.len(), test.clone())),
            JoinOperator::RightOuter(_) if self.relations.len() == 2 => {
                self.outer.push((0..start, test.clone()));
            }
            JoinOperator::RightOuter(_) => self.skip(),
            JoinOperator::Inner(_) => self.equalities.push(test.clone()),
            _ => {}
        }
    }

    pub fn determine(&self, known: Vec<bool>, filter: &Term) -> Vec<bool> {
        if self.unsupported || known.len() != self.columns.len() {
            return known;
        }
        let mut facts = Facts {
            known,
            required: self.columns.iter().map(|c| c.required).collect(),
            equal: vec![],
        };
        facts.filter(filter, &self.columns);
        for test in &self.equalities {
            facts.filter(test, &self.columns);
        }
        let mut rules = vec![];
        for (weak, test) in &self.outer {
            // An unmatched row has NULLs on the optional side. Do not infer
            // facts in reverse, or assume a match when another preserved
            // column used by ON can vary within this group.
            let mut local = Facts {
                known: vec![false; self.columns.len()],
                required: vec![false; self.columns.len()],
                equal: vec![],
            };
            local.filter(test, &self.columns);
            let mut targets = vec![];
            for i in weak.clone() {
                facts.required[i] |= local.required[i];
                if local.known[i] { targets.push(i); }
            }
            for (a,b) in local.equal {
                match (weak.contains(&a), weak.contains(&b)) {
                    (true,false) => targets.push(a),
                    (false,true) => targets.push(b),
                    (true,true) => facts.equal.push((a,b)),
                    _ => {}
                }
            }
            if !targets.is_empty() && simple_condition(test) {
                let preserved = (0..self.columns.len())
                    .filter(|i| !weak.contains(i) && test.references(*i)).collect();
                rules.push(OuterRule { preserved, targets });
            }
        }
        facts.close(&self.relations, &rules);
        facts.known
    }
}

fn simple_condition(term: &Term) -> bool {
    match term {
        Field(_) | Const(_) => true,
        Binary(a, _, b) => simple_condition(a) && simple_condition(b),
        IsNull(v, _) => simple_condition(v),
        _ => false,
    }
}

impl Facts {
    fn close(&mut self, relations: &[Relation], rules: &[OuterRule]) {
        // A join chain can alternate between an equality and a unique key
        // several times. Every pass either learns another field or stops.
        loop {
            let mut changed = false;
            for &(a,b) in &self.equal {
                if self.known[a] != self.known[b] {
                    self.known[a] = true;
                    self.known[b] = true;
                    changed = true;
                }
            }
            for rule in rules {
                if rule.preserved.iter().all(|&i| self.known[i]) {
                    for &i in &rule.targets {
                        changed |= !self.known[i];
                        self.known[i] = true;
                    }
                }
            }
            for rel in relations {
                if rel.keys.iter().any(|key| key.iter().all(|&i| self.required[i] && self.known[i])) {
                    for i in rel.columns.clone() {
                        changed |= !self.known[i];
                        self.known[i] = true;
                    }
                }
            }
            if !changed { break; }
        }
    }
}

impl Table {
    pub(crate) fn dependencies(&self, known: Vec<bool>, filter: &Term) -> Vec<bool> {
        JoinFacts::new(self).determine(known, filter)
    }
}
