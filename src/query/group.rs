use super::*;
use std::ops::ControlFlow;

// Replace aggregates in a scalar expression with internal slots. Consume
// arguments during the original traversal, including placeholders before
// and between aggregates. Subqueries have independent aggregate scopes.
struct Extract<'a, 'b> {
    db: &'a Database,
    scope: &'a Scope,
    args: Args<'b>,
    scalar: Vec<Value>,
    parts: Vec<(String, Output)>,
    depth: usize,
    restore_case: Option<Expr>,
    bind_literals: bool,
}
impl VisitorMut for Extract<'_, '_> {
    type Break = String;
    fn pre_visit_query(&mut self, _: &mut Query) -> ControlFlow<String> {
        self.depth += 1;
        ControlFlow::Continue(())
    }
    fn post_visit_query(&mut self, _: &mut Query) -> ControlFlow<String> {
        self.depth -= 1;
        ControlFlow::Continue(())
    }
    fn post_visit_expr(&mut self, e: &mut Expr) -> ControlFlow<String> {
        if let Some(case) = self.restore_case.take() {
            *e = case;
        }
        ControlFlow::Continue(())
    }
    fn pre_visit_expr(&mut self, e: &mut Expr) -> ControlFlow<String> {
        // The AST stores all WHEN conditions separately from the THEN arms.
        // Traverse pairs in SQL order and skip the default second traversal.
        if let Expr::Case { operand, conditions, results, else_result } = e {
            VisitMut::visit(operand, self)?;
            for (when, then) in conditions.iter_mut().zip(results) {
                VisitMut::visit(when, self)?;
                VisitMut::visit(then, self)?;
            }
            VisitMut::visit(else_result, self)?;
            self.restore_case = Some(std::mem::replace(e, Expr::Value(Literal::Null)));
            return ControlFlow::Continue(());
        }
        if matches!(e, Expr::Value(Literal::Placeholder(p)) if p == "?") {
            let Some(v) = self.args.next() else {
                return ControlFlow::Break("missing parameter".into());
            };
            if self.bind_literals {
                // A shared definition may be reused multiple times. Replace
                // parameter nodes, never interpolate their contents into SQL.
                *e = Expr::Value(match v {
                    Value::Null => Literal::Null,
                    Value::Bool(b) => Literal::Number(i64::from(*b).to_string(), false),
                    Value::Number(n) => Literal::Number(n.to_string(), false),
                    Value::String(t) => Literal::SingleQuotedString(t.clone()),
                    _ => return ControlFlow::Break("unsupported window parameter".into()),
                });
            } else {
                self.scalar.push(v.clone());
            }
        }
        if self.bind_literals {
            return ControlFlow::Continue(());
        }
        if let Expr::Function(f) = e {
            let name = f.name.to_string().to_ascii_uppercase();
            if self.depth == 0 && (f.over.is_some() || is_aggregate(&name) || name == "GROUPING") {
                let slot = format!("\0aggregate{}", self.parts.len());
                let output = match Output::direct(e, self.scope, self.db, &mut self.args) {
                    Ok(value) => value,
                    Err(err) => return ControlFlow::Break(err),
                };
                self.parts.push((slot.clone(), output));
                *e = Expr::Identifier(Ident::new(slot));
            }
        }
        ControlFlow::Continue(())
    }
}

pub(super) fn bind_keys(spec: &mut WindowSpec, scope: &Scope, db: &Database, args: &mut Args) -> Result<()> {
    let mut binder = Extract {
        db, scope, args: args.clone(), scalar: vec![], parts: vec![],
        depth: 0, restore_case: None, bind_literals: true,
    };
    for expr in spec.partition_by.iter_mut().chain(spec.order_by.iter_mut().map(|o| &mut o.expr)) {
        if let ControlFlow::Break(err) = VisitMut::visit(expr, &mut binder) {
            return Err(err);
        }
    }
    *args = binder.args;
    Ok(())
}

fn extract<'a, 'b>(
    e: &mut Expr, scope: &'a Scope, db: &'a Database, args: &mut Args<'b>,
) -> Result<Extract<'a,'b>> {
    let mut binder = Extract { db, scope, args: args.clone(), scalar: vec![], parts: vec![], depth: 0, restore_case: None, bind_literals: false };
    if let ControlFlow::Break(err) = VisitMut::visit(e, &mut binder) {
        return Err(err);
    }
    *args = binder.args.clone();
    Ok(binder)
}

