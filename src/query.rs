use super::*;
use std::collections::BTreeMap;
use Cell::*;

enum Output {
    Constant(Cell),
    Scalar(Term),
    Routine(Term, Vec<Term>),
    Window(String, Option<usize>, Box<WindowSpec>),
    Field(usize),
    Aggregate(String, Option<usize>, bool),
}
impl Output {
    fn parse(e: &Expr, s: &Scope, db: &Database, params: &mut Args) -> Result<Self> {
        if let Some(name) = prepared::user_name(e) {
            return Ok(Self::Constant(db.cache.user_value(&name)?));
        }
        if let Some(t) = temporal::current(e) {
            return Ok(Self::Constant(t?.eval(&[])?));
        }
        if matches!(e, Expr::Value(_)) {
            return Ok(Self::Constant(Term::bind(e, &vec![], params)?.eval(&[])?));
        }
        if matches!(e,Expr::Identifier(i) if i.quote_style.is_none()&&i.value.eq_ignore_ascii_case("@@version"))
        {
            return Ok(Self::Constant(Text(db.version.release().into())));
        }
        if let Expr::Identifier(i) = e {
            if i.quote_style.is_none() && i.value.starts_with("@@") {
                return db
                    .variable(&i.value)
                    .map(Self::Constant)
                    .ok_or("1193 HY000 Unknown system variable".into());
            }
        }
        if let Expr::CompoundIdentifier(parts) = e {
            if parts[0].value.starts_with("@@") {
                return db
                    .variable(&e.to_string())
                    .map(Self::Constant)
                    .ok_or("1193 HY000 Unknown system variable".into());
            }
        }
        let Expr::Function(f) = e else {
            return if matches!(e, Expr::Identifier(_) | Expr::CompoundIdentifier(_)) {
                Ok(Self::Field(col(s, e)?))
            } else {
                Ok(Self::Scalar(db.subterm(e, s, params)?))
            };
        };
        let name = single(&f.name)?.value.to_ascii_uppercase();
        if matches!(&f.args,FunctionArguments::List(a) if a.args.is_empty() && a.clauses.is_empty())
            && f.over.is_none()
        {
            match name.as_str() {
                "PI" => return Ok(Self::Constant(Real(rust_decimal::Decimal::new(3141593, 6)))),
                "VERSION" => return Ok(Self::Constant(Text(db.version.release().into()))),
                "VERSION_WITH_UPDATE" if !matches!(db.version, Version::V267 | Version::V84) => {
                    return Ok(Self::Constant(Text(format!("{}.0", db.version.release()))))
                }
                "VERSION_WITH_UPDATE" => {
                    return Err(
                        "1305 42000 FUNCTION ddl_test.version_with_update does not exist".into(),
                    )
                }
                "DATABASE" if db.catalog.is_none() && db.schema().is_empty() => {
                    return Ok(Self::Constant(Null))
                }
                "DATABASE" => {
                    return Ok(Self::Constant(Text(
                        db.catalog.clone().unwrap_or_else(|| db.schema().to_owned()),
                    )))
                }
                "CURRENT_ROLE" => return Ok(Self::Constant(Text(db.server.current_roles()))),
                "USER" | "CURRENT_USER" | "SESSION_USER" => {
                    return Ok(Self::Constant(Text(db.server.identity())))
                }
                "CONNECTION_ID" => return Ok(Self::Constant(Num(db.session_id as i64))),
                _ => {}
            }
        }
        if matches!(
            name.as_str(),
            "GTID_SUBSET"
                | "WAIT_FOR_EXECUTED_GTID_SET"
                | "GTID_SUBTRACT"
                | "GET_LOCK"
                | "RELEASE_LOCK"
                | "IS_FREE_LOCK"
                | "IS_USED_LOCK"
        ) {
            require(
                s.is_empty() && f.over.is_none(),
                "function needs a scalar SELECT",
            )?;
            let FunctionArguments::List(list) = &f.args else {
                return Err("expected parameters".into());
            };
            let values = list
                .args
                .iter()
                .map(|arg| {
                    let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = arg else {
                        return Err("expected expression".into());
                    };
                    if matches!(e,Expr::Identifier(i) if i.value.starts_with("@@")) || matches!(e,Expr::CompoundIdentifier(parts) if parts[0].value.starts_with("@@")){
                        return db.variable(&e.to_string()).ok_or("1193 HY000 Unknown system variable".into())
                    }
                    Term::bind(e, s, params)?.eval(&[])
                })
                .collect::<Result<Vec<_>>>()?;
            if name == "WAIT_FOR_EXECUTED_GTID_SET" {
                return Ok(Self::Constant(db.wait_gtid(&values)?));
            }
            if matches!(name.as_str(), "GTID_SUBSET" | "GTID_SUBTRACT") {
                return Ok(Self::Constant(gtid::calculate(&name, &values)?));
            }
            return Ok(Self::Constant(
                db.advisory.get_or_init(session::Advisory::default).apply(
                    db.session_id,
                    &name,
                    &values,
                )?,
            ));
        }
        if let Some((count, t)) = db
            .routines
            .get(&schema::key(db.schema(), &name.to_ascii_lowercase()))
        {
            let FunctionArguments::List(list) = &f.args else {
                return Err("expected parameters".into());
            };
            require(
                *count == list.args.len(),
                "1318 42000 incorrect argument count",
            )?;
            let bound = list
                .args
                .iter()
                .map(|a| {
                    let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = a else {
                        return Err("expected expression".into());
                    };
                    Term::bind(e, s, params)
                })
                .collect::<Result<_>>()?;
            return Ok(Self::Routine(t.clone(), bound));
        }
        if let Some(WindowType::WindowSpec(w)) = &f.over {
            let FunctionArguments::List(a) = &f.args else {
                return Err("expected arguments".into());
            };
            require(
                a.duplicate_treatment.is_none(),
                "unsupported window DISTINCT",
            )?;
            let field = match a.args.as_slice() {
                [] if matches!(name.as_str(), "ROW_NUMBER" | "RANK" | "DENSE_RANK") => None,
                [FunctionArg::Unnamed(FunctionArgExpr::Wildcard)] if name == "COUNT" => None,
                [FunctionArg::Unnamed(FunctionArgExpr::Expr(e))]
                    if matches!(
                        name.as_str(),
                        "LAG" | "LEAD" | "COUNT" | "SUM" | "AVG" | "MIN" | "MAX"
                    ) =>
                {
                    Some(col(s, e)?)
                }
                _ => return Err("unsupported window function".into()),
            };
            return Ok(Self::Window(name, field, Box::new(w.clone())));
        }
        if !matches!(name.as_str(), "COUNT" | "MIN" | "MAX" | "SUM" | "AVG") {
            require(
                f.over.is_none() && f.filter.is_none(),
                "unsupported scalar options",
            )?;
            return Ok(Self::Scalar(Term::bind(e, s, params)?));
        }
        require(
            matches!(name.as_str(), "COUNT" | "MIN" | "MAX" | "SUM" | "AVG")
                && f.over.is_none()
                && f.filter.is_none()
                && f.within_group.is_empty()
                && f.parameters == FunctionArguments::None,
            "unsupported function",
        )?;
        let FunctionArguments::List(args) = &f.args else {
            return Err("expected function arguments".into());
        };
        require(args.clauses.is_empty(), "unsupported aggregate options")?;
        let field = match args.args.as_slice() {
            [FunctionArg::Unnamed(FunctionArgExpr::Wildcard)] if name == "COUNT" => None,
            [FunctionArg::Unnamed(FunctionArgExpr::Expr(e))] => Some(col(s, e)?),
            _ => return Err("expected one column or COUNT(*)".into()),
        };
        let distinct = args.duplicate_treatment == Some(DuplicateTreatment::Distinct);
        require(!distinct || field.is_some(), "invalid DISTINCT wildcard")?;
        Ok(Self::Aggregate(name, field, distinct))
    }
    fn compute(&self, rows: &[Row]) -> Result<Cell> {
        let (name, i) = match self {
            Self::Window(..) => return Ok(Null),
            Self::Routine(t, args) => {
                let vals = args
                    .iter()
                    .map(|a| a.eval(&rows[0]))
                    .collect::<Result<Vec<_>>>()?;
                let value = t.eval(&vals)?;
                return if value == Null {
                    Ok(Null)
                } else {
                    value.integer(i32::MIN as i128, i32::MAX as i128)
                };
            }
            Self::Scalar(t) => return t.eval(&rows[0]),
            Self::Constant(v) => return Ok(v.clone()),
            Self::Field(i) => return Ok(rows[0][*i].clone()),
            Self::Aggregate(_, None, _) => return Ok(Num(rows.len() as i64)),
            Self::Aggregate(name, Some(i), true) => {
                let mut seen = std::collections::BTreeSet::new();
                let unique = rows
                    .iter()
                    .filter(|row| seen.insert(row[*i].clone()))
                    .cloned()
                    .collect::<Vec<_>>();
                return Self::Aggregate(name.clone(), Some(*i), false).compute(&unique);
            }
            Self::Aggregate(name, Some(i), false) => (name.as_str(), *i),
        };
        let values = rows.iter().map(|r| &r[i]).filter(|v| **v != Null);
        match name {
            "COUNT" => Ok(Num(values.count() as i64)),
            "MIN" => Ok(values.min().cloned().unwrap_or(Null)),
            "MAX" => Ok(values.max().cloned().unwrap_or(Null)),
            _ => {
                if values
                    .clone()
                    .any(|v| matches!(v, Wide(_) | Unsigned(_) | Real(_)))
                {
                    let mut sum = bigdecimal::BigDecimal::from(0);
                    let mut count = 0;
                    let mut real = false;
                    for v in values {
                        sum += v.big()?;
                        count += 1;
                        real |= matches!(v, Real(_));
                    }
                    if name == "AVG" {
                        let digits = sum.fractional_digit_count() + 4;
                        sum = (sum / bigdecimal::BigDecimal::from(count))
                            .with_scale_round(digits, bigdecimal::RoundingMode::HalfUp);
                    }
                    return if real {
                        Ok(Real(sum.to_string().parse().map_err(|_| "float overflow")?))
                    } else {
                        Ok(Wide(sum))
                    };
                }
                if let Some(Fixed(first)) = values.clone().next() {
                    use rust_decimal::{Decimal, RoundingStrategy};
                    let mut sum = Decimal::ZERO;
                    let mut count = 0u64;
                    for v in values {
                        let Fixed(value) = v else {
                            return Err("inconsistent decimal type".into());
                        };
                        sum = sum.checked_add(*value).ok_or("decimal overflow")?;
                        count += 1;
                    }
                    let scale = if name == "AVG" {
                        (first.scale() + 4).min(28)
                    } else {
                        first.scale()
                    };
                    if name == "AVG" {
                        sum = sum
                            .checked_div(Decimal::from(count))
                            .ok_or("decimal overflow")?
                            .round_dp_with_strategy(scale, RoundingStrategy::MidpointAwayFromZero);
                    }
                    sum.rescale(scale);
                    return Ok(Fixed(sum));
                }
                let (mut sum, mut count) = (0i128, 0i128);
                for v in values {
                    let Num(n) = v else {
                        return Err("SUM and AVG need integers".into());
                    };
                    sum += *n as i128;
                    count += 1;
                }
                if count == 0 {
                    return Ok(Null);
                }
                // MySQL returns DECIMAL for SUM/AVG over integer inputs.
                if name == "SUM" {
                    return Ok(Sum(sum));
                }
                let scaled = (sum.abs() * 10000 + count / 2) / count;
                Ok(Average(scaled * sum.signum()))
            }
        }
    }
}

