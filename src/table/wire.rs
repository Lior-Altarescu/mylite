use super::numeric;
use super::*;

// Resolve CTEs once in declaration order, sharing the preceding scope in
// nested queries. Later definitions cannot be visible to earlier queries.
type CteFields = std::collections::BTreeMap<String, std::rc::Rc<Vec<Value>>>;

fn projected_column(field: &Value, outer: bool) -> Option<Column> {
    use DataType::*;
    let flags = field["flags"].as_u64()?;
    let kind = match (field["type"].as_u64()?, flags & 32 != 0) {
        (1, false) => TinyInt(None),
        (1, true) => UnsignedTinyInt(None),
        (2, false) => SmallInt(None),
        (2, true) => UnsignedSmallInt(None),
        (9, false) => MediumInt(None),
        (9, true) => UnsignedMediumInt(None),
        (3, false) => Int(None),
        (3, true) => UnsignedInt(None),
        (8, false) => BigInt(None),
        (8, true) => UnsignedBigInt(None),
        (252, _) => match (field["charset"] == 63, field["length"].as_u64()?) {
            (true, 255) => TinyBlob,
            (true, 65535) => Blob(None),
            (true, 16777215) => MediumBlob,
            (true, 4294967295) => LongBlob,
            (false, 1020) => TinyText,
            (false, 262140) => DataType::Text,
            (false, 67108860) => MediumText,
            (false, 4294967295) => LongText,
            _ => return None,
        },
        (ty @ (253 | 254), _) => {
            let length = field["length"].as_u64()?;
            if field["charset"] == 63 {
                if ty == 254 { Binary(Some(length)) } else { Varbinary(Some(length)) }
            } else {
                // Bounded text fields are advertised in utf8mb4 bytes. SQL
                // expression widths use the original character capacity.
                let size = Some(CharacterLength::IntegerLength { length: length / 4, unit: None });
                if ty == 254 { Char(size) } else { Varchar(size) }
            }
        }
        (246, false) => {
            let scale = field["decimals"].as_u64()?;
            let digits = field["length"].as_u64()?.checked_sub(1 + u64::from(scale > 0))?;
            Decimal(ExactNumberInfo::PrecisionAndScale(digits, scale))
        }
        _ => return None,
    };
    Some(Column {
        kind,
        required: !outer && flags & 1 != 0,
        name: field["name"].as_str()?.to_owned(),
        collation: field["sourceCollation"].as_str().unwrap_or_default().to_owned(),
        default: Null,
    })
}