impl Output {
    pub(super) fn parse(e: &Expr, scope: &Scope, db: &Database, args: &mut Args) -> Result<Self> {
        if matches!(e, Expr::Function(f) if f.over.is_some() || is_aggregate(&f.name.to_string().to_ascii_uppercase())) {
            return Self::direct(e, scope, db, args);
        }
        if visit_expressions(e, |x| {
            if let Expr::Function(f) = x {
                let name = f.name.to_string().to_ascii_uppercase();
                if f.over.is_some() || is_aggregate(&name) || name == "GROUPING" {
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        }).is_continue() {
            return Self::direct(e, scope, db, args);
        }
        let mut expr = e.clone();
        let bound = extract(&mut expr, scope, db, args)?;
        if bound.parts.is_empty() {
            return Self::direct(e, scope, db, &mut bound.scalar.iter());
        }
        let mut input = scope.clone();
        input.extend(bound.parts.iter().map(|(n, _)| (String::new(), n.clone())));
        let term = db.subterm(&expr, &input, &mut bound.scalar.iter())?;
        Ok(Self::Formula(term, bound.parts.into_iter().map(|(_, o)| o).collect()))
    }

    pub(super) fn resolve_group(
        &mut self, scope: &Scope, keys: &[Term], exprs: &[Expr], rollup: bool, determined: &[bool],
    ) -> Result<()> {
        match self {
            Self::Formula(term, parts) => {
                for i in 0..scope.len() {
                    require(determined[i] || !term.references(i),
                        "1055 42000 Column missing from GROUP BY")?;
                }
                for part in parts {
                    part.resolve_group(scope, keys, exprs, rollup, determined)?;
                }
            }
            Self::Grouping(inputs, indices) => {
                require(rollup, "3580 HY000 GROUPING requires WITH ROLLUP")?;
                for expr in inputs {
                    let field = col(scope, expr).ok();
                    let i = exprs.iter().position(|e| e == expr)
                        .or_else(|| keys.iter().position(|t| matches!(t, Term::Field(i) if Some(*i)==field)))
                        .ok_or("3580 HY000 GROUPING argument is not in GROUP BY")?;
                    indices.push(i);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

pub(super) fn having(
    expr: &Expr, outputs: &mut Vec<(String, Output)>, scope: &Scope,
    determined: &[bool], db: &Database, args: &mut Args,
) -> Result<Term> {
    let mut expr = expr.clone();
    let bound = extract(&mut expr, scope, db, args)?;
    require(!bound.parts.iter().any(|(_, o)| analytic::has_window(o)),
        "3593 HY000 Window function in HAVING")?;
    outputs.extend(bound.parts);
    let mut input: Scope = outputs.iter().map(|(n,_)| (String::new(),n.clone())).collect();
    // HAVING can reference an omitted column determined by the group.
    // Only carry fields actually mentioned in the predicate.
    let visible = input.len();
    let mut needed = std::collections::BTreeSet::new();
    let progress = visit_expressions(&expr, |e| {
        match e {
            Expr::Identifier(id) if !input.iter().any(|(_, n)| n.eq_ignore_ascii_case(&id.value)) => {}
            Expr::CompoundIdentifier(_) => {}
            _ => return ControlFlow::Continue(()),
        }
        match col(scope, e) {
            Ok(i) if determined[i] => { needed.insert(i); }
            Err(err) if err.starts_with("1052 ") => return ControlFlow::Break(err),
            _ => {}
        }
        ControlFlow::Continue(())
    });
    if let ControlFlow::Break(err) = progress { return Err(err); }
    for i in needed {
        let (owner,name) = &scope[i];
        if let Some(j) = outputs[..visible].iter().position(|(label,o)|
            matches!(o,Output::Field(k) if *k==i) && label.eq_ignore_ascii_case(name)) {
            input[j].0 = owner.clone();
        } else {
            let mut owner = owner.clone();
            if !owner.starts_with('\0') && input[..visible].iter().any(|(_,n)| n.eq_ignore_ascii_case(name)) {
                owner.insert(0,'\0');
            }
            input.push((owner,name.clone()));
            outputs.push((String::new(),Output::Field(i)));
        }
    }
    db.subterm(&expr, &input, &mut bound.scalar.iter())
}

pub(super) fn keys(exprs: &[Expr]) -> Result<(Vec<Expr>, bool)> {
    if let [Expr::Function(f)] = exprs {
        if f.name.to_string().eq_ignore_ascii_case("rollup") {
            let FunctionArguments::List(args) = &f.args else { return Err("invalid ROLLUP".into()) };
            require(!args.args.is_empty() && args.clauses.is_empty() && args.duplicate_treatment.is_none(),
                "1064 42000 Invalid ROLLUP")?;
            let keys = args.args.iter().map(|arg| match arg {
                FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Ok(e.clone()),
                _ => Err("1064 42000 Invalid rollup key".to_string()),
            }).collect::<Result<_>>()?;
            return Ok((keys,true));
        }
    }
    Ok((exprs.to_vec(),false))
}

// Keep one contiguous copy of the sorted input. A subtotal includes every
// original row under its prefix, so averages and DISTINCT can be recomputed.
pub(super) fn roll_up(
    groups: BTreeMap<Row,Vec<Row>>, width: usize,
    mut emit: impl FnMut(&[Row], usize) -> Result<()>,
) -> Result<()> {
    let mut starts = vec![0; width];
    let mut rows = vec![];
    let mut iter = groups.into_iter().peekable();
    while let Some((key, group)) = iter.next() {
        emit(&group, width)?;
        rows.extend(group);
        let first = iter.peek().map_or(0, |(next,_)| {
            key.iter().zip(next).take_while(|(a,b)| a == b).count() + 1
        });
        for keep in (first..width).rev() {
            emit(&rows[starts[keep]..], keep)?;
            starts[keep] = rows.len();
        }
    }
    Ok(())
}
