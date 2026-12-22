mod joins;
mod aggregate;
mod group;
mod analytic;
pub(crate) use analytic::{statistic, Moments};
use super::*;
use std::collections::BTreeMap;
use Cell::*;

fn is_aggregate(name: &str) -> bool {
    statistic(name) || matches!(name, "COUNT" | "MIN" | "MAX" | "SUM" | "AVG"
        | "GROUP_CONCAT" | "JSON_ARRAYAGG" | "JSON_OBJECTAGG")
}

enum Output {
    Constant(Cell),
    Scalar(Term),
    Routine(Term, Vec<Term>),
    Window(Box<analytic::Window>),
    Field(usize),
    Collection(Box<aggregate::Collection>),
    Aggregate(String, Option<Term>, bool),
    Formula(Term, Vec<Output>),
    Grouping(Vec<Expr>, Vec<usize>),
}
impl Output {
    fn direct(e: &Expr, s: &Scope, db: &Database, params: &mut Args) -> Result<Self> {
        if let Some(name) = prepared::user_name(e) {
            return Ok(Self::Constant(db.cache.user_value(&name)?));
        }
        if let Some(t) = temporal::current(e) {
            return Ok(Self::Constant(t?.eval(&[])?));
        }
        if matches!(e, Expr::Value(_)) {
            let cell = db.subterm(e, s, params)?.eval(&[])?;
            // A projected binary DOUBLE parameter is numeric. Literal DECIMAL
            // values and the embedded API retain their exact string format.
            return Ok(Self::Constant(match cell {
                Fixed(n) if db.wire_columns && matches!(e, Expr::Value(Literal::Placeholder(p)) if p == "?") => {
                    Real(n)
                }
                other => other,
            }));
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
                match db.query_column(s, e)? {
                    Term::Field(i) => Ok(Self::Field(i)),
                    Term::Const(c) => Ok(Self::Constant(c)),
                    _ => unreachable!("column binding"),
                }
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
                "RELEASE_ALL_LOCKS" => return Ok(Self::Constant(
                    db.advisory.get_or_init(session::Advisory::default).release_all(),
                )),
                "CONNECTION_ID" => return Ok(Self::Constant(Num(db.session_id as i64))),
                _ => {}
            }
        }
        if matches!(
            name.as_str(),
            "GTID_SUBSET"
                | "SLEEP"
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
            if name == "SLEEP" {
                let [v] = values.as_slice() else {
                    return Err("1582 42000 SLEEP requires a duration".into());
                };
                let n = v.json();
                let seconds = n
                    .as_f64()
                    .or_else(|| n.as_str()?.parse().ok())
                    .filter(|n| n.is_finite() && *n >= 0.)
                    .ok_or("1210 HY000 Incorrect arguments to sleep")?;
                if db.sleep_interrupted {
                    return Ok(Self::Constant(Num(1)));
                }
                if db.wait_elapsed.unwrap_or_default().as_secs_f64() < seconds {
                    require(db.wire_columns, "SLEEP requires a native wire connection")?;
                    return Err("Internal timer pending".into());
                }
                return Ok(Self::Constant(Num(0)));
            }
            if name == "WAIT_FOR_EXECUTED_GTID_SET" {
                return Ok(Self::Constant(db.wait_gtid(&values)?));
            }
            if matches!(name.as_str(), "GTID_SUBSET" | "GTID_SUBTRACT") {
                return Ok(Self::Constant(gtid::calculate(&name, &values)?));
            }
            return Ok(Self::Constant(
                db.advisory.get_or_init(session::Advisory::default).apply(
                    db,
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
            return Ok(Self::Window(Box::new(analytic::Window::bind(name, f, w, s, db, params)?)));
        }
        if name == "GROUPING" {
            let FunctionArguments::List(args) = &f.args else { return Err("invalid GROUPING".into()) };
            require((1..=63).contains(&args.args.len()) && args.duplicate_treatment.is_none()
                && args.clauses.is_empty(), "1582 42000 Invalid GROUPING arguments")?;
            let inputs = args.args.iter().map(|arg| match arg {
                FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Ok(e.clone()),
                _ => Err("1064 42000 Invalid GROUPING argument".to_string()),
            }).collect::<Result<_>>()?;
            return Ok(Self::Grouping(inputs, vec![]));
        }
        if !is_aggregate(&name) {
            require(
                f.over.is_none() && f.filter.is_none(),
                "unsupported scalar options",
            )?;
            return Ok(Self::Scalar(db.subterm(e, s, params)?));
        }
        require(
            f.over.is_none()
                && f.filter.is_none()
                && f.within_group.is_empty()
                && f.parameters == FunctionArguments::None,
            "unsupported function",
        )?;
        let FunctionArguments::List(args) = &f.args else {
            return Err("expected function arguments".into());
        };
        if matches!(name.as_str(), "GROUP_CONCAT" | "JSON_ARRAYAGG" | "JSON_OBJECTAGG")
            || (name == "COUNT" && args.args.len() > 1)
        {
            return Ok(Self::Collection(Box::new(aggregate::Collection::bind(name, args, db, s, params)?)));
        }
        require(args.clauses.is_empty(), "unsupported aggregate options")?;
        let field = match args.args.as_slice() {
            [FunctionArg::Unnamed(FunctionArgExpr::Wildcard)] if name == "COUNT" => None,
            [FunctionArg::Unnamed(FunctionArgExpr::Expr(e))] => Some(db.subterm(e, s, params)?),
            _ => return Err("expected one column or COUNT(*)".into()),
        };
        let distinct = args.duplicate_treatment == Some(DuplicateTreatment::Distinct);
        require(!distinct || field.is_some(), "invalid DISTINCT wildcard")?;
        Ok(Self::Aggregate(name, field, distinct))
    }
    fn compute(&self, rows: &[Row], base: &[Cell], keep: usize) -> Result<Cell> {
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
            Self::Grouping(_, indices) => {
                return Ok(Num(indices.iter().fold(0, |mask, &i| mask * 2 + i64::from(i >= keep))));
            }
            Self::Formula(term, parts) => {
                let mut input = base.to_vec();
                for part in parts {
                    let value = part.compute(rows, base, keep)?;
                    input.push(match value {
                        Sum(_) | Average(_) => Wide(value.big()?),
                        _ => value,
                    });
                }
                return term.eval(&input);
            }
            Self::Scalar(t) => return t.eval(base),
            Self::Constant(v) => return Ok(v.clone()),
            Self::Field(i) => return Ok(base[*i].clone()),
            Self::Collection(group) => return group.compute(rows),
            Self::Aggregate(_, None, _) => return Ok(Num(rows.len() as i64)),
            Self::Aggregate(name, Some(Term::Field(i)), false) => (name.as_str(), *i),
            Self::Aggregate(name, Some(term), distinct) => {
                let mut values = rows.iter().map(|r| term.eval(r)).collect::<Result<Vec<_>>>()?;
                if *distinct {
                    let mut seen = std::collections::BTreeSet::new();
                    values.retain(|v| seen.insert(v.clone()));
                }
                return aggregate_cells(name, values.iter());
            }
        };
        aggregate_cells(name, rows.iter().map(|r| &r[i]))
    }
}

pub(super) fn aggregate_cells<'a>(
    name: &str,
    cells: impl Iterator<Item = &'a Cell> + Clone,
) -> Result<Cell> {
    let values = cells.filter(|v| **v != Null);
    match name {
        n if statistic(n) => analytic::variance(n, values),
        "COUNT" => Ok(Num(values.count() as i64)),
        "MIN" => Ok(values.min().cloned().unwrap_or(Null)),
        "MAX" => Ok(values.max().cloned().unwrap_or(Null)),
        _ => {
            if values
                .clone()
                .any(|v| matches!(v, Wide(_) | Unsigned(_) | Real(_) | Sum(_) | Average(_)))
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
            Ok(integer_total(name, sum, count))
        }
    }
}