impl Database {
    pub fn wire_charset(&self) -> u16 {
        match self.connection_collation {
            Some("utf8mb4_unicode_ci") => 224,
            Some("utf8mb4_general_ci") => 45,
            Some("utf8mb4_bin") => 46,
            _ => 255,
        }
    }
    // Bind against declarations so prepared and empty results have the same
    // column origins as populated joins. No rows are read during this pass.
    fn join_fields(&self, select: &Select, ctes: &CteFields, depth: usize, ordered: bool) -> Option<Vec<Value>> {
        enum Source<'a> {
            Base(String, String, &'a Table),
            Projected(Vec<Value>),
        }
        let mut scope = expr::Scope::new();
        let mut order = Vec::new();
        let mut sources = Vec::new();
        let mut columns = Vec::new();
        for (factor, op) in select.from.iter().flat_map(|from| {
            std::iter::once((&from.relation, None)).chain(
                from.joins.iter().map(|j| (&j.relation, Some(&j.join_operator))),
            )
        }) {
            let start = scope.len();
            let outer = matches!(op, Some(JoinOperator::LeftOuter(_)));
            let projected = match factor {
                TableFactor::Derived { lateral: false, subquery, alias: Some(alias) } => {
                    let owner = &alias.name.value;
                    Some((owner, self.derived_fields(subquery, alias, owner, depth, outer && ordered, ctes)?))
                }
                TableFactor::Table { name, alias, .. } if name.0.len() == 1 => {
                    let name = &name.0[0].value;
                    let owner = alias.as_ref().map_or(name, |a| &a.name.value);
                    ctes.get(name).map(|fields| {
                        let mut fields = fields.as_ref().clone();
                        for f in &mut fields {
                            f["table"] = json!(owner);
                        }
                        (owner, fields)
                    })
                }
                _ => None,
            };
            let source = if let Some((owner, fields)) = projected {
                for f in &fields {
                    scope.push((owner.clone(), f["name"].as_str()?.to_owned()));
                }
                Source::Projected(fields)
            } else {
                let (key, alias) = self.resolve_table(factor).ok()?;
                let table = self.tables.get(&key)?;
                let owner = if matches!(factor, TableFactor::Table { alias: Some(_), .. }) {
                    &alias
                } else {
                    &key
                };
                scope.extend(table.scope(owner));
                Source::Base(key, alias, table)
            };
            columns.extend((0..scope.len() - start).map(|i| (sources.len(), i)));
            sources.push((source, outer));
            if let Some(
                JoinOperator::Inner(JoinConstraint::Using(names))
                | JoinOperator::LeftOuter(JoinConstraint::Using(names)),
            ) = op
            {
                query::using_keys(&mut scope, start, names, &mut order).ok()?;
            }
        }
        order.extend(order.len()..scope.len());
        let field = |index: usize, label: Option<&str>| {
            let (source, i) = columns[index];
            let (source, outer) = &sources[source];
            let name = &scope[index].1;
            let mut f = match source {
                Source::Base(key, alias, table) => {
                    let (db, origin) = schema::parts(key);
                    let mut f = table.field(i, self.wire_charset());
                    f["orgName"] = json!(name);
                    f["db"] = json!(db);
                    f["table"] = json!(alias);
                    f["orgTable"] = json!(origin);
                    f
                }
                Source::Projected(fields) => fields[i].clone(),
            };
            if *outer {
                if let Some(flags) = f["flags"].as_u64() {
                    f["flags"] = json!(flags & !1);
                }
            }
            f["name"] = json!(label.unwrap_or(name));
            if f["db"] == "" && f["orgTable"].as_str().is_some_and(|n| !n.is_empty()) {
                f["orgName"] = f["name"].clone();
            }
            f
        };
        let adjusted = std::cell::OnceCell::new();
        let lookup = |e: &Expr| {
            let index = col(&scope, e).ok()?;
            let (source, i) = columns[index];
            if let (Source::Base(_, _, t), outer) = &sources[source] {
                if !*outer || !t.columns[i].required {
                    return Some(&t.columns[i]);
                }
            }
            let declarations = adjusted.get_or_init(|| columns.iter().map(|&(source, i)| {
                match &sources[source] {
                    (Source::Projected(fields), outer) => projected_column(&fields[i], *outer),
                    (Source::Base(_, _, t), true) if t.columns[i].required => {
                        let mut c = t.columns[i].clone();
                        c.required = false;
                        Some(c)
                    }
                    _ => None,
                }
            }).collect::<Vec<_>>());
            declarations[index].as_ref()
        };
        let signed_difference = self.mode.as_deref()
            .is_some_and(|mode| mode.split(',').any(|m| m == "NO_UNSIGNED_SUBTRACTION"));
        let project = |e: &Expr, label: Option<&str>| {
            if let Ok(i) = col(&scope, e) {
                return Some(field(i, label));
            }
            let mut f = computed_field(e, &lookup, self.wire_charset(), self.version, signed_difference)?;
            f["name"] = json!(label.map(str::to_owned).unwrap_or_else(|| e.to_string()));
            Some(f)
        };
        let mut fields = Vec::new();
        for item in &select.projection {
            match item {
                SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..) => {
                    let owner = match item {
                        SelectItem::QualifiedWildcard(n, _) => Some(n),
                        _ => None,
                    };
                    for (physical, &sorted) in order.iter().enumerate() {
                        let i = if owner.is_some() { physical } else { sorted };
                        let (source, column) = columns[i];
                        let hidden = matches!(&sources[source].0, Source::Base(_, _, table) if table.hidden(column));
                        if !hidden && query::wildcard_matches(owner, &scope[i].0) {
                            fields.push(field(i, None));
                        }
                    }
                }
                SelectItem::ExprWithAlias { expr, alias } => {
                    fields.push(project(expr, Some(&alias.value))?);
                }
                SelectItem::UnnamedExpr(expr) => {
                    fields.push(project(expr, None)?);
                }
            }
        }
        Some(fields)
    }

    // Describe a derived result without running the inner query during PREPARE.
    // A merged projection keeps the source alias and key flags. A temporary
    // result instead exposes the base table name and has no source indexes.
    fn derived_fields(
        &self,
        inner: &Query,
        alias: &TableAlias,
        owner: &str,
        depth: usize,
        ordered_outer: bool,
        ctes: &CteFields,
    ) -> Option<Vec<Value>> {
        if matches!(inner.body.as_ref(), SetExpr::SetOperation { .. }) {
            if let Some(mut fields) = sets::union::fields(self, &inner.body, self.wire_charset()) {
                if !alias.columns.is_empty() && alias.columns.len() != fields.len() { return None; }
                for (i, field) in fields.iter_mut().enumerate() {
                    if let Some(c) = alias.columns.get(i) {
                        field["name"] = json!(c.name.value);
                        field["orgName"] = field["name"].clone();
                    }
                    field["table"] = json!(owner);
                }
                return Some(fields);
            }
        }
        // A UNION of signed integer expressions keeps BIGINT and the
        // first branch's names, even for short constants. Do not execute
        // either branch to infer metadata for an empty or prepared result.
        if let SetExpr::SetOperation { op: SetOperator::Union, left, right, .. } = inner.body.as_ref() {
            let mut branch = inner.clone();
            branch.body = left.clone();
            let mut fields = self.describe_fields(&branch, depth + 1, ctes)?;
            branch.body = right.clone();
            let tail = self.describe_fields(&branch, depth + 1, ctes)?;
            if fields.len() != tail.len() || (!alias.columns.is_empty() && alias.columns.len() != fields.len()) {
                return None;
            }
            for (i, (field, other)) in fields.iter_mut().zip(tail).enumerate() {
                let signed = |f: &Value| f["type"] == 8 && f["flags"].as_u64().is_some_and(|v| v & 32 == 0);
                if !signed(field) || !signed(&other) { return None; }
                let name = alias.columns.get(i).map(|c| c.name.value.as_str()).or_else(|| field["name"].as_str())?;
                let length = field["length"].as_u64()?.max(other["length"].as_u64()?);
                let flags = field["flags"].as_u64()? & other["flags"].as_u64()? & 1;
                *field = json!({"name":name, "orgName":name, "table":owner, "orgTable":"", "db":"",
                    "type":8,"length":length,"flags":flags,"decimals":0,"charset":63});
            }
            return Some(fields);
        }
        let SetExpr::Select(select) = inner.body.as_ref() else {
            return None;
        };
        let materialized = select.from.is_empty() || inner.limit.is_some()
            || select.distinct.is_some()
            || select.having.is_some()
            || !matches!(&select.group_by, GroupByExpr::Expressions(keys, _) if keys.is_empty());
        let mut fields = self.describe_fields(inner, depth + 1, ctes)?;
        if !alias.columns.is_empty() && alias.columns.len() != fields.len() {
            return None;
        }
        // Sorting an outer join over a nested join can expose temporary
        // result names instead of the merged source aliases.
        let nested_outer = ordered_outer && (select.from.len() > 1
            || select.from.iter().any(|s| !s.joins.is_empty()));
        for (i, f) in fields.iter_mut().enumerate() {
            // An expression becomes a field at the derived table boundary.
            // MySQL stores short integer results as INT and large strings as BLOB.
            if materialized && f.get("table").is_none() {
                let flags = f["flags"].as_u64()?;
                match f["type"].as_u64()? {
                    8 | 246 => {
                        if f["type"] == 8 && f["length"].as_u64()? < 10 {
                            f["type"] = json!(3);
                        }
                        f["flags"] = json!(flags & !128);
                    }
                    250 | 251 => {
                        f["type"] = json!(252);
                        f["flags"] = json!(flags | 16);
                        f["decimals"] = json!(0);
                    }
                    253 => f["decimals"] = json!(0),
                    _ => {}
                }
            }
            let ty = f["type"].as_u64()?;
            let name = match alias.columns.get(i) {
                Some(c) => c.name.value.clone(),
                None => f["name"].as_str()?.to_owned(),
            };
            // Preserve the base origin separately across merged projections.
            if f.get("baseOrigin").is_none() {
                f["baseOrigin"] = f["orgTable"].clone();
            }
            if materialized {
                f["orgTable"] = f["baseOrigin"].clone();
                f["merged"] = json!(false);
                // PRI, UNI, MUL, AUTO_INCREMENT and PART_KEY.
                let mut flags = f["flags"].as_u64()? & !(2 | 4 | 8 | 512 | 16384);
                if ty == 8 && f.get("table").is_none() {
                    flags &= !128;
                }
                f["flags"] = json!(flags);
            } else {
                if nested_outer {
                    f["db"] = json!("");
                } else if f["merged"] != true {
                    f["orgTable"] = f["table"].clone();
                }
                f["merged"] = json!(true);
                // Only 8.4 reports merged temporal fields in the result
                // charset. JSON uses the largest whole utf8mb4 width on all profiles.
                let temporal_text = matches!(self.version, Version::V84)
                    && matches!(ty, 7 | 10 | 11 | 12);
                if (temporal_text || ty == 245) && f["charset"] == 63 {
                    let length = if ty == 245 {
                        u64::from(u32::MAX - 3)
                    } else {
                        f["length"].as_u64()?.checked_mul(4)?
                    };
                    f["length"] = json!(length);
                    f["charset"] = json!(self.wire_charset());
                }
            }
            f["orgName"] = json!(name);
            f["name"] = json!(name);
            f["table"] = json!(owner);
        }
        Some(fields)
    }

    // A recursive UNION takes its types from its anchor, even on an empty
    // result. The recursive step must never run to describe a statement.
    fn recursive_fields(&self, cte: &Cte, depth: usize, ctes: &CteFields) -> Option<Vec<Value>> {
        let SetExpr::SetOperation { left, right, .. } = cte.query.body.as_ref() else { return None };
        let SetExpr::Select(step) = right.as_ref() else { return None };
        if !step.from.iter().any(|s| matches!(&s.relation, TableFactor::Table { name, .. }
            if name.0.len() == 1 && name.0[0].value == cte.alias.name.value)) {
            return None;
        }
        let mut anchor = cte.query.as_ref().clone();
        anchor.body = left.clone();
        let mut fields = self.describe_fields(&anchor, depth + 1, ctes).or_else(|| {
            let SetExpr::Select(seed) = left.as_ref() else { return None };
            if !seed.from.is_empty() { return None; }
            seed.projection.iter().map(|item| {
                let (e, label) = match item {
                    SelectItem::UnnamedExpr(e) => (e, e.to_string()),
                    SelectItem::ExprWithAlias {expr, alias} => (expr, alias.value.clone()),
                    _ => return None,
                };
                let Expr::Value(Literal::Number(n, _)) = e else { return None };
                n.parse::<i64>().ok()?;
                Some(json!({"name":label,"type":8,"length":n.len()+1,"flags":0,"decimals":0,"charset":63}))
            }).collect()
        })?;
        if !cte.alias.columns.is_empty() && cte.alias.columns.len() != fields.len() {
            return None;
        }
        for (i, f) in fields.iter_mut().enumerate() {
            if let Some(c) = cte.alias.columns.get(i) {
                f["name"] = json!(c.name.value);
            }
            f["orgName"] = f["name"].clone();
            f["table"] = json!(cte.alias.name.value);
            f["orgTable"] = json!("");
            f["db"] = json!("");
            f["flags"] = json!(f["flags"].as_u64()? & (16 | 32 | 128));
        }
        Some(fields)
    }

    // Resolve fields from the declaration even when no row survives the filter.
    pub(crate) fn wire_fields(&self, q: &Query) -> Option<Vec<Value>> {
        if matches!(q.body.as_ref(), SetExpr::SetOperation { .. }) {
            return sets::union::fields(self, &q.body, self.wire_charset());
        }
        let mut fields = self.describe_fields(q, 0, &CteFields::new())?;
        for f in &mut fields {
            if let Some(map) = f.as_object_mut() {
                map.remove("baseOrigin");
                map.remove("merged");
                map.remove("sourceCollation");
            }
        }
        Some(fields)
    }

    fn describe_fields(&self, q: &Query, depth: usize, inherited: &CteFields) -> Option<Vec<Value>> {
        if depth >= 32 {
            return None;
        }
        let SetExpr::Select(s) = &*q.body else {
            return None;
        };
        let expression = |expr: &Expr, label: Option<&String>, table: Option<&Table>| {
            let charset = self.wire_charset();
            if depth > 0 {
                let name = || label.cloned().unwrap_or_else(|| expr.to_string());
                match expr {
                    Expr::Value(Literal::SingleQuotedString(text) | Literal::DoubleQuotedString(text)) => {
                        let mut field = string_result(text.chars().count() as u64 * 4, 1, charset);
                        field["name"] = json!(name());
                        return Some(field);
                    }
                    Expr::Value(Literal::Number(..)) |
                    Expr::UnaryOp { op: UnaryOperator::Minus | UnaryOperator::Plus, .. } => {
                        let n = numeric::numeric_field(expr, &|_| None, false)?;
                        let length = n.precision + u32::from(!n.unsigned) + u32::from(n.scale > 0);
                        let flags = 1 | (u16::from(n.unsigned) << 5);
                        return Some(json!({"name":name(), "type":if n.decimal {246} else {8},
                            "length":length, "flags":flags, "decimals":n.scale, "charset":63}));
                    }
                    _ => {}
                }
            }

            if let Some(mut field) = computed_field(
                expr,
                &|e| expression_column(e, table),
                charset,
                self.version,
                self.mode
                    .as_deref()
                    .is_some_and(|mode| mode.split(',').any(|m| m == "NO_UNSIGNED_SUBTRACTION")),
            ) {
                field["name"] = json!(label.cloned().unwrap_or_else(|| expr.to_string()));
                return Some(field);
            }
            if matches!(expr, Expr::Identifier(i) if i.quote_style.is_none() && i.value.eq_ignore_ascii_case("@@server_id")) {
                return Some(json!({"type":8,"length":21,"flags":160,"decimals":0,"charset":63}));
            }
            let Expr::Function(f) = expr else { return None };
            let func = f.name.to_string().to_ascii_uppercase();
            if functions::address_arity(&func).is_some() {
                let required = matches!(&f.args,FunctionArguments::List(list)
                    if matches!(list.args.first(),Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(e))) if period_required(e,&|arg| expression_column(arg, table))));
                let (ty, length, flags, decimals, cs) = match func.as_str() {
                    "INET_ATON" => (8, 21, 160, 0, 63),
                    "INET_NTOA" => (253, 124, 0, 31, charset),
                    "INET6_NTOA" => (253, 156, 0, 31, charset),
                    "UUID_SHORT" => (8, 21, 161, 0, 63),
                    "UUID" | "BIN_TO_UUID" => (253, 144, 0, 31, charset),
                    "INET6_ATON" | "UUID_TO_BIN" => (253, 16, 128, 31, 63),
                    "IS_UUID" => (8, 1, 128, 0, 63),
                    _ => (8, 1, 128 + u32::from(required), 0, 63),
                };
                return Some(
                    json!({"type":ty,"length":length,"flags":flags,"decimals":decimals,"charset":cs}),
                );
            }
            if matches!(func.as_str(), "PERIOD_ADD" | "PERIOD_DIFF" | "BIT_COUNT") {
                let required = matches!(&f.args, FunctionArguments::List(list)
                if list.args.iter().all(|arg| match arg {
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => period_required(e,&|arg| expression_column(arg, table)),
                    _ => false,
                }));
                return Some(
                    json!({"type":8,"length":21,"decimals":0,"flags":128+u32::from(required),"charset":63}),
                );
            }
            if matches!(func.as_str(), "ADDTIME" | "SUBTIME" | "TIMEDIFF") {
                return arithmetic_field(f, table, charset, func == "TIMEDIFF");
            }
            if matches!(func.as_str(), "TIME_FORMAT" | "DATE_FORMAT") {
                let FunctionArguments::List(list) = &f.args else {
                    return None;
                };
                let FunctionArg::Unnamed(FunctionArgExpr::Expr(pattern)) = list.args.last()? else {
                    return None;
                };
                let width = match pattern {
                    Expr::Value(
                        Literal::SingleQuotedString(s) | Literal::DoubleQuotedString(s),
                    ) => temporal::format::width(s),
                    Expr::Value(Literal::Null) => 0,
                    _ => return None,
                };
                return Some(
                    json!({"type":253,"length":width.saturating_mul(4),"decimals":31,"flags":0,"charset":charset}),
                );
            }
            if func == "TIME_TO_SEC" {
                return Some(json!({"type":8,"length":10,"decimals":0,"flags":128,"charset":63}));
            }
            if matches!(func.as_str(), "MAKETIME" | "SEC_TO_TIME") {
                let FunctionArguments::List(list) = &f.args else {
                    return None;
                };
                let FunctionArg::Unnamed(FunctionArgExpr::Expr(arg)) = list.args.last()? else {
                    return None;
                };
                let p = seconds_precision(arg, table);
                let len = 10 + p + u32::from(p > 0);
                return Some(json!({"type":11,"length":len,"decimals":p,"flags":128,"charset":63}));
            }
            if func == "MAKEDATE" {
                return Some(json!({"type":10,"length":10,"decimals":0,"flags":128,"charset":63}));
            }
            if func == "FROM_DAYS" {
                let required = matches!(self.version, Version::V84)
                    && matches!(&f.args,FunctionArguments::List(list)
                    if matches!(list.args.first(),Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Value(Literal::Number(..) | Literal::SingleQuotedString(_)))))));
                return Some(
                    json!({"type":10,"length":10,"decimals":0,"flags":128+u32::from(required),"charset":63}),
                );
            }
            if matches!(
                func.as_str(),
                "TO_DAYS" | "TO_SECONDS" | "WEEK" | "WEEKOFYEAR" | "YEARWEEK"
            ) {
                let len = match func.as_str() {
                    "YEARWEEK" => 7,
                    "TO_DAYS" => 8,
                    "TO_SECONDS" => 21,
                    _ => 3,
                };
                return Some(json!({"type":8,"length":len,"decimals":0,"flags":128,"charset":63}));
            }
            if let Some(field) = epoch_field(f, table) {
                return Some(field);
            }
            let key = schema::key(self.schema(), &f.name.to_string().to_ascii_lowercase());
            let (signature, _, _) = self.routines.get(&key)?;
            let mut field = signature
                .output
                .metadata(self.version, self.wire_charset(), false);
            let name = label.cloned().unwrap_or_else(|| expr.to_string());
            field["name"] = json!(name);
            field["orgName"] = json!(name);
            Some(field)
        };
        if s.from.is_empty() {
            return s
                .projection
                .iter()
                .map(|item| match item {
                    SelectItem::ExprWithAlias { expr, alias } => {
                        expression(expr, Some(&alias.value), None)
                    }
                    SelectItem::UnnamedExpr(expr) => expression(expr, None, None),
                    _ => None,
                })
                .collect();
        }
        let source = &s.from[0];
        let mut local;
        let ctes = if let Some(with) = &q.with {
            local = inherited.clone();
            for cte in &with.cte_tables {
                let name = &cte.alias.name.value;
                let fields = if with.recursive && matches!(cte.query.body.as_ref(), SetExpr::SetOperation { op: SetOperator::Union, .. }) {
                    self.recursive_fields(cte, depth, &local)?
                } else {
                    self.derived_fields(&cte.query, &cte.alias, name, depth, false, &local)?
                };
                local.insert(name.clone(), std::rc::Rc::new(fields));
            }
            &local
        } else {
            inherited
        };
        let from_cte = matches!(&source.relation, TableFactor::Table { name, .. }
            if name.0.len() == 1 && ctes.contains_key(&name.0[0].value));
        if from_cte || s.from.len() > 1 || !source.joins.is_empty()
            || matches!(source.relation, TableFactor::Derived { .. })
        {
            return self.join_fields(s, ctes, depth, q.order_by.is_some());
        }
        // System tables live outside self.tables. Resolve the declaration
        // without fetching account data, including for empty prepared results.
        let account_source = match &source.relation {
            TableFactor::Table { name, .. } => match name.0.as_slice() {
                [db, table]
                    if db.value.eq_ignore_ascii_case("information_schema")
                        && table.value.eq_ignore_ascii_case("user_attributes") =>
                {
                    Some(("user_attributes", admin::ATTRIBUTE_COLUMNS))
                }
                [db, table] if db.value.eq_ignore_ascii_case("mysql") => {
                    match table.value.to_ascii_lowercase().as_str() {
                        "user" => Some(("user", admin::USER_COLUMNS)),
                        "password_history" => Some(("password_history", admin::HISTORY_COLUMNS)),
                        _ => None,
                    }
                }
                _ => None,
            },
            _ => None,
        };
        let declaration;
        let (key, alias, table) = if let Some((name, columns)) = account_source {
            let db = if name == "user_attributes" {
                "information_schema"
            } else {
                "mysql"
            };
            if db == "mysql" && !self.server.permits("SELECT", db, name) {
                return None;
            }
            let (_, alias) = relation(&source.relation).ok()?;
            declaration = Table::virtual_table(columns, Vec::new());
            (schema::key(db, name), alias, &declaration)
        } else {
            let (key, alias) = self.resolve_table(&source.relation).ok()?;
            let table = self.tables.get(&key)?;
            (key, alias, table)
        };
        let (db, origin) = schema::parts(&key);
        let charset = self.wire_charset();
        let field = |i: usize, name: &str| {
            let mut f = if account_source.is_some() {
                account_field(&table.columns[i].name, charset, self.raw_results)
            } else {
                table.field(i, charset)
            };
            f["name"] = json!(name);
            f["orgName"] = json!(table.columns[i].name);
            f["db"] = json!(db);
            f["table"] = json!(alias);
            f["orgTable"] = json!(origin);
            f
        };
        let mut fields = vec![];
        for item in &s.projection {
            let (expr, label) = match item {
                SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..) => {
                    for (i, c) in table.columns.iter().enumerate() {
                        if !table.hidden(i) {
                            fields.push(field(i, &c.name))
                        }
                    }
                    continue;
                }
                SelectItem::ExprWithAlias { expr, alias } => (expr, Some(&alias.value)),
                SelectItem::UnnamedExpr(expr) => (expr, None),
            };
            let id = match expr {
                Expr::Identifier(id) => id,
                Expr::CompoundIdentifier(ids) => ids.last()?,
                _ => {
                    fields.push(expression(expr, label, Some(table)).unwrap_or_else(
                        || json!({"name":label.cloned().unwrap_or_else(||expr.to_string())}),
                    ));
                    continue;
                }
            };
            let i = table
                .columns
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(&id.value))?;
            fields.push(field(i, label.unwrap_or(&id.value)));
        }
        Some(fields)
    }
}