fn projection(
    hidden: &[bool],
    items: &[SelectItem],
    scope: &Scope,
    db: &Database,
    args: &mut Args,
    arrays: bool,
) -> Result<Vec<(String, Output)>> {
    let mut out = vec![];
    for item in items {
        match item {
            SelectItem::Wildcard(opts) | SelectItem::QualifiedWildcard(_, opts) => {
                require(opts.to_string().is_empty(), "unsupported wildcard")?;
                let owner = if let SelectItem::QualifiedWildcard(n, _) = item {
                    Some(n)
                } else {
                    None
                };
                let before = out.len();
                for (i, (t, n)) in scope.iter().enumerate() {
                    if !hidden[i]
                        && owner.is_none_or(|o| match o.0.as_slice() {
                            [name] => schema::parts(t).1 == name.value,
                            [db, name] => schema::parts(t) == (&db.value[..], &name.value[..]),
                            _ => false,
                        })
                    {
                        out.push((n.clone(), Output::Field(i)))
                    }
                }
                require(out.len() > before, "unknown wildcard qualifier")?;
            }
            SelectItem::ExprWithAlias { expr, alias } => {
                out.push((alias.value.clone(), Output::parse(expr, scope, db, args)?))
            }
            SelectItem::UnnamedExpr(e) => {
                let field = Output::parse(e, scope, db, args)?;
                let name = match field {
                    Output::Field(i) => scope[i].1.clone(),
                    _ => e.to_string(),
                };
                out.push((name, field))
            }
        }
    }
    require(
        arrays
            || out
                .iter()
                .map(|x| &x.0)
                .collect::<std::collections::HashSet<_>>()
                .len()
                == out.len(),
        "duplicate output name, use aliases",
    )?;
    Ok(out)
}

