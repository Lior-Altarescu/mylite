use super::*;
use std::collections::BTreeSet;

pub(super) struct Collection {
    name: String,
    fields: Vec<Term>,
    distinct: bool,
    order: Vec<(Term, bool)>,
    separator: String,
    max_len: usize,
    cut: Option<std::rc::Rc<std::cell::Cell<Option<usize>>>>,
}

impl Collection {
    pub(super) fn bind(
        name: String,
        args: &FunctionArgumentList,
        db: &Database,
        scope: &Scope,
        params: &mut Args,
    ) -> Result<Self> {
        let distinct = args.duplicate_treatment == Some(DuplicateTreatment::Distinct);
        let arity = args.args.len();
        require(match name.as_str() {
            "COUNT" => distinct && arity > 1,
            "GROUP_CONCAT" => arity > 0,
            "JSON_ARRAYAGG" => arity == 1 && args.duplicate_treatment.is_none(),
            "JSON_OBJECTAGG" => arity == 2 && args.duplicate_treatment.is_none(),
            _ => false,
        }, "1064 42000 Invalid aggregate arguments")?;
        let mut fields = vec![];
        for arg in &args.args {
            let FunctionArg::Unnamed(FunctionArgExpr::Expr(expr)) = arg else {
                return Err("1064 42000 Expected aggregate expression".into());
            };
            fields.push(db.subterm(expr, scope, params)?);
        }
        let mut order = vec![];
        let mut separator = None;
        for clause in &args.clauses {
            require(name == "GROUP_CONCAT", "1064 42000 Invalid aggregate options")?;
            match clause {
                FunctionArgumentClause::OrderBy(keys) if order.is_empty() && separator.is_none() => {
                    for key in keys {
                        require(key.nulls_first.is_none(), "1064 42000 Invalid aggregate ordering")?;
                        let term = match ordinal(&key.expr, fields.len(), "order")? {
                            Some(i) => fields[i].clone(),
                            None => db.subterm(&key.expr, scope, params)?,
                        };
                        order.push((term, key.asc.unwrap_or(true)));
                    }
                }
                FunctionArgumentClause::Separator(Literal::SingleQuotedString(s) | Literal::DoubleQuotedString(s))
                    if separator.is_none() => separator = Some(s.clone()),
                _ => return Err("1064 42000 Invalid GROUP_CONCAT option".into()),
            }
        }
        let max_len = match db.variable("@@session.group_concat_max_len") {
            Some(Num(n)) => usize::try_from(n).unwrap_or(usize::MAX),
            _ => 1024,
        };
        Ok(Self {
            name, fields, distinct, order,
            separator: separator.unwrap_or_else(|| ",".into()),
            max_len,
            cut: db.concat_cut.clone(),
        })
    }

    pub(super) fn compute(&self, rows: &[Row]) -> Result<Cell> {
        let mut seen = BTreeSet::new();
        let mut entries = vec![];
        let mut json = document::JsonGroup::default();
        for row in rows {
            interrupt::check()?;
            let values = self.fields.iter().map(|t| t.eval(row)).collect::<Result<Row>>()?;
            if self.name == "JSON_OBJECTAGG" {
                json.push(Some(&values[0]), &values[1])?;
            } else if self.name == "JSON_ARRAYAGG" {
                json.push(None, &values[0])?;
            } else if !values.contains(&Null) && (!self.distinct || seen.insert(values.clone())) {
                if self.name == "GROUP_CONCAT" {
                    let keys = self.order.iter().map(|(t, _)| t.eval(row)).collect::<Result<Row>>()?;
                    entries.push((keys, values));
                }
            }
        }
        if self.name == "COUNT" {
            return Ok(Num(seen.len() as i64));
        }
        if matches!(self.name.as_str(), "JSON_ARRAYAGG" | "JSON_OBJECTAGG") {
            return Ok(json.finish());
        }
        if entries.is_empty() {
            return Ok(Null);
        }
        entries.sort_by(|(a, _), (b, _)| {
            for (i, (_, asc)) in self.order.iter().enumerate() {
                let cmp = a[i].cmp(&b[i]);
                if !cmp.is_eq() {
                    return if *asc { cmp } else { cmp.reverse() };
                }
            }
            std::cmp::Ordering::Equal
        });
        let mut text = String::new();
        for (i, (_, values)) in entries.into_iter().enumerate() {
            if i > 0 {
                text.push_str(&self.separator);
            }
            for value in values {
                text.push_str(&functions::string(&value));
            }
            if text.len() > self.max_len {
                if let Some(cut) = &self.cut {
                    if cut.get().is_none() {
                        cut.set(Some(i + 1));
                    }
                }
                let mut end = self.max_len;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
                break;
            }
        }
        Ok(Text(text))
    }
}