// ColumnDefinition41 data for the mysql.user projection exposed by the server.
// With character_set_results=NULL the client sees the original ASCII or
// utf8mb3 declaration. Otherwise lengths reflect conversion to utf8mb4.
fn account_field(name: &str, connection: u16, raw: bool) -> Value {
    let string = |chars: u32, flags: u16, native: u16| {
        let charset = if raw { native } else { connection };
        let bytes = match charset {
            11 => 1,
            33 | 83 => 3,
            _ => 4,
        };
        (254, chars * bytes, flags, charset)
    };
    let (ty, length, flags, charset) = match name {
        "USER" => string(32, 16515, 83),
        "HOST" => string(255, 16387, 11),
        "ATTRIBUTE" => (251, u32::MAX, 128, if raw { 45 } else { connection }),
        "Host" => string(255, 16387, 11),
        "User" => string(32, 16515, 83),
        "plugin" => string(64, 129, 83),
        "password_last_changed" => (7, 19, 128, 63),
        "User_attributes" => (245, u32::MAX, 144, 63),
        "Password_timestamp" => {
            return json!({"type":7,"length":26,"flags":17539,"charset":63,"decimals":6})
        }
        "password_lifetime" | "Password_reuse_history" | "Password_reuse_time" => (2, 5, 32, 63),
        "Password_require_current" => string(1, 256, 33),
        "max_questions" | "max_updates" | "max_connections" | "max_user_connections" => {
            (3, 10, 33, 63)
        }
        "ssl_type" => string(9, 257, 33),
        "ssl_cipher" | "x509_issuer" | "x509_subject" => (252, 65535, 4241, 63),
        // Account and privilege flags are ENUM('N','Y').
        _ => string(1, 257, 33),
    };
    json!({"type":ty, "length":length, "flags":flags, "charset":charset, "decimals":0})
}