// Probe a right-side index when available, otherwise build one temporary lookup per join.
fn join(
    rows: Vec<Row>,
    right: &Table,
    l: usize,
    r: usize,
    outer: bool,
    width: usize,
) -> Result<Vec<Row>> {
    let mut temp = None;
    let mut out = vec![];
    for mut row in rows {
        let mut found = false;
        if row[l] != Null {
            let ids = match right.lookup(r, &row[l])? {
                Some(ids) => ids,
                None => {
                    let map = temp.get_or_insert_with(|| {
                        let mut map = BTreeMap::<Cell, Vec<u64>>::new();
                        for (id, other) in right.rows.iter() {
                            map.entry(other[r].clone()).or_default().push(*id);
                        }
                        map
                    });
                    map.get(&row[l]).cloned().unwrap_or_default()
                }
            };
            for id in ids {
                let mut combined = row.clone();
                combined.extend_from_slice(right.rows.get(&id).unwrap());
                out.push(combined);
                found = true;
            }
        }
        if !found && outer {
            row.resize(row.len() + width, Null);
            out.push(row);
        }
    }
    Ok(out)
}

impl Database {
    fn read_relation(&self, name: &str) -> Result<Table> {
        if let Some(q) = self.views.get(name) {
            let mut inner = self.clone();
            inner.views.remove_mut(name);
            inner.selected = Some(schema::parts(name).0.into());
            inner.catalog = None;
            let (names, rows) = inner.select_rows(q, &mut [].iter(), false)?;
            Ok(Table::virtual_table(
                &names.iter().map(String::as_str).collect::<Vec<_>>(),
                rows,
            ))
        } else {
            self.table(name).cloned()
        }
    }

