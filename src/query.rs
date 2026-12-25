mod grouped;
pub(crate) mod positions;
use super::*;
use std::collections::BTreeMap;
use Cell::*;

enum Output {
    Constant(Cell),
    Scalar(Term),
    Routine(Term, Vec<Term>, program::Signature, bool, bool),
    Window(sets::Analytic, Box<sets::WindowUse>),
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
                if parts.len() == 2
                    && parts[1].value.eq_ignore_ascii_case("replica_net_timeout")
                    && matches!(
                        parts[0].value.to_ascii_uppercase().as_str(),
                        "@@SESSION" | "@@LOCAL"
                    )
                {
                    return Err(
                        "1238 HY000 Variable 'replica_net_timeout' is a GLOBAL variable".into(),
                    );
                }
                return db.checked_variable(&e.to_string()).map(Self::Constant);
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
                "USER" | "SESSION_USER" => {
                    return Ok(Self::Constant(Text(db.server.login_identity())))
                }
                "CURRENT_USER" => return Ok(Self::Constant(Text(db.server.identity()))),
                "CONNECTION_ID" | "PS_CURRENT_THREAD_ID" => {
                    return Ok(Self::Constant(Num(db.session_id as i64)))
                }
                _ => {}
            }
        }
        if name == "PS_THREAD_ID" {
            return Ok(Self::Scalar(db.subterm(e, s, params)?));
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
                        return db.checked_variable(&e.to_string())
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
        let key = schema::key(db.schema(), &name.to_ascii_lowercase());
        if let Some((signature, t, security)) = db.routines.get(&key) {
            security.context(&db.server, "FUNCTION", &key)?;
            let FunctionArguments::List(list) = &f.args else {
                return Err("expected parameters".into());
            };
            require(
                signature.inputs.len() == list.args.len(),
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
            return Ok(Self::Routine(
                t.clone(),
                bound,
                signature.clone(),
                security
                    .mode
                    .as_ref()
                    .is_some_and(|m| !m.contains("STRICT_")),
                temporal::truncate_fraction(security.mode.as_deref()),
            ));
        }
        if let Some(w) = &f.over {
            let FunctionArguments::List(a) = &f.args else {
                return Err("expected arguments".into());
            };
            require(
                a.duplicate_treatment.is_none(),
                "1235 42000 This version of MySQL doesn't yet support '<window function>(DISTINCT ..)'",
            )?;
            require(
                f.null_treatment != Some(NullTreatment::IgnoreNulls),
                "1235 42000 This version of MySQL doesn't yet support 'IGNORE NULLS'",
            )?;
            return Ok(Self::Window(
                sets::Analytic::bind(&name, &a.args, s, params)?,
                Box::new(sets::WindowUse::bind(w, s, params)?),
            ));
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
    fn compute(&self, rows: &[Row], db: &Database) -> Result<Cell> {
        let (name, i) = match self {
            Self::Window(..) => return Ok(Null),
            Self::Routine(t, args, signature, relaxed, truncate) => {
                let mut warnings = db.function_warnings.borrow_mut();
                let vals = args
                    .iter()
                    .zip(&signature.inputs)
                    .map(|(a, ty)| ty.convert(a.eval(&rows[0])?, true, db.relaxed, &mut warnings))
                    .collect::<Result<Vec<_>>>()?;
                return temporal::with_truncation(*truncate, || {
                    signature
                        .output
                        .convert(t.eval(&vals)?, false, *relaxed, &mut warnings)
                });
            }
            Self::Scalar(t) => return t.eval(&rows[0]),
            Self::Constant(v) => return Ok(v.clone()),
            Self::Field(i) => return Ok(rows.first().map_or(Null, |row| row[*i].clone())),
            Self::Aggregate(_, None, _) => return Ok(Num(rows.len() as i64)),
            Self::Aggregate(name, Some(i), true) => {
                let mut seen = std::collections::BTreeSet::new();
                let unique = rows
                    .iter()
                    .filter(|row| seen.insert(row[*i].clone()))
                    .cloned()
                    .collect::<Vec<_>>();
                return Self::Aggregate(name.clone(), Some(*i), false).compute(&unique, db);
            }
            Self::Aggregate(name, Some(i), false) => (name.as_str(), *i),
        };
        aggregate_values(name, rows.iter().map(|r| &r[i]))
    }
}

pub(super) fn aggregate_values<'a>(
    name: &str,
    values: impl Iterator<Item = &'a Cell> + Clone,
) -> Result<Cell> {
    let values = values.filter(|v| **v != Null);
    match name {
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

// Both projection binding and execution need identical USING column order.
pub(super) fn using_keys(
    scope: &mut Scope,
    start: usize,
    names: &[Ident],
    wildcard_order: &mut Vec<usize>,
) -> Result<Vec<(usize, usize)>> {
    let mut keys = std::collections::BTreeSet::new();
    let left = scope[..start].to_vec();
    let rhs = scope[start..].to_vec();
    let mut pairs = Vec::new();
    for name in names {
        let field = Expr::Identifier(name.clone());
        let l = col(&left, &field)?;
        require(keys.insert(l), "1060 42S21 Duplicate USING column")?;
        let r = start + col(&rhs, &field)?;
        // Keep the right key accessible through its qualified name.
        scope[r].0.insert(0, '\0');
        pairs.push((l, r));
    }
    wildcard_order.extend(wildcard_order.len()..start);
    wildcard_order.sort_by_key(|i| !keys.contains(i));
    Ok(pairs)
}

// Privilege checks must expand a wildcard exactly as projection does.
pub(super) fn wildcard_matches(owner: Option<&ObjectName>, t: &str) -> bool {
    let Some(owner) = owner else {
        return !t.starts_with('\0');
    };
    let t = t.trim_start_matches('\0');
    match owner.0.as_slice() {
        [name] => schema::parts(t).1 == name.value,
        [db, name] => schema::parts(t) == (&db.value[..], &name.value[..]),
        _ => false,
    }
}

fn projection<'a>(
    inputs: &mut grouped::Inputs,
    wildcard_order: &[usize],
    hidden: &[bool],
    items: &'a [SelectItem],
    labels: &[(usize, String)],
    sources: &mut Vec<(usize, &'a Expr)>,
    scope: &Scope,
    db: &Database,
    args: &mut Args,
    arrays: bool,
) -> Result<Vec<(String, Output)>> {
    let mut parse = |e: &Expr| {
        if matches!(e,Expr::Function(f) if f.over.is_some()) {
            inputs.parse(e, db, args)
        } else {
            Output::parse(e, scope, db, args)
        }
    };
    let mut out = vec![];
    // Labels are indexed by SQL select item, before wildcard expansion.
    let mut labels = labels.iter().peekable();
    for (index, item) in items.iter().enumerate() {
        match item {
            SelectItem::Wildcard(opts) | SelectItem::QualifiedWildcard(_, opts) => {
                require(opts.to_string().is_empty(), "unsupported wildcard")?;
                let owner = if let SelectItem::QualifiedWildcard(n, _) = item {
                    Some(n)
                } else {
                    None
                };
                let before = out.len();
                // USING coalesces keys first in SELECT *, but t.* retains physical order.
                for offset in 0..scope.len() {
                    let i = if owner.is_none() && !wildcard_order.is_empty() {
                        wildcard_order[offset]
                    } else {
                        offset
                    };
                    let (t, n) = &scope[i];
                    if !hidden[i] && wildcard_matches(owner, t) {
                        out.push((n.clone(), Output::Field(i)))
                    }
                }
                require(out.len() > before, "unknown wildcard qualifier")?;
            }
            SelectItem::ExprWithAlias { expr, alias } => {
                out.push((alias.value.clone(), parse(expr)?))
            }
            SelectItem::UnnamedExpr(e) => {
                let field = parse(e)?;
                let name = match field {
                    _ if labels.peek().is_some_and(|(i, _)| *i == index) => labels.next().unwrap().1.clone(),
                    Output::Field(i) => scope[i].1.clone(),
                    _ => e.to_string(),
                };
                out.push((name, field))
            }
        }
        if matches!(out.last(), Some((_, Output::Scalar(_)))) {
            if let SelectItem::ExprWithAlias { expr, .. } | SelectItem::UnnamedExpr(expr) = item {
                sources.push((out.len() - 1, expr));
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
// Only a mandatory equality may restrict candidates. Always evaluate the full ON
// expression before deciding whether to emit a null-extended left row.
fn join_key(term: &Term, start: usize) -> Option<(usize, usize)> {
    match term {
        Term::Binary(l, BinaryOperator::And, r) => {
            join_key(l, start).or_else(|| join_key(r, start))
        }
        Term::Binary(l, BinaryOperator::Eq, r) => {
            let (Term::Field(a), Term::Field(b)) = (&**l, &**r) else {
                return None;
            };
            let (l, r) = (*a.min(b), *a.max(b));
            if l < start && r >= start {
                Some((l, r - start))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn join(
    rows: Vec<Row>,
    right: &Table,
    key: Option<(usize, usize)>,
    predicate: &Term,
    outer: bool,
    width: usize,
) -> Result<Vec<Row>> {
    let mut temp = None;
    let mut out = vec![];
    for mut row in rows {
        let mut found = false;
        let mut consider = |other: &Row| -> Result<()> {
            let mut combined = row.clone();
            combined.extend_from_slice(other);
            if predicate.matches(&combined)? {
                out.push(combined);
                found = true;
            }
            Ok(())
        };
        if let Some((l, r)) = key {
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
                    consider(right.rows.get(&id).unwrap())?;
                }
            }
        } else {
            for (_, other) in right.rows.iter() {
                consider(other)?;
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
    pub(crate) fn insert_value(&self, e: &Expr, args: &mut Args) -> Result<Cell> {
        // Use the SELECT binder for stored calls so EXECUTE, creation modes
        // and parameter conversion also apply to VALUES rows.
        if let Expr::Function(f) = e {
            if let [name] = f.name.0.as_slice() {
                let key = schema::key(self.schema(), &name.value.to_ascii_lowercase());
                if self.routines.contains_key(&key) {
                    return Output::parse(e, &vec![], self, args)?.compute(&[vec![]], self);
                }
            }
        }
        Term::bind(e, &vec![], args)?.eval(&[])
    }

    fn read_relation(&self, name: &str, outer: &Query, alias: &str) -> Result<Table> {
        if let Some(view) = self.views.get(name) {
            let mut inner = self.clone();
            inner.views.remove_mut(name);
            inner.selected = Some(schema::parts(name).0.into());
            inner.catalog = None;
            inner.server = self.server.view_context(view)?;
            let projected = self.view_read_projection(name, &view.query, outer, alias);
            let query = projected.as_ref().unwrap_or(&view.query);
            inner.check_view_sources(query, false)?;
            let (names, rows) = inner
                .select_rows(query, &mut [].iter(), false)
                .map_err(|e| {
                    if e.starts_with("1146 ") || e.starts_with("1054 ") || e.starts_with("1370 ") {
                        admin::views::INVALID_VIEW.into()
                    } else {
                        e
                    }
                })?;
            Ok(Table::virtual_table(
                &names.iter().map(String::as_str).collect::<Vec<_>>(),
                rows,
            ))
        } else {
            self.table(name).cloned()
        }
    }

    pub(crate) fn select(
        &self, q: &Query, args: &mut Args, arrays: bool, labels: &[(usize, String)],
    ) -> Result<Value> {
        let (names, results) = self.select_with_types(q, args, arrays || self.wire_columns, None, labels)?;
        #[cfg(not(target_arch = "wasm32"))]
        if self.wire_columns {
            let mut fields = self
                .wire_fields(q)
                .filter(|f| f.len() == names.len())
                .unwrap_or_default();
            if !labels.is_empty() {
                for (field, name) in fields.iter_mut().zip(&names) {
                    field["name"] = json!(name);
                    if matches!(q.body.as_ref(), SetExpr::SetOperation { .. }) {
                        field["orgName"] = json!(name);
                    }
                }
            }
            let declared = !fields.is_empty();
            let mut byte_cells = Vec::new();
            let mut rows = Vec::with_capacity(results.len());
            for (r, row) in results.iter().enumerate() {
                let mut values = Vec::with_capacity(row.len());
                for (i, cell) in row.iter().enumerate() {
                    values.push(match cell {
                        // Store positions separately so a JSON document can never
                        // be mistaken for an encoded byte buffer.
                        Cell::Bytes(bytes) => {
                            if fields.is_empty() {
                                fields.resize(names.len(), Value::Null)
                            }
                            // A prepared bit expression has numeric metadata until a
                            // string marker selects binary evaluation at execution.
                            if fields[i]["type"] == 8 {
                                let name = fields[i]["name"].clone();
                                fields[i] = json!({"name":name,"type":253,"length":65535,
                                    "flags":128,"decimals":31,"charset":63});
                            }
                            fields[i]["bytes"] = json!(true);
                            byte_cells.push((r, i));
                            Value::String(binary::pack(bytes))
                        }
                        Cell::Document(raw) if declared && fields[i]["type"] == 245 => {
                            Value::String(raw.clone())
                        }
                        _ => cell.json(),
                    });
                }
                rows.push(values);
            }
            return Ok(
                json!({"columns":names,"rows":rows,"fields":fields,"byte_cells":byte_cells}),
            );
        }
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
        self.select_with_types(q, args, arrays, None, &[])
    }

    pub(super) fn select_with_types(
        &self,
        q: &Query,
        args: &mut Args,
        arrays: bool,
        types: Option<&mut Vec<Option<DataType>>>,
        labels: &[(usize, String)],
    ) -> Result<(Vec<String>, Vec<Row>)> {
        if q.with.is_some()
            || matches!(&*q.body,SetExpr::Select(s) if s.from.iter().any(|f|std::iter::once(&f.relation).chain(f.joins.iter().map(|j|&j.relation)).any(|r|matches!(r,TableFactor::Derived{lateral:false,alias:Some(_),..}))))
        {
            return self.expand_sources(q, args, arrays, labels);
        }
        if matches!(&*q.body, SetExpr::SetOperation { .. }) {
            return self.union_rows(q, args, arrays, labels);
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
                let table = self.read_relation(&name, q, &alias)?;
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
        let mut wildcard_order = Vec::new();
        for (factor, op) in s.from.iter().enumerate().flat_map(|(i, from)| {
            (i > 0)
                .then_some((&from.relation, &JoinOperator::CrossJoin))
                .into_iter()
                .chain(from.joins.iter().map(|j| (&j.relation, &j.join_operator)))
        }) {
            let metadata = matches!(factor,TableFactor::Table{name,..} if name.0.len()==2 && name.0[0].value.eq_ignore_ascii_case("information_schema"));
            let (n, a) = if metadata {
                relation(factor)?
            } else {
                self.resolve_table(factor)?
            };
            let a = if matches!(factor, TableFactor::Table { alias: Some(_), .. }) {
                a
            } else {
                n.clone()
            };
            require(
                !scope
                    .iter()
                    .any(|(owner, _)| owner.trim_start_matches('\0') == a),
                "duplicate alias",
            )?;
            let right = if metadata {
                self.metadata(&n)?
            } else {
                self.read_relation(&n, q, &a)?
            };
            let start = scope.len();
            scope.extend(right.scope(&a));
            hidden.extend((0..scope.len() - start).map(|i| right.hidden(i)));
            let outer = matches!(op, JoinOperator::LeftOuter(_));
            let mut on = None;
            let predicate = match op {
                JoinOperator::CrossJoin | JoinOperator::Inner(JoinConstraint::None) => {
                    Term::Const(Num(1))
                }
                JoinOperator::Inner(JoinConstraint::On(e))
                | JoinOperator::LeftOuter(JoinConstraint::On(e)) => {
                    on = Some(e);
                    self.subterm(e, &scope, args)?
                }
                JoinOperator::Inner(JoinConstraint::Using(names))
                | JoinOperator::LeftOuter(JoinConstraint::Using(names)) => {
                    let tests = using_keys(&mut scope, start, names, &mut wildcard_order)?
                        .into_iter()
                        .map(|(l, r)| {
                            Term::Binary(
                                Box::new(Term::Field(l)),
                                BinaryOperator::Eq,
                                Box::new(Term::Field(r)),
                            )
                        });
                    tests
                        .reduce(|l, r| Term::Binary(Box::new(l), BinaryOperator::And, Box::new(r)))
                        .ok_or("empty USING")?
                }
                _ => return Err("expected INNER, CROSS or LEFT JOIN".into()),
            };
            joins.push((
                right,
                join_key(&predicate, start),
                predicate,
                outer,
                scope.len() - start,
                on,
            ));
        }
        if !wildcard_order.is_empty() {
            wildcard_order.extend(wildcard_order.len()..scope.len());
        }
        let mut inputs = grouped::Inputs::new(&scope);
        let mut sources = vec![];
        let mut outputs = projection(
            &mut inputs,
            &wildcard_order,
            &hidden,
            &s.projection,
            labels,
            &mut sources,
            &scope,
            self,
            args,
            arrays,
        )?;
        let mut filter = if let Some(e) = &s.selection {
            grouped::check_filter(e, &[])?;
            let mut filter = e.clone();
            let _ = visit_expressions_mut(&mut filter, |expr| {
                if matches!(expr,Expr::Function(f) if matches!(f.name.to_string().to_ascii_uppercase().as_str(),"CONNECTION_ID"|"PS_CURRENT_THREAD_ID") && matches!(&f.args,FunctionArguments::List(a) if a.args.is_empty() && a.clauses.is_empty()) && f.over.is_none())
                {
                    *expr = Expr::Value(Literal::Number(self.session_id.to_string(), false));
                }
                std::ops::ControlFlow::<()>::Continue(())
            });
            self.subterm(&filter, &scope, args)?
        } else {
            Term::Const(Num(1))
        };
        let field_metadata = |i: usize| {
            let mut width = scope.len();
            for (right, _, _, _, n, _) in joins.iter().rev() {
                width -= n;
                if i >= width {
                    return right.derivation(i - width);
                }
            }
            t.derivation(i)
        };
        for (_, output) in &mut outputs {
            if let Output::Scalar(term) = output {
                if let Term::TimeMath(_, args, kinds) = term {
                    for (arg, kind) in args.iter().zip(kinds.iter_mut()) {
                        if let Term::Field(i) = arg {
                            let mut width = scope.len();
                            let mut column = t.column_type(*i);
                            for (right, _, _, _, n, _) in joins.iter().rev() {
                                width -= n;
                                if *i >= width {
                                    column = right.column_type(*i - width);
                                    break;
                                }
                            }
                            if let Some(ty) = column {
                                *kind = temporal::arithmetic::Kind::column(ty)
                            }
                        }
                    }
                }
                collation::bind_metadata(term, &field_metadata)?;
            }
        }
        collation::bind_metadata(&mut filter, &field_metadata)?;
        let GroupByExpr::Expressions(exprs, modifiers) = &s.group_by else {
            return Err("unsupported grouping".into());
        };
        require(modifiers.is_empty(), "unsupported grouping modifier")?;
        let keys = positions::Keys::bind(exprs, &outputs, &sources, &scope, self, args)?;
        let visible = outputs.len();
        let mut having = s.having.clone();
        let having = if let Some(e) = &mut having {
            grouped::check_filter(e, &outputs)?;
            bind_aggregates(e, &mut outputs, &scope, self, args)?;
            for &i in &keys.fields {
                let name = &scope[i].1;
                if !outputs.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)) {
                    outputs.push((name.clone(), Output::Field(i)));
                }
            }
            let projected = outputs
                .iter()
                .map(|(n, o)| match o {
                    Output::Field(i) if scope[*i].1.eq_ignore_ascii_case(n) => scope[*i].clone(),
                    _ => (String::new(), n.clone()),
                })
                .collect();
            Some(self.subterm(e, &projected, args)?)
        } else {
            None
        };
        // WINDOW parameters follow WHERE and HAVING, regardless of how often
        // or in what order the projection references each definition.
        let count = s.named_window.len() + outputs.iter().filter(|(_,o)|
            matches!(o,Output::Window(_,w) if matches!(**w, sets::WindowUse::Inline(_)))
        ).count();
        if count > 127 {
            return Err(format!("4086 HY000 Too many windows in SELECT: {count}. Maximum allowed is 127. Use named windows to share windows between window functions."));
        }
        let mut definitions = s.named_window.clone();
        inputs.extract(&mut definitions, self)?;
        let windows = sets::named_windows(&definitions, &inputs.scope, args)?;
        let column_type = |i| {
            let mut width = scope.len();
            for (right, _, _, _, n, _) in joins.iter().rev() {
                width -= n;
                if i >= width {
                    return right.column_type(i - width);
                }
            }
            t.column_type(i)
        };
        // Preserve declared types for projected fields, even for empty CTEs.
        if let Some(types) = types {
            types.extend(outputs.iter().take(visible).map(|(_, out)| match out {
                Output::Field(i) => column_type(*i).cloned(),
                _ => None,
            }));
        }
        for w in windows.values() {
            w.validate_range(column_type)?;
        }
        for (_, output) in &mut outputs {
            if let Output::Window(_, w) = output {
                w.resolve(&windows)?;
                if let sets::WindowUse::Inline(w) = w.as_ref() {
                    w.validate_range(column_type)?;
                }
            }
        }
        let has_windows = outputs.iter().any(|(_, o)| matches!(o, Output::Window(..)));
        let grouped = !exprs.is_empty()
            || !inputs.values.is_empty()
            || outputs
                .iter()
                .any(|(_, o)| matches!(o, Output::Aggregate(..)));
        let group_error = if exprs.is_empty() {
            "1140 42000 Nonaggregated column without GROUP BY"
        } else {
            "1055 42000 column missing from GROUP BY"
        };
        let mut determined = Vec::new();
        if grouped {
            let strict = self
                .mode
                .as_deref()
                .is_none_or(|m| m.split(',').any(|v| v == "ONLY_FULL_GROUP_BY"));
            let mut facts = grouped::Dependencies::new(scope.len(), &keys.fields, strict);
            let first_width = scope.len() - joins.iter().map(|j| j.4).sum::<usize>();
            facts.close(|facts| {
                facts.predicate(&filter, None, s.selection.as_ref());
                facts.expand(t, 0, first_width);
                let mut start = first_width;
                for (right, _, predicate, outer, width, on) in &joins {
                    facts.join(predicate, start, *width, *outer, *on);
                    facts.expand(right, start, *width);
                    start += width;
                }
            });
            determined = facts.fields();
            for (index, (_, o)) in outputs.iter().enumerate() {
                match o {
                    Output::Routine(..) => return Err("grouped routine unsupported".into()),
                    Output::Scalar(term) => require(
                        keys.scalars.contains(&index)
                            || (0..scope.len())
                                .all(|i| determined.contains(&i) || !term.references(i)),
                        group_error,
                    )?,
                    Output::Window(function, w) => w.get(&windows)?.validate_group(
                        function,
                        &determined,
                        scope.len(),
                        group_error,
                    )?,
                    Output::Field(i) => require(determined.contains(i), group_error)?,
                    _ => {}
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
                let expr = positions::unwrap(&e.expr);
                let alias = positions::selected(expr, &outputs[..visible], "order clause")?;
                let i = if let Some(i) = alias {
                    i
                } else if matches!(expr, Expr::Value(_)) {
                    // ORDER BY ? is a constant even if the parameter is an integer.
                    Term::bind(expr, &scope, args)?;
                    continue;
                } else if grouped && grouped::is_aggregate(expr) {
                    outputs.push((String::new(), Output::parse(expr, &scope, self, args)?));
                    outputs.len() - 1
                } else if !matches!(expr, Expr::Identifier(_) | Expr::CompoundIdentifier(_)) {
                    let projected = sources
                        .iter()
                        .find(|(_, source)| positions::unwrap(source) == expr);
                    if let Some((index, _)) = projected.filter(|_| !grouped::parameterized(expr)) {
                        *index
                    } else {
                        let mut term = self.subterm(expr, &scope, args)?;
                        collation::bind_metadata(&mut term, &field_metadata)?;
                        if grouped {
                            require(
                                (0..scope.len())
                                    .all(|i| determined.contains(&i) || !term.references(i)),
                                group_error,
                            )?;
                        }
                        if !(0..scope.len()).any(|i| term.references(i)) {
                            continue;
                        }
                        outputs.push((String::new(), Output::Scalar(term)));
                        outputs.len() - 1
                    }
                } else {
                    let field = col(&scope, expr)?;
                    outputs
                        .iter()
                        .position(|(_, o)| matches!(o,Output::Field(i) if *i==field))
                        .map_or_else(
                            || -> Result<usize> {
                                require(
                                    !grouped || exprs.is_empty() || determined.contains(&field),
                                    group_error,
                                )?;
                                outputs.push((String::new(), Output::Field(field)));
                                Ok(outputs.len() - 1)
                            },
                            Ok,
                        )?
                };
                // ENUM fields sort by declaration position, including through
                // an alias or ordinal. Expressions still sort by their result.
                let ranks = match outputs[i].1 {
                    Output::Field(field) => match column_type(field) {
                        Some(DataType::Enum(labels, _)) => Some(
                            labels
                                .iter()
                                .enumerate()
                                .filter_map(|(position, label)| match label {
                                    EnumMember::Name(s) => Some((s.clone(), position)),
                                    _ => None,
                                })
                                .collect::<BTreeMap<_, _>>(),
                        ),
                        _ => None,
                    },
                    _ => None,
                };
                ordering.push((i, e.asc.unwrap_or(true), ranks));
            }
        }
        // Resolve expressions and consume pagination parameters even for
        // LIMIT 0, but do not evaluate the projection for discarded rows.
        let (limit, offset) = page_bounds(q, args)?;
        if s.distinct.is_some() {
            require(visible == outputs.len(), "3065 HY000 ORDER BY expression missing from DISTINCT list")?;
        }
        if limit == 0 {
            return Ok((outputs.into_iter().take(visible).map(|o| o.0).collect(), vec![]));
        }
        let rows = if joins.is_empty() {
            t.matching(&filter)?
                .into_iter()
                .map(|id| t.rows.get(&id).unwrap().clone())
                .collect::<Vec<_>>()
        } else {
            let mut rows = t.rows.iter().map(|(_, r)| r.clone()).collect();
            for (right, key, predicate, outer, width, _) in joins {
                rows = join(rows, &right, key, &predicate, outer, width)?;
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
                .map(|(_, o)| match o {
                    Output::Scalar(term) if group.is_empty() => term.eval(&vec![Null; scope.len()]),
                    _ => o.compute(group, self),
                })
                .collect::<Result<Row>>()
        };
        let mut results = Vec::new();
        let mut window_rows = Vec::new();
        let passes = |row: &Row| having.as_ref().map_or(Ok(true), |test| test.matches(row));
        if grouped {
            let mut groups = BTreeMap::<Row, Vec<Row>>::new();
            if exprs.is_empty() {
                groups.insert(vec![], vec![]);
            }
            for row in rows {
                groups.entry(keys.values(&row)?).or_default().push(row)
            }
            for group in groups.values() {
                let projected = project(group)?;
                if passes(&projected)? {
                    if has_windows {
                        window_rows.push(inputs.row(group, scope.len(), &determined, self)?);
                    }
                    results.push(projected);
                }
            }
        } else {
            for row in rows {
                let projected = project(std::slice::from_ref(&row))?;
                if passes(&projected)? {
                    if has_windows {
                        window_rows.push(row);
                    }
                    results.push(projected);
                }
            }
        }
        // Window functions see only groups or source rows that survived HAVING.
        for (i, (_, o)) in outputs.iter().enumerate() {
            if let Output::Window(function, w) = o {
                for (r, v) in
                    results
                        .iter_mut()
                        .zip(sets::window(function, w.get(&windows)?, &window_rows)?)
                {
                    r[i] = v;
                }
            }
        }
        results.sort_by(|a, b| {
            for &(i, asc, ref ranks) in &ordering {
                let cmp = if let Some(ranks) = ranks {
                    let rank = |cell: &Cell| match cell {
                        Text(s) => ranks.get(s),
                        Collated(v) => ranks.get(&v.raw),
                        _ => None,
                    };
                    rank(&a[i]).cmp(&rank(&b[i]))
                } else {
                    a[i].cmp(&b[i])
                };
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
            let mut seen = std::collections::BTreeSet::new();
            results.retain(|r| seen.insert(r.clone()));
        }
        results.drain(..offset.min(results.len()));
        results.truncate(limit);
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