// A pair of hex literals uses integer bit operations. UNHEX and
// binary columns select binary-string evaluation, including for empty results.
struct BinaryShape {
    length: u64,
    required: bool,
    literal: bool,
}
fn binary_shape<'a>(expr: &Expr, lookup: &impl Fn(&Expr) -> Option<&'a Column>) -> Option<BinaryShape> {
    use BinaryOperator as Op;
    match expr {
        Expr::Nested(e) => binary_shape(e, lookup),
        Expr::IntroducedString { introducer, value }
            if introducer.eq_ignore_ascii_case("_binary") =>
        {
            Some(BinaryShape {
                length: binary::introduced(value).ok()?.len() as u64,
                required: true,
                literal: false,
            })
        }
        Expr::Value(Literal::SingleQuotedByteStringLiteral(bits)) => Some(BinaryShape {
            length: bits.len().div_ceil(8) as u64,
            required: true,
            literal: true,
        }),
        Expr::Value(Literal::HexStringLiteral(hex)) => Some(BinaryShape {
            length: hex.len() as u64 / 2,
            required: true,
            literal: true,
        }),
        Expr::Function(f)
            if matches!(
                f.name.to_string().to_ascii_uppercase().as_str(),
                "UUID_TO_BIN" | "INET6_ATON"
            ) =>
        {
            Some(BinaryShape {
                length: 16,
                required: false,
                literal: false,
            })
        }
        Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("UNHEX") => {
            let FunctionArguments::List(args) = &f.args else {
                return None;
            };
            let [FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Value(
                Literal::SingleQuotedString(s) | Literal::DoubleQuotedString(s),
            )))] = args.args.as_slice()
            else {
                return None;
            };
            Some(BinaryShape {
                length: (s.chars().count() as u64 * 4).div_ceil(2),
                required: false,
                literal: false,
            })
        }
        Expr::UnaryOp {
            op: UnaryOperator::PGBitwiseNot,
            expr,
        } => binary_shape(expr, lookup).filter(|s| !s.literal),
        Expr::BinaryOp {
            left,
            op: Op::PGBitwiseShiftLeft | Op::PGBitwiseShiftRight,
            right,
        } => {
            let mut shape = binary_shape(left, lookup).filter(|s| !s.literal)?;
            shape.required &= period_required(right, lookup);
            Some(shape)
        }
        Expr::BinaryOp {
            left,
            op: Op::BitwiseAnd | Op::BitwiseOr | Op::BitwiseXor,
            right,
        } => {
            let a = binary_shape(left, lookup)?;
            let b = binary_shape(right, lookup)?;
            if a.literal && b.literal {
                return None;
            }
            Some(BinaryShape {
                length: a.length.max(b.length),
                required: a.required && b.required,
                literal: false,
            })
        }
        _ => {
            let c = lookup(expr)?;
            Some(BinaryShape {
                length: binary::width(&c.kind)?,
                required: c.required,
                literal: false,
            })
        }
    }
}

