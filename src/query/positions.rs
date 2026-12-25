use super::*;

pub(super) fn unwrap(mut e: &Expr) -> &Expr {
    while let Expr::Nested(inner)
    | Expr::UnaryOp {
        op: UnaryOperator::Plus,
        expr: inner,
    } = e
    {
        e = inner;
    }
    e
}

// Positions count expanded SELECT items, never the auxiliary outputs added
// for HAVING and ORDER BY. A decimal literal is a constant, not a position.
pub(crate) fn ordinal(e: &Expr, width: usize, clause: &str) -> Result<Option<usize>> {
    let Expr::Value(Literal::Number(n, _)) = unwrap(e) else {
        return Ok(None);
    };
    if !n.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    let i = n.parse::<usize>().unwrap_or(0);
    if i == 0 || i > width {
        return Err(format!("1054 42S22 Unknown column '{n}' in '{clause}'"));
    }
    Ok(Some(i - 1))
}

pub(super) fn selected(
    e: &Expr,
    outputs: &[(String, Output)],
    clause: &str,
) -> Result<Option<usize>> {
    let Expr::Identifier(name) = e else {
        return ordinal(e, outputs.len(), clause);
    };
    let mut hits = outputs
        .iter()
        .enumerate()
        .filter(|(_, (n, _))| n.eq_ignore_ascii_case(&name.value));
    let Some((i, (_, first))) = hits.next() else {
        return Ok(None);
    };
    for (_, (_, other)) in hits {
        if !matches!((first,other),(Output::Field(a),Output::Field(b)) if a==b) {
            return Err(format!(
                "1052 23000 Column '{name}' in {clause} is ambiguous"
            ));
        }
    }
    Ok(Some(i))
}

#[derive(Default)]
pub(super) struct Keys {
    pub fields: Vec<usize>,
    pub scalars: Vec<usize>,
    expressions: Vec<Term>,
}

impl Keys {
    pub fn bind(
        exprs: &[Expr],
        outputs: &[(String, Output)],
        sources: &[(usize, &Expr)],
        scope: &Scope,
        db: &Database,
        args: &mut Args,
    ) -> Result<Self> {
        let mut keys = Self::default();
        for expr in exprs {
            let e = unwrap(expr);
            // GROUP BY prefers input columns. ORDER BY resolves SELECT aliases first.
            if matches!(e, Expr::Identifier(_) | Expr::CompoundIdentifier(_)) {
                match col(scope, e) {
                    Ok(i) => {
                        keys.fields.push(i);
                        continue;
                    }
                    Err(err) if err.starts_with("1054") && matches!(e, Expr::Identifier(_)) => (),
                    Err(err) => return Err(err),
                }
            }
            if let Some(index) = selected(e, outputs, "group statement")? {
                let (name, out) = &outputs[index];
                match out {
                    Output::Field(i) => keys.fields.push(*i),
                    Output::Scalar(t) => {
                        keys.scalars.push(index);
                        keys.expressions.push(t.clone());
                    }
                    Output::Constant(_) => (),
                    _ => return Err(format!("1056 42000 Can't group on '{name}'")),
                }
            } else {
                grouped::check_filter(e, &[])?;
                if grouped::is_aggregate(e) {
                    return Err("1111 HY000 Invalid use of group function".into());
                }
                keys.expressions.push(db.subterm(e, scope, args)?);
                // Separate parameter markers are independent, even when bound
                // to equal values. Only reuse a literal expression verbatim.
                if !grouped::parameterized(e) {
                    keys.scalars.extend(
                        sources
                            .iter()
                            .filter_map(|(i, s)| (unwrap(s) == e).then_some(*i)),
                    );
                }
            }
        }
        Ok(keys)
    }
    pub fn values(&self, row: &Row) -> Result<Row> {
        let mut key = Vec::with_capacity(self.fields.len() + self.expressions.len());
        key.extend(self.fields.iter().map(|i| row[*i].clone()));
        for term in &self.expressions {
            key.push(term.eval(row)?);
        }
        Ok(key)
    }
}