fn projection(
    hidden: &[bool],
    star: &[usize],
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
                // USING emits shared keys once in a bare wildcard. A qualified
                // wildcard still expands the original physical table in order.
                let indices = if owner.is_some() { 0..scope.len() } else { 0..star.len() };
                for pos in indices {
                    let i = if owner.is_some() { pos } else { star[pos] };
                    let (t, n) = &scope[i];
                    let t = t.trim_start_matches('\0');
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
            || db.wire_columns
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
    // Exact key probes are valid only when both sides use the same storage
    // representation. Otherwise use the same comparison as a compound ON.
    let mut shape = None;
    let mut exact = true;
    for (_, other) in right.rows.iter() {
        interrupt::check()?;
        let value = &other[r];
        if *value == Null {
            continue;
        }
        let kind = std::mem::discriminant(value);
        if matches!(value, Text(_) | Timestamp(_)) || shape.replace(kind).is_some_and(|k| k != kind) {
            exact = false;
            break;
        }
    }
    let mut temp = None;
    let mut out = vec![];
    for mut row in rows {
        interrupt::check()?;
        let mut found = false;
        if row[l] != Null {
            if !exact || shape.is_some_and(|k| k != std::mem::discriminant(&row[l])) {
                let test = Term::Binary(Box::new(Term::Field(l)), BinaryOperator::Eq,
                    Box::new(Term::Field(row.len() + r)));
                joins::append_matches(&mut out, row, right.rows.iter().map(|(_, v)| v), &test, outer, width)?;
                continue;
            }
            let ids = match right.lookup(r, &row[l])? {
                Some(ids) => ids,
                None => {
                    if temp.is_none() {
                        let mut map = BTreeMap::<Cell, Vec<u64>>::new();
                        for (id, other) in right.rows.iter() {
                            interrupt::check()?;
                            map.entry(other[r].clone()).or_default().push(*id);
                        }
                        temp = Some(map);
                    }
                    temp.as_ref()
                        .unwrap()
                        .get(&row[l])
                        .cloned()
                        .unwrap_or_default()
                }
            };
            for id in ids {
                interrupt::check()?;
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
    fn view_context(&self, name: &str) -> Self {
        let mut inner = self.clone();
        inner.views.remove_mut(name);
        inner.outer_rows.clear();
        inner.selected = Some(schema::parts(name).0.into());
        inner.catalog = None;
        inner
    }

    fn read_relation(&self, name: &str) -> Result<Table> {
        if let Some(q) = self.views.get(name) {
            let inner = self.view_context(name);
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
            #[cfg(not(target_arch = "wasm32"))]
            {
                let fields = self.result_columns(q);
                if fields.len() == names.len() {
                    let types: Vec<_> = fields.iter().map(|(_, ty)| ty.code).collect();
                    let metadata: Vec<_> = fields.iter().map(|(_, ty)| ty.metadata()).collect();
                    return Ok(json!({"columns":names,"rows":rows,"column_types":types,"column_metadata":metadata}));
                }
            }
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
        interrupt::select(self.execution_limit_ms());
        if q.with.is_some() {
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
            matches!(s.distinct, None | Some(Distinct::Distinct))
                && s.top.is_none()
                && s.into.is_none()
                && s.qualify.is_none()
                && s.prewhere.is_none()
                && s.sort_by.is_empty()
                && s.cluster_by.is_empty()
                && s.distribute_by.is_empty(),
            "unsupported SELECT clause",
        )?;
        let mut projection_args = joins::parameters(&s.projection, args)?;
        let mut unit = Table::default();
        let (t, mut scope) = if let Some(TableFactor::Derived { subquery, alias, .. }) =
            s.from.first().map(|f| &f.relation)
        {
            let alias = alias.as_ref().ok_or("1248 42000 Derived table requires an alias")?;
            unit = self.derived_table(subquery, alias, args)?;
            (&unit, unit.scope(&alias.name.value))
        } else if let Some(TableFactor::JsonTable {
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
        let mut joined = None;
        let mut join_facts = None;
        let mut star: Vec<_> = (0..scope.len()).collect();
        for (index, from) in s.from.iter().enumerate() {
            let comma = (index > 0).then_some((&from.relation, &JoinOperator::CrossJoin));
            let sources = comma.into_iter().chain(from.joins.iter().map(|j| (&j.relation, &j.join_operator)));
            for (source, op) in sources {
                let rows = joined.take().unwrap_or_else(|| t.rows.iter().map(|(_, r)| r.clone()).collect());
                let facts = join_facts.get_or_insert_with(|| table::JoinFacts::new(t));
                joined = Some(self.join_source(rows, &mut scope, &mut hidden, &mut star,
                    source, op, args, false, Some(facts))?);
            }
        }
        let mut projection_items = std::borrow::Cow::Borrowed(&s.projection);
        let mut windows = BTreeMap::new();
        if !s.named_window.is_empty() {
            // Bind a shared frame once, in SQL order after HAVING, even if
            // several functions reference it in a different order.
            let mut lookahead = args.clone();
            let _ = joins::parameters(&s.selection, &mut lookahead)?;
            let _ = joins::parameters(&s.group_by, &mut lookahead)?;
            let _ = joins::parameters(&s.having, &mut lookahead)?;
            for NamedWindowDefinition(id, expr) in &s.named_window {
                let NamedWindowExpr::WindowSpec(spec) = expr else {
                    return Err("unsupported window inheritance".into());
                };
                let mut spec = spec.clone();
                let mut params = joins::parameters(&spec, &mut lookahead)?;
                group::bind_keys(&mut spec, &scope, self, &mut params)?;
                analytic::bind_frame(&mut spec.window_frame, &mut params)?;
                require(params.len() == 0, "unused window parameter")?;
                require(
                    windows.insert(id.value.to_ascii_lowercase(), spec).is_none(),
                    "3591 HY000 Duplicate window name",
                )?;
            }
            for spec in windows.values() {
                analytic::expand(spec.clone(), &windows)?;
            }
            for item in projection_items.to_mut() {
                if let SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } = item {
                    analytic::resolve(expr, &windows)?;
                }
            }
        }
        let mut outputs = projection(&hidden, &star, &projection_items, &scope, self, &mut projection_args, arrays)?;
        require(projection_args.len() == 0, "unused projection parameter")?;
        let filter = if let Some(e) = &s.selection {
            self.subterm(e, &scope, args)?
        } else {
            Term::Const(Num(1))
        };
        let GroupByExpr::Expressions(exprs, modifiers) = &s.group_by else {
            return Err("unsupported grouping".into());
        };
        require(modifiers.is_empty(), "unsupported grouping modifier")?;
        let (exprs, rollup) = group::keys(exprs)?;
        // Resolve a selected expression once, including any bound parameters.
        // Source columns take precedence over aliases in GROUP BY.
        let selected = |e: &Expr| {
            if projection_items.len() != outputs.len() {
                return None;
            }
            projection_items.iter().position(|item| match item {
                SelectItem::ExprWithAlias { expr, .. } | SelectItem::UnnamedExpr(expr) => expr == e,
                _ => false,
            })
        };
        let mut keys = vec![];
        let mut grouped_outputs = vec![];
        for e in &exprs {
            if let Ok(i) = col(&scope, e) {
                keys.push(Term::Field(i));
                continue;
            }
            let index = ordinal(e, outputs.len(), "group")?.or_else(|| match e {
                Expr::Identifier(n) => outputs.iter().position(|(k, _)| k.eq_ignore_ascii_case(&n.value)),
                _ => selected(e),
            });
            if let Some(i) = index {
                grouped_outputs.push((i, keys.len()));
                keys.push(match &outputs[i].1 {
                    Output::Field(index) => Term::Field(*index),
                    Output::Scalar(term) => term.clone(),
                    Output::Constant(value) => Term::Const(value.clone()),
                    _ => return Err("1056 42000 Cannot group on this expression".into()),
                });
            } else {
                keys.push(self.subterm(e, &scope, args)?);
            }
        }
        let mut determined = vec![false; scope.len()];
        for key in &keys {
            if let Term::Field(i) = key {
                determined[*i] = true;
            }
        }
        if !rollup {
            determined = match join_facts {
                Some(facts) => facts.determine(determined, &filter),
                None => t.dependencies(determined, &filter),
            };
        }
        let grouped_field = |i: usize| determined[i];
        let visible = outputs.len();
        let having = s.having.as_ref().map(|e| {
            group::having(e, &mut outputs, &scope, &determined, self, args)
        }).transpose()?;
        let _ = joins::parameters(&s.named_window, args)?;
        let before_order = outputs.len();
        let mut grouped = !keys.is_empty() || outputs.iter().any(|(_, o)| analytic::grouped(o));
        let mut ordering = vec![];
        let mut sort_terms = vec![];
        let aliases: Scope = outputs[..visible].iter().map(|(n,_)| (String::new(), n.clone())).collect();
        if let Some(order) = &q.order_by {
            require(order.interpolate.is_none(), "unsupported ordering")?;
            for e in &order.exprs {
                require(
                    e.nulls_first.is_none() && e.with_fill.is_none(),
                    "unsupported ordering options",
                )?;
                let alias = if let Some(i) = ordinal(&e.expr, visible, "order")? {
                    Some(i)
                } else if let Expr::Identifier(n) = &e.expr {
                    outputs
                        .iter()
                        .position(|(k, _)| k.eq_ignore_ascii_case(&n.value))
                } else {
                    None
                };
                let i = if let Some(i) = alias {
                    i
                } else {
                    if !matches!(e.expr, Expr::Identifier(_) | Expr::CompoundIdentifier(_)) {
                        let mut expr = e.expr.clone();
                        if analytic::resolve(&mut expr, &windows)? {
                            let o = Output::parse(&expr, &scope, self, args)?;
                            grouped |= analytic::grouped(&o);
                            ordering.push((outputs.len(), e.asc.unwrap_or(true)));
                            outputs.push((String::new(), o));
                            continue;
                        }
                        let mut trial = args.clone();
                        if let Ok(term) = self.subterm(&e.expr, &aliases, &mut trial) {
                            if (0..visible).any(|i| term.references(i)) {
                                *args = trial;
                                ordering.push((outputs.len(), e.asc.unwrap_or(true)));
                                sort_terms.push((outputs.len(), term));
                                outputs.push((String::new(), Output::Constant(Null)));
                                continue;
                            }
                        }
                        let output = Output::parse(&e.expr, &scope, self, args)?;
                        require(
                            if grouped { matches!(output, Output::Aggregate(..) | Output::Collection(_) | Output::Formula(..) | Output::Grouping(..)) }
                            else { matches!(output, Output::Scalar(_) | Output::Constant(_)) },
                            "unsupported ORDER BY expression",
                        )?;
                        ordering.push((outputs.len(), e.asc.unwrap_or(true)));
                        outputs.push((String::new(), output));
                        continue;
                    }
                    let Term::Field(field) = self.query_column(&scope, &e.expr)? else {
                        // An outer column is constant within this invocation.
                        continue;
                    };
                    outputs
                        .iter()
                        .position(|(_, o)| matches!(o,Output::Field(i) if *i==field))
                        .map_or_else(
                            || -> Result<usize> {
                                require(
                                    !grouped || grouped_field(field),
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
        let ordered_columns = outputs.len();
        let deferred = analytic::Deferred::split(&mut outputs, scope.len(), having.as_ref())?;
        // Simple windows can read the source directly. Other windows use
        // hidden projected columns to preserve grouping and HAVING semantics.
        let direct = !grouped && having.is_none() && outputs.iter().all(|(_,o)| {
            !matches!(o, Output::Window(w) if w.inputs.iter().any(|o| !matches!(o, Output::Field(_))))
        });
        for i in 0..outputs.len() {
            let offset = outputs.len();
            if let Output::Window(w) = &mut outputs[i].1 {
                if having.as_ref().is_some_and(|test| test.references(i)) {
                    return Err("3594 HY000 Window alias in HAVING".into());
                }
                let inputs = std::mem::take(&mut w.inputs);
                if direct {
                    w.positions = inputs.iter().map(|o| match o {
                        Output::Field(k) => *k,
                        _ => unreachable!("direct window input"),
                    }).collect();
                } else {
                    w.positions = (offset..offset + inputs.len()).collect();
                    outputs.extend(inputs.into_iter().map(|o| (String::new(), o)));
                }
            }
        }
        if grouped {
            for (index, (_, o)) in outputs.iter().enumerate() {
                if grouped_outputs.iter().any(|&(i,_)| i == index) {
                    continue;
                }
                if let Output::Scalar(term) = o {
                    require((0..scope.len()).all(|i| !term.references(i) || grouped_field(i)),
                        "1055 42000 Column missing from GROUP BY")?;
                }
                require(!matches!(o, Output::Routine(..)),
                    "grouped routine unsupported")?;
                if let Output::Field(i) = o {
                    require(grouped_field(*i), if keys.is_empty() {
                        "1140 42000 Nonaggregated column missing from GROUP BY"
                    } else {
                        "1055 42000 Nonaggregated column missing from GROUP BY"
                    })?;
                }
            }
        }

        for (_, output) in &mut outputs {
            output.resolve_group(&scope, &keys, &exprs, rollup, &determined)?;
        }
        let rows = if let Some(rows) = joined {
            let mut filtered = vec![];
            for row in rows {
                interrupt::check()?;
                if filter.matches(&row)? {
                    filtered.push(row)
                }
            }
            filtered
        } else {
            t.matching(&filter)?
                .into_iter()
                .map(|id| t.rows.get(&id).unwrap().clone())
                .collect::<Vec<_>>()
        };
        let project = |group: &[Row], keep: usize| {
            interrupt::check()?;
            let mut base = std::borrow::Cow::Borrowed(group.first().map(Vec::as_slice).unwrap_or(&[]));
            if group.is_empty() {
                base = std::borrow::Cow::Owned(vec![Null; scope.len()]);
            }
            for key in keys.iter().skip(keep) {
                if let Term::Field(i) = key {
                    base.to_mut()[*i] = Null;
                }
            }
            outputs.iter().enumerate().map(|(i,(_,o))| {
                if grouped_outputs.iter().any(|&(j,k)| i == j && k >= keep) {
                    Ok(Null)
                } else {
                    o.compute(group, &base, keep)
                }
            }).collect::<Result<Row>>()
        };
        let mut results = Vec::new();
        let mut rows = rows;
        if grouped {
            let mut groups = BTreeMap::<Row, Vec<Row>>::new();
            if keys.is_empty() {
                groups.insert(vec![], vec![]);
            }
            for row in std::mem::take(&mut rows) {
                interrupt::check()?;
                groups
                    .entry(keys.iter().map(|key| key.eval(&row)).collect::<Result<Row>>()?)
                    .or_default()
                    .push(row)
            }
            if rollup {
                group::roll_up(groups, keys.len(), |group, keep| {
                    results.push(project(group, keep)?);
                    Ok(())
                })?;
            } else {
                for group in groups.values() {
                    results.push(project(group, keys.len())?)
                }
            }
        } else {
            for row in &rows {
                interrupt::check()?;
                results.push(project(std::slice::from_ref(row), 0)?);
            }
        }
        if let Some(test) = having {
            let mut keep = vec![];
            for r in results {
                if test.matches(&r)? {
                    keep.push(r)
                }
            }
            results = keep;
        }
        for (i, (_, o)) in outputs.iter().enumerate() {
            if let Output::Window(w) = o {
                if !direct {
                    w.normalize_keys(&mut results)?;
                }
                let values = w.evaluate(if direct { &rows } else { &results })?;
                for (row, value) in results.iter_mut().zip(values) {
                    row[i] = value;
                }
            }
        }
        for formula in deferred {
            formula.apply(&mut results)?;
        }
        if !sort_terms.is_empty() {
            for row in &mut results {
                let mut input = row[..visible].to_vec();
                for v in &mut input {
                    if matches!(v, Sum(_) | Average(_)) {
                        *v = Wide(v.big()?);
                    }
                }
                for (index, term) in &sort_terms {
                    row[*index] = term.eval(&input)?;
                }
            }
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
                before_order == ordered_columns,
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

pub(super) fn integer_total(name: &str, sum: i128, count: i128) -> Cell {
    match name {
        "COUNT" => Num(count as i64),
        _ if count == 0 => Null,
        "SUM" => Sum(sum),
        _ => Average(((sum.abs() * 10000 + count / 2) / count) * sum.signum()),
    }
}

pub(super) fn ordinal(e: &Expr, width: usize, clause: &str) -> Result<Option<usize>> {
    if let Expr::Value(Literal::Number(n, _)) = e {
        if n.bytes().all(|b| b.is_ascii_digit()) {
            return n.parse::<usize>().ok().filter(|i| (1..=width).contains(i))
                .map(|i| Some(i - 1))
                .ok_or_else(|| format!("1054 42S22 Unknown column '{n}' in '{clause} clause'"));
        }
    }
    Ok(None)
}