fn introduced_field(expr: &Expr, charset: u16) -> Option<Value> {
    let Cell::Collated(label) = collation::introduced_text(expr, false).ok()? else {
        return None;
    };
    let length = label.raw.chars().count() * 4;
    Some(json!({"type":253,"length":length,"flags":1,"decimals":31,"charset":charset}))
}

// Character capacity and the source encoding's maximum bytes per character.
// Conversion to binary retains byte capacity, other targets retain characters.
fn text_capacity(kind: &DataType) -> Option<u64> {
    use DataType::*;
    match kind {
        TinyText => Some(255),
        DataType::Text => Some(65535),
        MediumText => Some(16777215),
        LongText => Some(u32::MAX.into()),
        _ => None,
    }
}

// Expression packets distinguish medium and long results. For large
// nonbinary results the protocol advertises the converted utf8mb4 width.
fn string_result(length: u64, flags: u32, charset: u16) -> Value {
    let ty = match length {
        0..=65535 => 253,
        65536..=16777215 => 250,
        _ => 251,
    };
    let bytes = if ty != 253 && charset != 63 { length.saturating_mul(4) } else { length };
    let length = bytes.min(u32::MAX.into());
    json!({"type":ty,"length":length,"flags":flags,"decimals":31,"charset":charset})
}

fn conversion_width<'a>(expr: &Expr, lookup: &impl Fn(&Expr) -> Option<&'a Column>) -> Option<(u64, u64)> {
    fn width(mode: &str) -> u64 {
        match mode.split('_').next().unwrap() {
            "ascii" | "latin1" | "binary" => 1,
            cs if collation::single_byte(cs) => 1,
            "ucs2" => 2,
            "utf8mb3" => 3,
            _ => 4,
        }
    }
    match expr {
        Expr::Nested(e) => conversion_width(e, lookup),
        Expr::Convert {
            expr,
            charset: Some(cs),
            ..
        } => {
            let mode = collation::conversion_mode(&single(cs).ok()?.value, false).ok()?;
            let (chars, bytes) = conversion_width(expr, lookup)?;
            if mode == "binary" {
                Some((chars.checked_mul(bytes)?, 1))
            } else {
                Some((chars, width(mode)))
            }
        }
        Expr::Value(Literal::Null) => Some((0, 1)),
        Expr::Value(Literal::Placeholder(_)) => Some((16383, 4)),
        Expr::Value(Literal::Number(n, _)) => Some((n.len() as u64 + 1, 1)),
        Expr::Value(Literal::SingleQuotedString(s) | Literal::DoubleQuotedString(s)) => {
            Some((s.chars().count() as u64, 4))
        }
        _ => {
            if let Some(shape) = binary_shape(expr, lookup) {
                return Some((shape.length, 1));
            }
            if let Ok(Cell::Collated(label)) = collation::introduced_text(expr, false) {
                return Some((label.raw.chars().count() as u64, width(&label.collation)));
            }
            let c = lookup(expr)?;
            match &c.kind {
                DataType::Char(Some(CharacterLength::IntegerLength { length, .. }))
                | DataType::Varchar(Some(CharacterLength::IntegerLength { length, .. })) => {
                    Some((*length, width(&c.collation)))
                }
                kind => Some((text_capacity(kind)?, width(&c.collation))),
            }
        }
    }
}

// Restrict metadata evaluation to literal arithmetic. In particular, preparing
// a statement must never invoke a function or depend on a parameter's value.
fn constant_count(expr: &Expr) -> bool {
    use BinaryOperator as Op;
    match expr {
        Expr::Value(Literal::Number(..) | Literal::Null | Literal::HexStringLiteral(_)
            | Literal::SingleQuotedString(_) | Literal::DoubleQuotedString(_)) => true,
        Expr::Nested(arg) | Expr::UnaryOp {
            op: UnaryOperator::Plus | UnaryOperator::Minus, expr: arg,
        } => constant_count(arg),
        Expr::BinaryOp {
            left, right,
            op: Op::Plus | Op::Minus | Op::Multiply | Op::Divide | Op::MyIntegerDivide | Op::Modulo,
        } => constant_count(left) && constant_count(right),
        _ => false,
    }
}