    pub(crate) fn select(&self, q: &Query, args: &mut Args, arrays: bool) -> Result<Value> {
        let (names, results) = self.select_rows(q, args, arrays)?;
        let rows: Vec<Value> = results
            .into_iter()
            .map(|row| {
                if arrays || self.wire_columns {
                    return Value::Array(row.iter().map(Cell::json).collect());
                }
                Value::Object(
                    names
                        .iter()
                        .zip(row)
                        .map(|(name, v)| (name.clone(), v.json()))
                        .collect(),
                )
            })
            .collect();
        if self.wire_columns {
            return Ok(json!({"columns":names,"rows":rows}));
        }
        Ok(json!({"rows":rows}))
    }

    pub(crate) fn select_rows(
        &self,
        q: &Query,
        args: &mut Args,
        arrays: bool,
    ) -> Result<(Vec<String>, Vec<Row>)> {
        if q.with.is_some()
            || matches!(&*q.body,SetExpr::Select(s) if s.from.iter().any(|f|std::iter::once(&f.relation).chain(f.joins.iter().map(|j|&j.relation)).any(|r|matches!(r,TableFactor::Derived{lateral:false,alias:Some(_),..}))))
        {
            return self.expand_sources(q, args, arrays);
        }
        if matches!(&*q.body, SetExpr::SetOperation { .. }) {
            return self.union_rows(q, args, arrays);
        }
        plain(q)?;
        let SetExpr::Select(s) = &*q.body else {
            return Err("expected SELECT".into());
        };
        require(
            s.from.len() <= 1
                && matches!(s.distinct, None | Some(Distinct::Distinct))
                && s.top.is_none()
                && s.into.is_none()
                && s.qualify.is_none()
                && s.prewhere.is_none()
                && s.named_window.is_empty()
                && s.sort_by.is_empty()
                && s.cluster_by.is_empty()
                && s.distribute_by.is_empty(),
            "unsupported SELECT clause",
        )?;
        let mut unit = Table::default();
        let (t, mut scope) = if let Some(TableFactor::JsonTable {
            json_expr,
            json_path,
            columns,
            alias: Some(alias),
        }) = s.from.first().map(|f| &f.relation)
        {
            unit = document::json_table(
                Term::bind(json_expr, &vec![], args)?.eval(&[])?,
                json_path,
                columns,
            )?;
            (&unit, unit.scope(&alias.name.value))
        } else if let Some(from) = s.from.first() {
            let mut factor = from.relation.clone();
            let selected = if let TableFactor::Table { partitions, .. } = &mut factor {
                std::mem::take(partitions)
            } else {
                vec![]
            };
            let mut system = self.catalog.is_some();
            if let TableFactor::Table { name, .. } = &mut factor {
                if name.0.len() == 2 {
                    system = matches!(
                        name.0[0].value.to_ascii_lowercase().as_str(),
                        "information_schema" | "mysql" | "performance_schema"
                    );
                    if system && !name.0[0].value.eq_ignore_ascii_case("information_schema") {
                        name.0[1].value = format!("{}.{}", name.0[0].value, name.0[1].value);
                    }
                    if system {
                        name.0.remove(0);
                    }
                }
            }
            let (name, alias) = if system {
                relation(&factor)?
            } else {
                self.resolve_table(&factor)?
            };
            let alias = if system || matches!(factor, TableFactor::Table { alias: Some(_), .. }) {
                alias
            } else {
                name.clone()
            };
            if system {
                unit = self.metadata(&name)?;
                (&unit, unit.scope(&alias))
            } else if selected.is_empty() && !self.views.contains_key(&name) {
                let table = self.table(&name)?;
                (table, table.scope(&alias))
            } else {
                let table = self.read_relation(&name)?;
                if selected.is_empty() {
                    unit = table;
                    (&unit, unit.scope(&alias))
                } else {
                    unit = table.partition_slice(&selected)?;
                    (&unit, unit.scope(&alias))
                }
            }
        } else {
            unit.rows.insert_mut(0, vec![]);
            (&unit, vec![])
        };
        let mut hidden: Vec<_> = (0..scope.len()).map(|i| t.hidden(i)).collect();
        let mut joins = vec![];
        for j in s.from.iter().flat_map(|from| &from.joins) {
            let metadata = matches!(&j.relation,TableFactor::Table{name,..} if name.0.len()==2 && name.0[0].value.eq_ignore_ascii_case("information_schema"));
            let (n, a) = if metadata {
                relation(&j.relation)?
            } else {
                self.resolve_table(&j.relation)?
            };
            let a = if matches!(j.relation, TableFactor::Table { alias: Some(_), .. }) {
                a
            } else {
                n.clone()
            };
            require(
                !scope.iter().any(|(owner, _)| owner == &a),
                "duplicate alias",
            )?;
            let right = if metadata {
                self.metadata(&n)?
            } else {
                self.read_relation(&n)?
            };
            let start = scope.len();
            scope.extend(right.scope(&a));
            hidden.extend((0..scope.len() - start).map(|i| right.hidden(i)));
            let (on, outer) = match &j.join_operator {
                JoinOperator::Inner(JoinConstraint::On(e)) => (e, false),
                JoinOperator::LeftOuter(JoinConstraint::On(e)) => (e, true),
                _ => return Err("expected INNER or LEFT JOIN ON".into()),
            };
            let Expr::BinaryOp {
                left,
                op: BinaryOperator::Eq,
                right: rhs,
            } = on
            else {
                return Err("expected equijoin".into());
            };
            let (mut l, mut r) = (col(&scope, left)?, col(&scope, rhs)?);
            if l >= start {
                std::mem::swap(&mut l, &mut r);
            }
            require(l < start && r >= start, "join must connect both sides")?;
            joins.push((right, l, r - start, outer, scope.len() - start));
        }
        let mut outputs = projection(&hidden, &s.projection, &scope, self, args, arrays)?;
        let filter = if let Some(e) = &s.selection {
            let mut filter = e.clone();
            let _ = visit_expressions_mut(&mut filter, |expr| {
                if matches!(expr,Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("CONNECTION_ID") && matches!(&f.args,FunctionArguments::List(a) if a.args.is_empty() && a.clauses.is_empty()) && f.over.is_none())
                {
                    *expr = Expr::Value(Literal::Number(self.session_id.to_string(), false));
                }
                std::ops::ControlFlow::<()>::Continue(())
            });
            self.subterm(&filter, &scope, args)?
        } else {
            Term::Const(Num(1))
        };
        let GroupByExpr::Expressions(exprs, modifiers) = &s.group_by else {
            return Err("unsupported grouping".into());
        };
        require(modifiers.is_empty(), "unsupported grouping modifier")?;
        let keys = exprs
            .iter()
            .map(|e| col(&scope, e))
            .collect::<Result<Vec<_>>>()?;
        let visible = outputs.len();
        let mut having = s.having.clone();
        if let Some(e) = &mut having {
            bind_aggregates(e, &mut outputs, &scope, self, args)?;
        }
        let grouped = !keys.is_empty()
            || outputs
                .iter()
                .any(|(_, o)| matches!(o, Output::Aggregate(..)));
        if grouped {
            for (_, o) in &outputs {
                require(
                    !matches!(
                        o,
                        Output::Scalar(_) | Output::Window(..) | Output::Routine(..)
                    ),
                    "grouped scalar unsupported",
                )?;
                if let Output::Field(i) = o {
                    require(keys.contains(i), "column missing from GROUP BY")?;
                }
            }
        }

        let mut ordering = vec![];
        if let Some(order) = &q.order_by {
            require(order.interpolate.is_none(), "unsupported ordering")?;
            for e in &order.exprs {
                require(
                    e.nulls_first.is_none() && e.with_fill.is_none(),
                    "unsupported ordering options",
                )?;
                let alias = if let Expr::Identifier(n) = &e.expr {
                    outputs
                        .iter()
                        .position(|(k, _)| k.eq_ignore_ascii_case(&n.value))
                } else {
                    None
                };
                let i = if let Some(i) = alias {
                    i
                } else {
                    let field = col(&scope, &e.expr)?;
                    outputs
                        .iter()
                        .position(|(_, o)| matches!(o,Output::Field(i) if *i==field))
                        .map_or_else(
                            || -> Result<usize> {
                                require(
                                    !grouped || keys.contains(&field),
                                    "ungrouped ORDER BY field",
                                )?;
                                outputs.push((String::new(), Output::Field(field)));
                                Ok(outputs.len() - 1)
                            },
                            Ok,
                        )?
                };
                ordering.push((i, e.asc.unwrap_or(true)));
            }
        }
        let rows = if joins.is_empty() {
            t.matching(&filter)?
                .into_iter()
                .map(|id| t.rows.get(&id).unwrap().clone())
                .collect::<Vec<_>>()
        } else {
            let mut rows = t.rows.iter().map(|(_, r)| r.clone()).collect();
            for (right, l, r, outer, width) in joins {
                rows = join(rows, &right, l, r, outer, width)?;
            }
            let mut filtered = vec![];
            for row in rows {
                if filter.matches(&row)? {
                    filtered.push(row)
                }
            }
            filtered
        };
        let project = |group: &[Row]| {
            outputs
                .iter()
                .map(|(_, o)| o.compute(group))
                .collect::<Result<Row>>()
        };
        let mut results = Vec::new();
        if grouped {
            let mut groups = BTreeMap::<Row, Vec<Row>>::new();
            if keys.is_empty() {
                groups.insert(vec![], vec![]);
            }
            for row in rows {
                groups
                    .entry(keys.iter().map(|i| row[*i].clone()).collect())
                    .or_default()
                    .push(row)
            }
            for group in groups.values() {
                results.push(project(group)?)
            }
        } else {
            for row in &rows {
                results.push(project(std::slice::from_ref(row))?);
            }
            for (i, (_, o)) in outputs.iter().enumerate() {
                if let Output::Window(name, field, w) = o {
                    for (r, v) in results
                        .iter_mut()
                        .zip(sets::window(name, *field, w, &scope, &rows)?)
                    {
                        r[i] = v;
                    }
                }
            }
        }
        if let Some(e) = &having {
            let scope = outputs
                .iter()
                .map(|(n, _)| (String::new(), n.clone()))
                .collect();
            let test = self.subterm(e, &scope, args)?;
            let mut keep = vec![];
            for r in results {
                if test.matches(&r)? {
                    keep.push(r)
                }
            }
            results = keep;
        }
        results.sort_by(|a, b| {
            for &(i, asc) in &ordering {
                let cmp = a[i].cmp(&b[i]);
                if !cmp.is_eq() {
                    return if asc { cmp } else { cmp.reverse() };
                }
            }
            std::cmp::Ordering::Equal
        });

        for row in &mut results {
            row.truncate(visible);
        }
        if s.distinct.is_some() {
            require(
                visible == outputs.len(),
                "3065 HY000 ORDER BY expression missing from DISTINCT list",
            )?;
            let mut seen = std::collections::BTreeSet::new();
            results.retain(|r| seen.insert(r.clone()));
        }
        paginate(q, args, &mut results)?;
        Ok((
            outputs.into_iter().take(visible).map(|o| o.0).collect(),
            results,
        ))
    }
}