fn computed_field<'a>(
    expr: &Expr,
    lookup: &impl Fn(&Expr) -> Option<&'a Column>,
    charset: u16,
    version: Version,
    signed_difference: bool,
) -> Option<Value> {
    match expr {
        Expr::Nested(inner) => computed_field(inner, lookup, charset, version, signed_difference),
        Expr::Convert {
            charset: Some(cs), ..
        } => {
            let (chars, _) = conversion_width(expr, lookup)?;
            let binary = single(cs).ok()?.value.eq_ignore_ascii_case("binary");
            let (charset, flags, length) = if binary {
                (63, 128, chars)
            } else {
                (charset, 0, chars.checked_mul(4)?)
            };
            Some(string_result(length, flags, charset))
        }
        Expr::IntroducedString { introducer, .. }
            if !introducer.eq_ignore_ascii_case("_binary") =>
        {
            introduced_field(expr, charset)
        }
        Expr::Value(Literal::NationalStringLiteral(_)) => introduced_field(expr, charset),
        Expr::IntroducedString { .. }
        | Expr::Value(Literal::SingleQuotedByteStringLiteral(_) | Literal::HexStringLiteral(_)) => {
            let shape = binary_shape(expr, lookup)?;
            let flags = if matches!(expr, Expr::Value(Literal::HexStringLiteral(_))) {
                161
            } else {
                129
            };
            let decimals = if shape.literal { 0 } else { 31 };
            Some(
                json!({"type":253,"length":shape.length,"flags":flags,"decimals":decimals,"charset":63}),
            )
        }
        Expr::BinaryOp { .. }
        | Expr::UnaryOp {
            op: UnaryOperator::PGBitwiseNot,
            ..
        } => {
            if let Some(shape) = binary_shape(expr, lookup) {
                let flags = 128 + u32::from(shape.required);
                let ty = if shape.length > 65535 { 252 } else { 253 };
                return Some(
                    json!({"type":ty,"length":shape.length,"flags":flags,"decimals":31,"charset":63}),
                );
            }
            let field = numeric::numeric_field(
                expr,
                lookup,
                signed_difference,
            )?;
            let kind = if field.decimal { 246 } else { 8 };
            let length = field.precision + u32::from(!field.unsigned) + u32::from(field.scale > 0);
            let flags = 128 | (u16::from(field.unsigned) << 5) | u16::from(field.required);
            Some(
                json!({"type":kind,"length":length,"flags":flags,"decimals":field.scale,"charset":63}),
            )
        }
        Expr::Function(f) if matches!(f.name.to_string().to_ascii_uppercase().as_str(),
            "LENGTH" | "CHAR_LENGTH" | "CHARACTER_LENGTH" | "OCTET_LENGTH" | "BIT_LENGTH") => {
            let FunctionArguments::List(list) = &f.args else { return None };
            let [FunctionArg::Unnamed(FunctionArgExpr::Expr(arg))] = list.args.as_slice() else {
                return None;
            };
            let flags = 128 + u32::from(period_required(arg, lookup));
            let length = if matches!(version, Version::V84) { 10 } else { 11 };
            Some(json!({"type":8,"length":length,"flags":flags,"decimals":0,"charset":63}))
        }
        Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("HEX") => {
            let FunctionArguments::List(list) = &f.args else {
                return None;
            };
            let [FunctionArg::Unnamed(FunctionArgExpr::Expr(arg))] = list.args.as_slice() else {
                return None;
            };
            let length = if matches!(arg, Expr::Convert { charset: Some(_), .. }
                | Expr::Value(Literal::SingleQuotedString(_) | Literal::DoubleQuotedString(_)))
                || lookup(arg).is_some_and(|c| matches!(c.kind, DataType::Char(_) | DataType::Varchar(_)) || text_capacity(&c.kind).is_some()) {
                let (chars, bytes) = conversion_width(arg, lookup)?;
                chars.checked_mul(bytes)?.checked_mul(8)?
            } else if let Some(shape) = binary_shape(arg, lookup) {
                shape.length.checked_mul(8)?
            } else {
                numeric::numeric_field(
                    arg,
                    lookup,
                    signed_difference,
                )?;
                64
            };
            Some(string_result(length, 0, charset))
        }
        Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("MAKE_SET") => {
            let FunctionArguments::List(list) = &f.args else {
                return None;
            };
            let (mask, values) = list.args.split_first()?;
            let FunctionArg::Unnamed(FunctionArgExpr::Expr(mask)) = mask else {
                return None;
            };
            let required =
                numeric::numeric_field(mask, lookup, signed_difference)
                    .is_some_and(|f| f.required);
            // Include one possible comma between each pair of arguments.
            let mut length = values.len().saturating_sub(1) as u64;
            for arg in values {
                let FunctionArg::Unnamed(FunctionArgExpr::Expr(value)) = arg else {
                    return None;
                };
                length += match value {
                    Expr::Value(
                        Literal::SingleQuotedString(text) | Literal::DoubleQuotedString(text),
                    ) => text.chars().count() as u64,
                    Expr::Value(Literal::Null) => 0,
                    _ => return None,
                };
            }
            let length = length.checked_mul(4)?;
            if length > u16::MAX.into() {
                return None;
            }
            Some(
                json!({"type":253,"length":length,"flags":u32::from(required),"decimals":31,"charset":charset}),
            )
        }
        Expr::Function(f) if matches!(
            f.name.to_string().to_ascii_uppercase().as_str(), "SPACE" | "REPEAT" | "LPAD" | "RPAD"
        ) => {
            let FunctionArguments::List(list) = &f.args else {
                return None;
            };
            let name = f.name.to_string().to_ascii_uppercase();
            let arg = |i: usize| match list.args.get(i)? {
                FunctionArg::Unnamed(FunctionArgExpr::Expr(expr)) => Some(expr),
                _ => None,
            };
            let (chars, binary, mode, count) = if name == "SPACE" {
                (1, false, None, arg(0)?)
            } else {
                let input = arg(0)?;
                let chars = if name == "REPEAT" { conversion_width(input, lookup)?.0 } else { 1 };
                let binary = binary_shape(input, lookup).is_some() || matches!(input, Expr::Value(Literal::Null));
                (chars, binary, lookup(input).map(|c| c.collation.as_str()), arg(1)?)
            };
            // Parameter and column counts have a fixed maximum independent of the current row.
            let width = if binary { 1 } else { 4 };
            let length = if constant_count(count) {
                let value = Term::bind_count(count, &expr::Scope::new(), &mut [].iter()).ok()?.eval(&[]).ok()?;
                match value {
                    Cell::Null if name == "SPACE" => 0,
                    Cell::Null => width << 24,
                    Cell::Unsigned(n) => chars.saturating_mul(n).saturating_mul(width).min(1 << 24),
                    // Describing a field must not duplicate conversion warnings.
                    _ => match diagnostics::collect_expression_warnings(|| functions::string_count(&value)).0.ok()? {
                        n if n < 0 && name == "SPACE" => 0,
                        n if n < 0 => 1 << 24,
                        n => chars.saturating_mul(n as u64).saturating_mul(width).min(1 << 24),
                    },
                }
            } else {
                width << 24
            };
            let flags = if binary || mode.is_some_and(|m| m.ends_with("_bin")) { 128 } else { 0 };
            let mut field = string_result(length, flags, if binary { 63 } else { charset });
            field["sourceCollation"] = json!(mode);
            Some(field)
        }
        Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("CONCAT") => {
            let FunctionArguments::List(list) = &f.args else {
                return None;
            };
            let mut chars = 0u64;
            let mut bytes = 0u64;
            let mut mode = None;
            let mut binary_column = false;
            let mut binary_literal = false;
            let mut has_text = false;
            for arg in &list.args {
                let FunctionArg::Unnamed(FunctionArgExpr::Expr(arg)) = arg else {
                    return None;
                };
                if matches!(arg, Expr::Value(Literal::Null)) {
                    continue;
                }
                let (capacity, width) = conversion_width(arg, lookup)?;
                chars = chars.checked_add(capacity)?;
                bytes = bytes.checked_add(capacity.checked_mul(width)?)?;
                if let Some(column) = lookup(arg) {
                    if binary::width(&column.kind).is_some() {
                        binary_column = true;
                    } else {
                        if mode.is_some_and(|mode| mode != column.collation) {
                            return None;
                        }
                        mode = Some(column.collation.as_str());
                        has_text = true;
                    }
                } else if binary_shape(arg, lookup).is_some() {
                    binary_literal = true;
                } else {
                    has_text = true;
                }
            }
            let binary = binary_column || !has_text || (binary_literal && mode.is_none());
            let flags = if binary || mode.is_some_and(|m| m.ends_with("_bin")) { 128 } else { 0 };
            let length = if binary { bytes } else { chars.checked_mul(4)? };
            let mut field = string_result(length.min(1 << 24), flags, if binary { 63 } else { charset });
            field["sourceCollation"] = json!(mode);
            Some(field)
        }
        _ => None,
    }
}