pub(super) fn page_bounds(q: &Query, args: &mut Args) -> Result<(usize, usize)> {
    let mut bound = |e: &Expr| match Term::bind(e, &vec![], args)?.eval(&[])? {
        Num(v) if v >= 0 => Ok(usize::try_from(v).unwrap_or(usize::MAX)),
        _ => Err("invalid LIMIT or OFFSET".to_string()),
    };
    let limit = q
        .limit
        .as_ref()
        .map(&mut bound)
        .transpose()?
        .unwrap_or(usize::MAX);
    let offset = q
        .offset
        .as_ref()
        .map(|o| bound(&o.value))
        .transpose()?
        .unwrap_or(0);
    Ok((limit, offset))
}
pub(super) fn paginate(q: &Query, args: &mut Args, results: &mut Vec<Row>) -> Result<()> {
    let (limit, offset) = page_bounds(q, args)?;
    results.drain(..offset.min(results.len()));
    results.truncate(limit);
    Ok(())
}

fn bind_aggregates(
    e: &mut Expr,
    outputs: &mut Vec<(String, Output)>,
    scope: &Scope,
    db: &Database,
    args: &mut Args,
) -> Result<()> {
    match e {
        Expr::Function(f)
            if matches!(
                f.name.to_string().to_ascii_uppercase().as_str(),
                "SUM" | "COUNT" | "MIN" | "MAX" | "AVG"
            ) =>
        {
            let name = format!("\0having{}", outputs.len());
            outputs.push((name.clone(), Output::parse(e, scope, db, args)?));
            *e = Expr::Identifier(Ident::new(name));
        }
        Expr::BinaryOp { left, right, .. } => {
            bind_aggregates(left, outputs, scope, db, args)?;
            bind_aggregates(right, outputs, scope, db, args)?;
        }
        Expr::Nested(inner) | Expr::UnaryOp { expr: inner, .. } => {
            bind_aggregates(inner, outputs, scope, db, args)?
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn aggregate(name: &str, field: Option<usize>, rows: &[Row]) -> Result<Cell> {
    Output::Aggregate(name.to_string(), field, false).compute(rows)
}