impl Table {
    fn field(&self, i: usize, charset: u16) -> Value {
        use DataType::*;
        let c = &self.columns[i];
        let (ty, length, mut flags, decimals, cs): (u8, u32, u16, u32, u16) = match &c.kind {
            TinyInt(w) => (1, w.unwrap_or(4) as u32, 0, 0, 63),
            Bool | Boolean => (1, 1, 0, 0, 63),
            UnsignedTinyInt(_) => (1, 3, 32, 0, 63),
            SmallInt(_) => (2, 6, 0, 0, 63),
            UnsignedSmallInt(_) => (2, 5, 32, 0, 63),
            MediumInt(_) => (9, 9, 0, 0, 63),
            UnsignedMediumInt(_) => (9, 8, 32, 0, 63),
            Int(_) | Integer(_) => (3, 11, 0, 0, 63),
            UnsignedInt(_) | UnsignedInteger(_) => (3, 10, 32, 0, 63),
            BigInt(_) => (8, 20, 0, 0, 63),
            UnsignedBigInt(_) => (8, 20, 32, 0, 63),
            Double | DoublePrecision => (5, 22, 0, 31, 63),
            Float(_) => (4, 12, 0, 31, 63),
            Decimal(spec) => {
                let Ok((p, s)) = precision(*spec) else {
                    return json!({});
                };
                (246, p + 1 + u32::from(s > 0), 0, s, 63)
            }
            Char(width) | Varchar(width) => {
                let n = match width {
                    Some(CharacterLength::IntegerLength { length, .. }) => *length,
                    _ => 1,
                };
                (
                    if matches!(c.kind, Char(_)) { 254 } else { 253 },
                    (n * 4) as u32,
                    0,
                    0,
                    charset,
                )
            }
            DataType::Text | TinyText | MediumText | LongText => {
                let length = match c.kind {
                    TinyText => 255,
                    MediumText => 16777215,
                    LongText => u32::MAX,
                    _ => 65535,
                };
                (252, length.saturating_mul(4), 16, 0, charset)
            }
            Time(p, _) => {
                let d = p.unwrap_or(0) as u32;
                (11, 10 + d + u32::from(d > 0), 128, d, 63)
            }
            Bit(width) if (1..=64).contains(&width.unwrap_or(1)) => {
                (16, width.unwrap_or(1) as u32, 32, 0, 63)
            }
            Binary(Some(n)) if *n <= 255 => (254, *n as u32, 128, 0, 63),
            Varbinary(Some(n)) if *n <= 65535 => (253, *n as u32, 128, 0, 63),
            Date => (10, 10, 128, 0, 63),
            Datetime(p) | Timestamp(p, _) => {
                let d = p.unwrap_or(0) as u32;
                (
                    if matches!(c.kind, Datetime(_)) { 12 } else { 7 },
                    19 + d + u32::from(d > 0),
                    128,
                    d,
                    63,
                )
            }
            TinyBlob | Blob(_) | MediumBlob | LongBlob => {
                (252, binary::width(&c.kind).unwrap() as u32, 144, 0, 63)
            }
            JSON => (245, u32::MAX, 144, 0, 63),
            _ => return json!({}),
        };
        if c.required {
            flags |= 1;
            if self.auto != Some(i)
                && matches!(c.default, Cell::Null)
                && !self.rules.defaults.contains_key(&i)
            {
                flags |= 4096
            }
        }
        if self.auto == Some(i) {
            flags |= 512
        }
        if self.rules.updates.contains_key(&i) {
            flags |= 8192
        }
        if ty == 7 && self.rules.defaults.contains_key(&i) {
            flags |= 1024
        }
        flags |= match self.key_flag(i) {
            "PRI" => 16386,
            "UNI" => 16388,
            "MUL" => 16392,
            _ => 0,
        };
        let mut field = json!({"type":ty,"length":length,"flags":flags,"decimals":decimals,"charset":cs});
        if matches!(c.kind, Char(_) | Varchar(_) | TinyText | DataType::Text | MediumText | LongText) {
            field["sourceCollation"] = json!(c.collation);
        }
        field
    }
}

// Bind the destination and the per-row SET expressions before requesting
// a file, and again after receiving it to catch intervening schema changes.
pub struct LocalLoad {
    prefix: String,
    inputs: Vec<usize>,
    columns: Vec<Column>,
    variables: Vec<String>,
    session_values: Row,
    assignments: Vec<(usize, Term)>,
}

impl Database {
    pub fn prepare_local_load(
        &mut self,
        prefix: &str,
        inputs: &[String],
        assignments: &[Assignment],
    ) -> Result<LocalLoad> {
        require(matches!(self.server.variable("local_infile"),Some(Num(1))),
            "3948 42000 Loading local data is disabled; this must be enabled on both the client and server sides")?;
        let command = self.single_command(&format!("{prefix} VALUES (?)"))?;
        let program::Command::Sql(Statement::Insert(insert), _) = &command else {
            return Err("expected INSERT".into());
        };
        self.authorize(&command)?;
        if !self.in_transaction() {
            self.refresh()
        }
        let key = self.table_key(&insert.table_name)?;
        let table = self.table(&key)?;
        let ids = if insert.columns.is_empty() {
            (0..table.columns.len())
                .filter(|&i| !table.hidden(i))
                .collect()
        } else {
            table.fields(&insert.columns)?
        };
        require(
            ids.iter().collect::<std::collections::HashSet<_>>().len() == ids.len(),
            "1110 42000 Column specified twice",
        )?;
        let columns = ids
            .iter()
            .map(|&i| table.columns[i].clone())
            .collect::<Vec<_>>();
        let mut scope: Scope = columns
            .iter()
            .map(|c| (String::new(), c.name.clone()))
            .collect();
        let mut variables = Vec::new();
        let mut slots = Vec::new();
        if inputs.is_empty() {
            slots.extend(0..columns.len());
        } else {
            for name in inputs {
                if name.starts_with('@') && !variables.contains(name) {
                    variables.push(name.clone());
                    scope.push((String::new(), name.clone()));
                }
                slots.push(col(&scope, &Expr::Identifier(Ident::new(name)))?);
            }
        }
        // @variables outside the file's input list are read-only for
        // this statement and retain the value set on this connection.
        let mut session_values = Vec::new();
        let mut updates = Vec::new();
        for assignment in assignments {
            let mut names = Vec::new();
            let _ = visit_expressions(&assignment.value, |expr| {
                if let Some(name) = prepared::user_name(expr) {
                    names.push(name);
                }
                std::ops::ControlFlow::<()>::Continue(())
            });
            for name in names {
                if !scope.iter().any(|(_, n)| n.eq_ignore_ascii_case(&name)) {
                    session_values.push(self.cache.user_value(&name)?);
                    scope.push((String::new(), name));
                }
            }
            let AssignmentTarget::ColumnName(target) = &assignment.target else {
                return Err("expected SET column".into());
            };
            let id = single(target)?;
            let index = col(&scope, &Expr::Identifier(id.clone()))?;
            require(index < columns.len(), "expected SET column")?;
            let term = Term::bind(&assignment.value, &scope, &mut [].iter())?;
            updates.push((index, term));
        }
        Ok(LocalLoad {
            prefix: prefix.into(),
            inputs: slots,
            columns,
            variables,
            session_values,
            assignments: updates,
        })
    }
}

impl LocalLoad {
    pub fn width(&self) -> usize {
        self.inputs.len()
    }

    pub fn execute(self, db: &mut Database, args: Vec<Value>, widths: Vec<usize>) -> Result<Value> {
        let size = self.columns.len();
        let records = widths.len();
        require(
            size > 0
                && records > 0
                && self.width() > 0
                && self.width().checked_mul(records) == Some(args.len()),
            "invalid import width",
        )?;
        require(
            size.saturating_mul(records) <= 65535,
            "1390 HY000 Too many import values",
        )?;
        let mut warnings = Vec::with_capacity(records);
        let values = if self.variables.is_empty() && self.assignments.is_empty() {
            // Preserve already decoded values for ordinary imports, including
            // non-UTF8 byte parameters. Only reset absent trailing fields.
            let mut values = args;
            for (row, width) in values.chunks_exact_mut(size).zip(widths) {
                for (value, col) in row.iter_mut().zip(&self.columns).skip(width) {
                    *value = load_value(&col.missing_load_value());
                }
                warnings.push((size.saturating_sub(width), width > size));
            }
            values
        } else {
            let mut values = Vec::with_capacity(size * records);
            let mut initial: Row = self.columns.iter().map(|c| c.default.clone()).collect();
            initial.resize(size + self.variables.len(), Null);
            initial.extend_from_slice(&self.session_values);
            let parameter = Expr::Value(Literal::Placeholder("?".into()));
            for (input, width) in args.chunks_exact(self.width()).zip(widths) {
                let mut row = initial.clone();
                let mut missing = 0;
                for (i, &slot) in self.inputs.iter().enumerate() {
                    row[slot] = if i < width {
                        db.insert_value(&parameter, &mut std::slice::from_ref(&input[i]).iter())?
                    } else if slot < size {
                        missing += 1;
                        self.columns[slot].missing_load_value()
                    } else {
                        Null
                    };
                }
                // Input variables belong to the session, including a skipped
                // duplicate row. Rolling back the table does not reset them.
                for (name, value) in self.variables.iter().zip(&row[size..]) {
                    db.cache.set_user_value(name.clone(), load_value(value));
                }
                for (slot, term) in &self.assignments {
                    row[*slot] = term.eval(&row)?;
                }
                values.extend(row[..size].iter().map(load_value));
                warnings.push((missing, width > self.width()));
            }
            values
        };
        let tuple = format!("({})", vec!["?"; size].join(","));
        let sql = format!("{} VALUES {}", self.prefix, vec![tuple; records].join(","));
        let mut command = db.single_command(&sql)?;
        let program::Command::Sql(Statement::Insert(_), opts) = &mut command else {
            return Err("expected INSERT".into());
        };
        opts.load_warnings = warnings;
        db.command(command, &values, false)
    }
}

fn load_value(value: &Cell) -> Value {
    match value {
        Bytes(bytes) => binary::wire_string(bytes),
        _ => value.json(),
    }
}

impl Column {
    // LOAD resets a missing selected field. This differs from an omitted
    // INSERT column (which uses its declared DEFAULT) and an explicit NULL.
    pub(super) fn missing_load_value(&self) -> Cell {
        if !self.required && self.default == Null {
            return Null;
        }
        if numbers::bounds(&self.kind).is_some()
            || matches!(
                self.kind,
                DataType::Decimal(_)
                    | DataType::Float(_)
                    | DataType::Double
                    | DataType::DoublePrecision
            )
        {
            return Num(0);
        }
        if binary::width(&self.kind).is_some()
            || matches!(
                self.kind,
                DataType::Char(_)
                    | DataType::Varchar(_)
                    | DataType::Text
                    | DataType::TinyText
                    | DataType::MediumText
                    | DataType::LongText
            )
        {
            return Text(String::new());
        }
        self.default.clone()
    }
}

// Derive field packets from the argument, including on an empty result.
// The two-argument FROM_UNIXTIME returns a formatted string instead.
fn epoch_field(f: &Function, table: Option<&Table>) -> Option<Value> {
    let name = f.name.to_string().to_ascii_uppercase();
    let unix = name == "UNIX_TIMESTAMP";
    let from = name == "FROM_UNIXTIME";
    if !unix && !from && name != "CONVERT_TZ" {
        return None;
    }
    let FunctionArguments::List(list) = &f.args else {
        return None;
    };
    if from && list.args.len() != 1 {
        return None;
    }
    let (p, required) = match list.args.first() {
        None if unix => (0, true),
        Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(arg))) => match arg {
            Expr::Value(Literal::Null) => (0, false),
            Expr::Value(Literal::SingleQuotedString(t) | Literal::DoubleQuotedString(t)) => {
                let scale = if from || temporal::datetime(t).is_err() {
                    6
                } else {
                    temporal::fraction_width(t)
                };
                (scale, true)
            }
            Expr::Value(Literal::Number(n, _)) => (temporal::fraction_width(n), true),
            Expr::Identifier(_) | Expr::CompoundIdentifier(_) => {
                let id = match arg {
                    Expr::Identifier(i) => i,
                    Expr::CompoundIdentifier(parts) => parts.last()?,
                    _ => return None,
                };
                let col = table?
                    .columns
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(&id.value))?;
                let p = match col.kind {
                    DataType::Datetime(p) | DataType::Timestamp(p, _) if !from => {
                        p.unwrap_or(0) as u32
                    }
                    DataType::Date if !from => 0,
                    DataType::Int(_)
                    | DataType::BigInt(_)
                    | DataType::UnsignedInt(_)
                    | DataType::UnsignedBigInt(_)
                        if from =>
                    {
                        0
                    }
                    _ => return None,
                };
                (p, col.required)
            }
            _ => return None,
        },
        _ => return None,
    };
    let (ty, len) = match (unix, p) {
        (true, 0) => (8, 21),
        (true, _) => (246, 13 + p),
        (false, 0) => (12, 19),
        (false, _) => (12, 20 + p),
    };
    Some(
        json!({"type":ty,"length":len,"decimals":p,"flags":128+u32::from(unix && required),"charset":63}),
    )
}

fn period_required<'a>(e: &Expr, lookup: &impl Fn(&Expr) -> Option<&'a Column>) -> bool {
    match e {
        Expr::IntroducedString { .. }
        | Expr::Value(Literal::HexStringLiteral(_) | Literal::SingleQuotedByteStringLiteral(_)) => {
            true
        }
        Expr::Value(
            Literal::Number(..) | Literal::SingleQuotedString(_) | Literal::DoubleQuotedString(_),
        ) => true,
        Expr::Nested(expr) | Expr::UnaryOp { expr, .. } => period_required(expr, lookup),
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => {
            lookup(e).is_some_and(|c| c.required)
        }
        _ => false,
    }
}

fn seconds_precision(arg: &Expr, table: Option<&Table>) -> u32 {
    match arg {
        Expr::Value(Literal::Number(n, _)) => temporal::fraction_width(n),
        Expr::Value(Literal::Null) => 0,
        Expr::Nested(e) | Expr::UnaryOp { expr: e, .. } => seconds_precision(e, table),
        Expr::Identifier(id) => table
            .and_then(|t| {
                t.columns
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(&id.value))
            })
            .map_or(6, |col| match col.kind {
                DataType::Decimal(spec) => precision(spec).map_or(6, |(_, p)| p.min(6)),
                DataType::Int(_)
                | DataType::BigInt(_)
                | DataType::UnsignedInt(_)
                | DataType::UnsignedBigInt(_) => 0,
                _ => 6,
            }),
        _ => 6,
    }
}

fn arithmetic_field(
    f: &Function,
    table: Option<&Table>,
    charset: u16,
    diff: bool,
) -> Option<Value> {
    use temporal::arithmetic::Kind;
    let FunctionArguments::List(list) = &f.args else {
        return None;
    };
    let arg = |a: &FunctionArg| {
        let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = a else {
            return None;
        };
        let kind = match e {
            Expr::Identifier(i) => table?
                .columns
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case(&i.value))
                .map(|c| Kind::column(&c.kind))?,
            Expr::CompoundIdentifier(parts) => {
                let id = parts.last()?;
                Kind::column(
                    &table?
                        .columns
                        .iter()
                        .find(|c| c.name.eq_ignore_ascii_case(&id.value))?
                        .kind,
                )
            }
            Expr::Value(Literal::Placeholder(_)) => Kind::Time(6),
            Expr::Value(Literal::SingleQuotedString(s) | Literal::DoubleQuotedString(s)) => {
                return Some((
                    Kind::Literal,
                    if s.bytes().any(|c| c.is_ascii_digit()) {
                        temporal::fraction_width(s)
                    } else {
                        6
                    },
                ))
            }
            _ => Kind::Literal,
        };
        Some((kind, kind.precision(&e.to_string())))
    };
    let (first, p) = arg(list.args.first()?)?;
    let (_, q) = arg(list.args.get(1)?)?;
    let p = p.max(q);
    let (ty, base) = match first {
        _ if diff => (11, 10),
        Kind::Time(_) => (11, 10),
        Kind::Date | Kind::Datetime(_) => (12, 19),
        _ => {
            return Some(json!({"type":254,"length":116,"decimals":31,"flags":0,"charset":charset}))
        }
    };
    let len = base + p + u32::from(p > 0);
    Some(json!({"type":ty,"length":len,"decimals":p,"flags":128,"charset":63}))
}
