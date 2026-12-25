mod catalog;

// Keep lock targets distinct from binary log images. Unchanged rows can be
// locked, while an upsert may write the same row several times in one call.
#[derive(Default)]
pub(crate) struct Writes {
    #[cfg(not(target_arch = "wasm32"))]
    pub load_warnings: Vec<(usize, bool)>,
    pub ids: Vec<u64>,
    pub view: Option<admin::views::ViewWrite>,
    #[cfg(not(target_arch = "wasm32"))]
    pub images: Option<Vec<(Option<Row>, Option<Row>)>>,
}

impl Writes {
    #[cfg(not(target_arch = "wasm32"))]
    fn image(&mut self, before: Option<&Row>, after: Option<&Row>) {
        if let Some(rows) = &mut self.images {
            rows.push((before.cloned(), after.cloned()));
        }
    }
}
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod changes;
mod constraints;
mod foreign;
mod index_ddl;
mod numeric;

mod partition;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod wire;
use super::*;
use Cell::*;
mod ddl;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod snapshot;
mod storage;
use ddl::*;

#[derive(Clone)]
struct Column {
    collation: String,
    name: String,
    kind: DataType,
    required: bool,
    default: Cell,
}
fn expression_column<'a>(expr: &Expr, table: Option<&'a Table>) -> Option<&'a Column> {
    let id = match expr {
        Expr::Identifier(id) => id,
        Expr::CompoundIdentifier(ids) => ids.last()?,
        _ => return None,
    };
    table?
        .columns
        .iter()
        .find(|col| col.name.eq_ignore_ascii_case(&id.value))
}

pub(super) fn union_source<'a>(
    expr: &Expr,
    table: Option<&'a Table>,
) -> Option<(&'a str, &'a DataType, bool, &'a str)> {
    let column = expression_column(expr, table)?;
    Some((&column.name, &column.kind, column.required, &column.collation))
}

pub(super) fn union_number(expr: &Expr, table: Option<&Table>) -> Option<numeric::NumericField> {
    numeric::numeric_field(expr, &|e| expression_column(e, table), false)
}

impl Column {
    fn normalize(&self, v: &mut Cell) -> Result<()> {
        if matches!(v, Timestamp(_)) && matches!(self.kind, DataType::Timestamp(..)) {
            return Ok(());
        }
        if matches!(v, Collated(_) | Timestamp(_)) {
            *v = v.raw();
        }
        if let Some(width) = binary::width(&self.kind) {
            if let Text(text) = v {
                *v = Bytes(std::mem::take(text).into_bytes())
            }
            if let Bytes(bytes) = v {
                require(
                    bytes.len() as u64 <= width,
                    "1406 22001 Data too long for column",
                )?;
                if matches!(self.kind, DataType::Binary(_)) {
                    bytes.resize(width as usize, 0);
                }
                return Ok(());
            }
        } else if let Bytes(bytes) = v {
            *v = Text(
                String::from_utf8(std::mem::take(bytes))
                    .map_err(|_| "1366 HY000 Incorrect string value")?,
            );
        }
        if matches!(
            self.kind,
            DataType::Char(_)
                | DataType::Varchar(_)
                | DataType::Text
                | DataType::TinyText
                | DataType::MediumText
                | DataType::LongText
        ) {
            if let Text(s) = v {
                if self.collation.starts_with("ascii_") {
                    require(s.is_ascii(), "1366 HY000 incorrect string value")?;
                }
                if self.collation.starts_with("utf8mb3_") {
                    require(
                        s.chars().all(|c| c as u32 <= 65535),
                        "1366 HY000 incorrect string value",
                    )?;
                }
                if matches!(self.kind, DataType::Char(_)) {
                    *s = s.trim_end_matches(' ').to_string();
                }
                self.check(v)?;
                *v = v.with_mode(&self.collation);
                return Ok(());
            }
        }
        if *v == Null {
            return self.check(v);
        }
        if matches!(
            self.kind,
            DataType::Date | DataType::Time(..) | DataType::Datetime(_) | DataType::Timestamp(..)
        ) {
            let Text(t) = v else {
                return Err("1292 22007 Incorrect datetime value".into());
            };
            *t = temporal::normalize(&self.kind, t)?;
            if matches!(self.kind, DataType::Timestamp(..)) {
                *v = Timestamp(std::mem::take(t));
            }
            return Ok(());
        }
        if self.kind == DataType::JSON {
            *v = Document(
                document::parse(v)
                    .map_err(|_| "3140 22032 Invalid JSON text")?
                    .to_string(),
            );
            return Ok(());
        }
        if let Some((lo, hi)) = numbers::bounds(&self.kind) {
            *v = v.integer(lo, hi)?;
            return Ok(());
        }
        if matches!(
            self.kind,
            DataType::Float(_) | DataType::Double | DataType::DoublePrecision
        ) {
            *v = Real(
                v.big()?
                    .to_string()
                    .parse()
                    .map_err(|_| "1264 22003 float overflow")?,
            );
            return Ok(());
        }
        if let DataType::Decimal(spec) = self.kind {
            let (p, s) = precision(spec)?;
            if p > 28 || matches!(v, Wide(_) | Unsigned(_)) {
                let n = v
                    .big()?
                    .with_scale_round(s as i64, bigdecimal::RoundingMode::HalfUp);
                require(n.digits() <= p as u64, "1264 22003 decimal overflow")?;
                *v = if p > 28 {
                    Wide(n)
                } else {
                    Fixed(
                        n.to_plain_string()
                            .parse()
                            .map_err(|_| "decimal overflow")?,
                    )
                };
                return Ok(());
            }
            let mut d = match v {
                Null => return self.check(v),
                Num(n) => rust_decimal::Decimal::from(*n),
                Fixed(n) => *n,
                Text(t) => t.parse().map_err(|_| "invalid decimal")?,
                _ => return Err("invalid decimal".into()),
            };
            d = d.round_dp_with_strategy(s, rust_decimal::RoundingStrategy::MidpointAwayFromZero);
            require(
                d.abs().trunc() < rust_decimal::Decimal::from(10_i128.pow(p - s)),
                "1264 22003 decimal overflow",
            )?;
            d.rescale(s);
            *v = Fixed(d);
        }
        self.check(v)
    }
    fn check(&self, v: &Cell) -> Result<()> {
        let valid = match (&self.kind, v) {
            (_, Null) => !self.required,
            (DataType::Date, Text(s)) => valid_date(s),
            (kind, Point(..)) if is_point(kind) => true,
            (DataType::Int(_) | DataType::Integer(_), Num(n)) => i32::try_from(*n).is_ok(),
            (DataType::SmallInt(_), Num(n)) => i16::try_from(*n).is_ok(),
            (DataType::BigInt(_), Num(_)) => true,
            (DataType::UnsignedInt(_) | DataType::UnsignedInteger(_), Num(n)) => {
                u32::try_from(*n).is_ok()
            }
            (DataType::UnsignedBigInt(_), Num(n)) => *n >= 0,
            (DataType::Decimal(_), Fixed(_)) => true,
            (DataType::Enum(opts, _), Text(v)) => {
                opts.iter().any(|x| matches!(x,EnumMember::Name(n) if n==v))
            }
            (DataType::Char(Some(CharacterLength::IntegerLength { length, .. })), Text(s)) => {
                s.chars().count() as u64 <= *length
            }
            (DataType::Bool | DataType::Boolean | DataType::TinyInt(_), Num(n)) => {
                i8::try_from(*n).is_ok()
            }
            (
                DataType::Text
                | DataType::TinyText
                | DataType::MediumText
                | DataType::LongText
                | DataType::Blob(_)
                | DataType::Datetime(_)
                | DataType::Time(..)
                | DataType::Timestamp(..),
                Text(_),
            ) => true,
            (DataType::Char(None), Text(t)) => t.chars().count() <= 1,
            (kind, Bytes(t)) => binary::width(kind).is_some_and(|n| t.len() as u64 <= n),
            (DataType::Binary(Some(n)) | DataType::Varbinary(Some(n)), Text(t)) => {
                t.len() as u64 <= *n
            }
            (DataType::Float(_), Num(_) | Fixed(_)) => true,
            (DataType::Bit(n), Num(v)) => {
                *v >= 0 && (*v == 0 || (64 - v.leading_zeros()) as u64 <= n.unwrap_or(1))
            }
            (DataType::Set(opts), Text(s)) => {
                s.is_empty() || s.split(',').all(|v| opts.iter().any(|o| o == v))
            }
            (DataType::Varchar(Some(CharacterLength::IntegerLength { length, .. })), Text(s)) => {
                s.chars().count() as u64 <= *length
            }
            _ => false,
        };
        if valid {
            Ok(())
        } else {
            Err(format!("invalid value for {} ({})", self.name, self.kind))
        }
    }
}

#[derive(Clone)]
struct Index {
    label: String,
    fields: Vec<usize>,
    unique: bool,
    prefixes: Vec<Option<usize>>,
    expression: Option<std::rc::Rc<Term>>,
    entries: Tree<Row, rpds::RedBlackTreeSet<u64>>,
}
impl Index {
    fn key(&self, row: &Row) -> Result<Row> {
        let key: Row = if let Some(expr) = &self.expression {
            vec![expr.eval(row)?]
        } else {
            self.fields
                .iter()
                .zip(&self.prefixes)
                .map(|(i, p)| match (&row[*i], p) {
                    (Collated(v), Some(n)) => {
                        collation::Label::make(v.raw.chars().take(*n).collect(), &v.collation)
                    }
                    (Text(t), Some(n)) => Text(t.chars().take(*n).collect()),
                    (Bytes(t), Some(n)) => Bytes(t[..t.len().min(*n)].to_vec()),
                    (v, _) => v.clone(),
                })
                .collect()
        };
        Ok(key)
    }
    fn change(&mut self, id: u64, row: &Row, add: bool) -> Result<()> {
        let key = self.key(row)?;
        let mut bucket = self.entries.get(&key).cloned().unwrap_or_default();
        if add {
            require(
                !self.unique || key.contains(&Null) || bucket.is_empty(),
                "1062 23000 duplicate key",
            )?;
            bucket.insert_mut(id);
        } else {
            bucket.remove_mut(&id);
        }
        if bucket.is_empty() {
            self.entries.remove_mut(&key);
        } else {
            self.entries.insert_mut(key, bucket);
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
pub(crate) struct Table {
    implicit_primary: Option<String>,
    // Only allocated when a rename leaves stale persistent statistics names.
    stats_names: Option<std::collections::BTreeSet<String>>,
    spatial_keys: std::collections::BTreeSet<String>,
    scheme: Option<std::rc::Rc<partition::Scheme>>,
    options: std::rc::Rc<syntax::Options>,
    definition: Option<std::rc::Rc<CreateTable>>,
    rules: std::rc::Rc<Rules>,
    columns: Vec<Column>,
    indexes: std::collections::BTreeMap<String, Index>,
    auto: Option<usize>,
    next: i64,
    serial: u64,
    pub rows: Tree<u64, Row>,
}
impl Table {
    pub(crate) fn set_projected_types(&mut self, types: Vec<Option<DataType>>) {
        for (column, kind) in self.columns.iter_mut().zip(types) {
            if let Some(kind) = kind {
                column.kind = kind;
            }
        }
    }
    pub(crate) fn group_key(&self, known: &[bool], nonnull: &[bool]) -> bool {
        self.indexes.values().any(|idx| {
            idx.unique
                && idx.expression.is_none()
                && !idx.fields.is_empty()
                && idx
                    .fields
                    .iter()
                    .all(|&i| known[i] && (self.columns[i].required || nonnull[i]))
        })
    }

    pub(crate) fn derivation(&self, index: usize) -> Result<collation::Derivation<'_>> {
        let c = self.columns.get(index).ok_or("unknown metadata field")?;
        use DataType::*;
        Ok(match c.kind {
            Varchar(_) | Char(_) | Text | TinyText | MediumText | LongText | Enum(..) | Set(..) => {
                collation::Derivation(
                    if c.collation.is_empty() {
                        "utf8mb3_general_ci"
                    } else {
                        &c.collation
                    },
                    2,
                )
            }
            JSON => collation::Derivation("binary", 2),
            _ if binary::width(&c.kind).is_some() => collation::Derivation("binary", 2),
            _ => collation::Derivation("binary", 5),
        })
    }
    pub(crate) fn column_type(&self, index: usize) -> Option<&DataType> {
        self.columns.get(index).map(|c| &c.kind)
    }
    pub(crate) fn hidden(&self, i: usize) -> bool {
        self.options
            .invisible
            .contains(&self.columns[i].name.to_ascii_lowercase())
    }
    pub fn scope(&self, alias: &str) -> Scope {
        self.columns
            .iter()
            .map(|c| (alias.to_owned(), c.name.clone()))
            .collect()
    }
    pub fn create(c: CreateTable, options: syntax::Options) -> Result<Self> {
        Self::rebuild(c, options, 0)
    }
    fn rebuild(mut c: CreateTable, mut options: syntax::Options, retained: usize) -> Result<Self> {
        require(
            !c.columns.is_empty()
                && c.query.is_none()
                && !c.or_replace
                && c.like.is_none()
                && c.auto_increment_offset.is_none(),
            "unsupported CREATE TABLE",
        )?;
        // Keep foreign key validation, SHOW CREATE and stored definitions
        // consistent with MySQL's exact numeric aliases.
        for column in &mut c.columns {
            if let DataType::Numeric(spec) | DataType::Dec(spec) = column.data_type {
                column.data_type = DataType::Decimal(spec);
            }
        }
        let candidates = foreign::prepare(&mut c, &mut options, retained)?;
        constraints::prepare(&mut c, &mut options)?;
        require(c.columns.len() <= 1017, "too many columns")?;
        let mut t = Self {
            options: std::rc::Rc::new(options),
            definition: Some(std::rc::Rc::new(c.clone())),
            next: 1,
            ..Self::default()
        };
        let mut keys = vec![];
        for mut d in c.columns {
            // MySQL picks the smallest BLOB family member that fits BLOB(M).
            d.data_type = match d.data_type {
                DataType::Binary(None) => DataType::Binary(Some(1)),
                DataType::Binary(Some(256..)) => {
                    return Err("1074 42000 Column length too big".into())
                }
                DataType::Blob(Some(1..=255)) => DataType::TinyBlob,
                DataType::Blob(Some(65536..=16777215)) => DataType::MediumBlob,
                DataType::Blob(Some(16777216..)) => DataType::LongBlob,
                DataType::Blob(_) => DataType::Blob(None),
                kind => kind,
            };
            let i = t.columns.len();
            require(
                !t.columns
                    .iter()
                    .any(|x| x.name.eq_ignore_ascii_case(&d.name.value)),
                "duplicate column",
            )?;
            require(
                matches!(
                    d.data_type,
                    DataType::Int(_)
                        | DataType::Integer(_)
                        | DataType::MediumInt(_)
                        | DataType::UnsignedMediumInt(_)
                        | DataType::UnsignedSmallInt(_)
                        | DataType::UnsignedTinyInt(_)
                        | DataType::Double
                        | DataType::DoublePrecision
                        | DataType::BigInt(_)
                        | DataType::UnsignedBigInt(_)
                        | DataType::UnsignedInt(_)
                        | DataType::UnsignedInteger(_)
                        | DataType::JSON
                        | DataType::Decimal(_)
                        | DataType::Enum(_, _)
                        | DataType::Char(_)
                        | DataType::TinyBlob
                        | DataType::MediumBlob
                        | DataType::LongBlob
                        | DataType::Blob(_)
                        | DataType::Binary(Some(_))
                        | DataType::Varbinary(Some(_))
                        | DataType::Bit(_)
                        | DataType::Time(..)
                        | DataType::Timestamp(..)
                        | DataType::Date
                        | DataType::Datetime(_)
                        | DataType::Float(_)
                        | DataType::Set(_)
                        | DataType::SmallInt(_)
                        | DataType::TinyInt(_)
                        | DataType::Bool
                        | DataType::Boolean
                        | DataType::Text
                        | DataType::TinyText
                        | DataType::MediumText
                        | DataType::LongText
                        | DataType::Varchar(Some(CharacterLength::IntegerLength {
                            length: 1..,
                            ..
                        }))
                ) || is_point(&d.data_type),
                "unsupported column type",
            )?;
            let charset = d.options.iter().find_map(|o| {
                if let ColumnOption::CharacterSet(n) = &o.option {
                    Some(n.to_string())
                } else {
                    None
                }
            });
            let collation = d
                .collation
                .as_ref()
                .map(ToString::to_string)
                .or_else(|| {
                    if charset.is_some() {
                        None
                    } else {
                        c.collation.clone()
                    }
                })
                .unwrap_or_else(|| {
                    match charset
                        .as_ref()
                        .or(c.default_charset.as_ref())
                        .map(|s| s.to_ascii_lowercase())
                        .as_deref()
                    {
                        Some("ascii") => "ascii_general_ci",
                        Some("latin1") => "latin1_swedish_ci",
                        Some("utf8" | "utf8mb3") => "utf8mb3_general_ci",
                        _ => "utf8mb4_0900_ai_ci",
                    }
                    .into()
                })
                .to_ascii_lowercase();
            let mut column = Column {
                collation,
                name: d.name.value.clone(),
                kind: d.data_type,
                required: false,
                default: Null,
            };
            if d.options
                .iter()
                .any(|o| matches!(o.option, ColumnOption::Generated { .. }))
                && d.options
                    .iter()
                    .any(|o| matches!(o.option, ColumnOption::OnUpdate(_)))
            {
                return Err("1221 HY000 Incorrect usage of ON UPDATE and generated column".into());
            }
            for opt in d.options {
                match opt.option {
                    ColumnOption::CharacterSet(_)
                    | ColumnOption::Check(_)
                    | ColumnOption::Generated {
                        generation_expr: Some(_),
                        ..
                    }
                    | ColumnOption::ForeignKey { .. } => {}
                    ColumnOption::Comment(comment) => require(
                        comment.chars().count() <= 1024,
                        "1629 HY000 Comment for field is too long",
                    )?,
                    ColumnOption::NotNull => column.required = true,
                    ColumnOption::Null => {}
                    ColumnOption::Default(Expr::Nested(_)) => {}
                    ColumnOption::OnUpdate(e) if matches!(temporal::current(&e), Some(Ok(Term::Clock(ref name, _))) if name == "CURRENT_TIMESTAMP" || name == "NOW") =>
                    {
                        require(
                            matches!(column.kind, DataType::Datetime(_) | DataType::Timestamp(..)),
                            "1294 HY000 Invalid ON UPDATE clause",
                        )?;
                    }
                    ColumnOption::Default(e) if temporal::current(&e).is_some() => {
                        require(
                            matches!(column.kind, DataType::Datetime(_) | DataType::Timestamp(..)),
                            "1067 42000 Invalid default",
                        )?;
                    }
                    ColumnOption::Default(e) => {
                        column.default = Term::bind(&e, &vec![], &mut [].iter())?.eval(&[])?
                    }
                    ColumnOption::Unique { is_primary, .. } => keys.push((
                        if is_primary {
                            "PRIMARY".into()
                        } else {
                            column.name.clone()
                        },
                        vec![d.name.clone()],
                        true,
                        is_primary,
                    )),
                    ColumnOption::DialectSpecific(tokens)
                        if tokens.len() == 1
                            && tokens[0].to_string().eq_ignore_ascii_case("AUTO_INCREMENT") =>
                    {
                        require(
                            t.auto.is_none() && numbers::bounds(&column.kind).is_some(),
                            "invalid AUTO_INCREMENT",
                        )?;
                        t.auto = Some(i);
                        column.required = true;
                    }
                    _ => return Err("unsupported column constraint".into()),
                }
            }
            if let DataType::Decimal(spec) = column.kind {
                precision(spec)?;
            }
            if let DataType::Time(Some(p), _)
            | DataType::Timestamp(Some(p), _)
            | DataType::Datetime(Some(p)) = column.kind
            {
                require(p <= 6, "1426 42000 Too-big precision")?;
            }
            if column.default != Null {
                let mut value = column.default.clone();
                column.normalize(&mut value)?;
                column.default = value;
            }
            t.columns.push(column);
        }
        require(
            (0..t.columns.len()).any(|i| !t.hidden(i)),
            "4028 HY000 A table must have at least one visible column.",
        )?;
        t.layout()?;
        for key in c.constraints {
            let spec = match key {
                TableConstraint::FulltextOrSpatial {
                    fulltext: false,
                    columns,
                    opt_index_name,
                    ..
                } => {
                    let name = opt_index_name
                        .or_else(|| columns.first().cloned())
                        .ok_or("empty spatial index")?;
                    t.spatial(name.value, t.fields(&columns)?)?;
                    std::rc::Rc::make_mut(t.definition.as_mut().unwrap())
                        .constraints
                        .retain(|k| {
                            !matches!(
                                k,
                                TableConstraint::FulltextOrSpatial {
                                    fulltext: false,
                                    ..
                                }
                            )
                        });
                    continue;
                }
                TableConstraint::Check { .. } | TableConstraint::ForeignKey { .. } => continue,
                TableConstraint::PrimaryKey { columns, .. } => {
                    ("PRIMARY".into(), columns, true, true)
                }
                TableConstraint::Unique {
                    columns,
                    index_name,
                    name,
                    ..
                } => (
                    index_name.or(name).map_or_else(
                        || columns.first().map(|n| n.value.clone()).unwrap_or_default(),
                        |n| n.value,
                    ),
                    columns,
                    true,
                    false,
                ),
                TableConstraint::Index { columns, name, .. } => (
                    name.map_or_else(
                        || columns.first().map(|n| n.value.clone()).unwrap_or_default(),
                        |n| n.value,
                    ),
                    columns,
                    false,
                    false,
                ),
                _ => return Err("unsupported table constraint".into()),
            };
            keys.push(spec);
        }
        for (name, cols, unique, primary) in keys {
            let fields = t.fields(&cols)?;
            if primary {
                for i in &fields {
                    t.columns[*i].required = true;
                }
            }
            t.index(name, fields, unique)?;
        }
        t.install_foreign_indexes(candidates, retained)?;
        if let Some(i) = t.auto {
            require(
                t.indexes.values().any(|idx| idx.fields.first() == Some(&i)),
                "AUTO_INCREMENT needs an index",
            )?;
        }
        for (i, expr) in t.options.expressions.iter().enumerate() {
            let term = Term::bind(expr, &t.scope(""), &mut [].iter())?;
            let name = format!("functional_index_{i}");
            require(!t.indexes.contains_key(&name), "duplicate index")?;
            t.indexes.insert(
                name,
                Index {
                    label: format!("functional_index_{i}"),
                    fields: vec![],
                    unique: false,
                    prefixes: vec![],
                    expression: Some(std::rc::Rc::new(term)),
                    entries: Tree::new(),
                },
            );
        }
        if !t.options.partition.is_empty() {
            t.scheme = Some(std::rc::Rc::new(partition::Scheme::parse(
                &t,
                &t.options.partition,
            )?));
        }
        t.validate_visibility()?;
        t.rules = std::rc::Rc::new(Rules::bind(&t)?);
        Ok(t)
    }
    fn fields(&self, names: &[Ident]) -> Result<Vec<usize>> {
        let scope = self.scope("");
        names
            .iter()
            .map(|n| col(&scope, &Expr::Identifier(n.clone())))
            .collect()
    }
    pub fn index(&mut self, name: String, fields: Vec<usize>, unique: bool) -> Result<()> {
        let label = name;
        let name = label.to_ascii_lowercase();
        require(
            !fields.is_empty() && !self.indexes.contains_key(&name),
            "empty or duplicate index",
        )?;
        require(
            fields
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                == fields.len(),
            "duplicate index column",
        )?;
        require(
            fields
                .iter()
                .all(|&i| self.columns[i].kind != DataType::JSON),
            "3152 42000 JSON column cannot be indexed directly",
        )?;
        let prefixes = self.key_parts(&name, &fields, unique)?;
        let mut idx = Index {
            label,
            prefixes,
            expression: None,
            fields,
            unique,
            entries: Tree::new(),
        };
        for (id, row) in self.rows.iter() {
            idx.change(*id, row, true)?;
        }
        if name == "primary" {
            self.implicit_primary = None;
        } else if unique
            && self.implicit_primary.is_none()
            && !self.indexes.contains_key("primary")
            && idx.fields.iter().all(|&i| self.columns[i].required)
        {
            self.implicit_primary = Some(name.clone());
        }
        if let Some(names) = &mut self.stats_names {
            names.insert(idx.label.clone());
        }
        self.indexes.insert(name, idx);
        Ok(())
    }
    pub fn lookup(&self, i: usize, v: &Cell) -> Result<Option<Vec<u64>>> {
        if *v == Null {
            return Ok(Some(vec![]));
        }
        let Some((_, idx)) = self.indexes.iter().find(|(name, idx)| {
            !self.options.hidden_indexes.contains(*name)
                && idx.fields == [i]
                && idx.prefixes == [None]
        }) else {
            return Ok(None);
        };
        if matches!(
            self.columns[i].kind,
            DataType::Decimal(_) | DataType::Timestamp(..)
        ) {
            return Ok(None);
        }
        if binary::width(&self.columns[i].kind).is_some() {
            let bytes = match v {
                Bytes(b) => b.clone(),
                Text(t) => t.as_bytes().to_vec(),
                _ => return Ok(None),
            };
            return Ok(Some(
                idx.entries
                    .get(&vec![Bytes(bytes)])
                    .map_or_else(Vec::new, |b| b.iter().copied().collect()),
            ));
        }
        let string = matches!(
            self.columns[i].kind,
            DataType::Text
                | DataType::TinyText
                | DataType::MediumText
                | DataType::LongText
                | DataType::Varchar(_)
                | DataType::Enum(_, _)
                | DataType::Char(_)
                | DataType::Time(..)
                | DataType::Timestamp(..)
                | DataType::Date
                | DataType::Datetime(_)
                | DataType::Set(_)
        );
        if string != matches!(v, Text(_) | Collated(_)) || matches!(v, Fixed(_) | Real(_) | Wide(_))
        {
            return Ok(None);
        }
        let key = if matches!(
            self.columns[i].kind,
            DataType::Varchar(_)
                | DataType::Char(_)
                | DataType::Text
                | DataType::TinyText
                | DataType::MediumText
                | DataType::LongText
        ) {
            v.with_mode(&self.columns[i].collation)
        } else {
            v.clone()
        };
        Ok(Some(
            idx.entries
                .get(&vec![key])
                .map_or_else(Vec::new, |b| b.iter().copied().collect()),
        ))
    }
    pub fn matching(&self, p: &Term) -> Result<Vec<u64>> {
        if let Some((i, v)) = p.equality() {
            if let Some(ids) = self.lookup(i, v)? {
                return Ok(ids);
            }
        }
        let mut ids = vec![];
        for (id, row) in self.rows.iter() {
            if p.matches(row)? {
                ids.push(*id)
            }
        }
        Ok(ids)
    }
    fn put(&mut self, id: u64, row: Row) -> Result<()> {
        self.put_checked(id, row, &mut Default::default())
    }
    fn put_checked(
        &mut self,
        id: u64,
        mut row: Row,
        d: &mut diagnostics::Diagnostics,
    ) -> Result<()> {
        self.normalize_row(&mut row, d)?;
        self.store_row(id, row)
    }
    fn normalize_row(&mut self, row: &mut Row, d: &mut diagnostics::Diagnostics) -> Result<()> {
        d.row += 1;
        for (i, c) in self.columns.iter().enumerate() {
            if let Some(term) = self.rules.generated.get(&i) {
                row[i] = term.eval(&row)?;
                if matches!(c.kind, DataType::Varchar(_) | DataType::Char(_))
                    && matches!(row[i], Num(_) | Fixed(_))
                {
                    row[i] = Text(match &row[i] {
                        Num(n) => n.to_string(),
                        Fixed(n) => n.to_string(),
                        _ => unreachable!(),
                    });
                }
            }
            if row[i] == Null && c.required {
                return Err(format!("1048 23000 Column '{}' cannot be null", c.name));
            }
            if let Text(s) = &mut row[i] {
                let cut = match &c.kind {
                    DataType::Varchar(Some(CharacterLength::IntegerLength { length, .. }))
                    | DataType::Char(Some(CharacterLength::IntegerLength { length, .. })) => {
                        s.char_indices().nth(*length as usize).map(|(i, _)| i)
                    }
                    // The TEXT family limits encoded bytes. Truncation must preserve UTF-8.
                    DataType::TinyText if s.len() > 255 => Some(s.floor_char_boundary(255)),
                    DataType::Text if s.len() > 65535 => Some(s.floor_char_boundary(65535)),
                    DataType::MediumText if s.len() > 16777215 => {
                        Some(s.floor_char_boundary(16777215))
                    }
                    _ => None,
                };
                if let Some(cut) = cut {
                    if !d.relaxed {
                        return Err(format!(
                            "1406 22001 Data too long for column '{}' at row {}",
                            c.name, d.row
                        ));
                    }
                    s.truncate(cut);
                    d.messages.push((
                        1265,
                        format!("Data truncated for column '{}' at row {}", c.name, d.row),
                    ));
                }
            }
            if let Err(e) = c.normalize(&mut row[i]) {
                if let Some((min, max)) =
                    numbers::bounds(&c.kind).filter(|_| e.starts_with("1264 "))
                {
                    let msg = format!(
                        "Out of range value for column '{}' at row {}",
                        c.name, d.row
                    );
                    if !d.relaxed {
                        return Err(format!("1264 22003 {msg}"));
                    }
                    let n = if row[i].big()? < bigdecimal::BigDecimal::from(0) {
                        min
                    } else {
                        max
                    };
                    row[i] = if n > i64::MAX as i128 {
                        Unsigned(n as u64)
                    } else {
                        Num(n as i64)
                    };
                    d.messages.push((1264, msg));
                } else {
                    return Err(e);
                }
            }
        }
        if let Some(s) = &self.scheme {
            s.route(&row)?;
        }
        for (name, check) in &self.rules.checks {
            if !check.passes_check(&row)? {
                return Err(format!("3819 HY000 Check constraint '{name}' is violated."));
            }
        }
        if let Some(i) = self.auto {
            if let Num(n) = row[i] {
                self.next = self
                    .next
                    .max(n.checked_add(1).ok_or("AUTO_INCREMENT overflow")?);
            }
        }
        Ok(())
    }
    fn store_row(&mut self, id: u64, row: Row) -> Result<()> {
        self.store_named_row(id, row, None)
    }
    fn duplicate_message(table: &str, name: &str, key: &[Cell]) -> String {
        let key_name = if name == "primary" { "PRIMARY" } else { name };
        let entry = key
            .iter()
            .map(functions::string)
            .collect::<Vec<_>>()
            .join("-");
        format!("Duplicate entry '{entry}' for key '{table}.{key_name}'")
    }
    fn store_named_row(&mut self, id: u64, row: Row, table: Option<&str>) -> Result<()> {
        for (name, idx) in self.indexes.iter_mut() {
            if let Err(error) = idx.change(id, &row, true) {
                if let Some(table) = table.filter(|_| error.starts_with("1062 ")) {
                    let message = Self::duplicate_message(table, name, &idx.key(&row)?);
                    return Err(format!("1062 23000 {message}"));
                }
                return Err(error);
            }
        }
        self.rows.insert_mut(id, row);
        Ok(())
    }
    fn conflicts(&self, row: &Row, table: &str) -> Result<Vec<(u64, String)>> {
        let mut hits = Vec::new();
        for (name, idx) in self.indexes.iter().filter(|(_, idx)| idx.unique) {
            let key = idx.key(row)?;
            if key.contains(&Null) {
                continue;
            }
            if let Some(id) = idx.entries.get(&key).and_then(|set| set.iter().next()) {
                let hit = (*id, Self::duplicate_message(table, name, &key));
                if name == "primary" {
                    hits.insert(0, hit)
                } else {
                    hits.push(hit)
                }
            }
        }
        Ok(hits)
    }
    pub fn insert(
        &mut self,
        i: Insert,
        source: Option<(Vec<String>, Vec<Row>)>,
        args: &mut Args,
        writes: &mut Writes,
        before: &[program::RowProgram],
        d: &mut diagnostics::Diagnostics,
        db: &Database,
    ) -> Result<Value> {
        require(
            i.returning.is_none()
                && i.partitioned.is_none()
                && !i.overwrite
                && !(i.on.is_some() && i.replace_into),
            "unsupported INSERT",
        )?;
        let fields = if let Some(view) = &writes.view {
            if i.columns.is_empty() {
                view.fields.clone()
            } else {
                let scope = view.scope("");
                i.columns
                    .iter()
                    .map(|n| col(&scope, &Expr::Identifier(n.clone())))
                    .collect::<Result<_>>()?
            }
        } else if i.columns.is_empty() {
            (0..self.columns.len())
                .filter(|&i| !self.hidden(i))
                .collect()
        } else {
            self.fields(&i.columns)?
        };
        require(
            fields
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                == fields.len(),
            "duplicate column",
        )?;
        let mismatch = "1136 21S01 Column count doesn't match value count at row 1";
        let inputs: Vec<Vec<Option<Cell>>> = if let Some((names, rows)) = source {
            require(names.len() == fields.len(), mismatch)?;
            rows.into_iter()
                .map(|r| r.into_iter().map(Some).collect())
                .collect()
        } else {
            let q = i.source.ok_or("expected VALUES")?;
            plain(&q)?;
            require(q.order_by.is_none(), "unsupported INSERT order")?;
            let SetExpr::Values(values) = *q.body else {
                return Err("expected VALUES".into());
            };
            require(!values.rows.is_empty(), "empty VALUES")?;
            let mut batch = Vec::with_capacity(values.rows.len());
            for (position, exprs) in values.rows.iter().enumerate() {
                if fields.len() != exprs.len() {
                    return Err(format!(
                        "1136 21S01 Column count doesn't match value count at row {}",
                        position + 1
                    ));
                }
                batch.push(exprs.iter().map(|e| {
                    if matches!(e,Expr::Identifier(n) if n.quote_style.is_none()&&n.value.eq_ignore_ascii_case("DEFAULT")){Ok(None)}
                    else {db.insert_value(e,args).map(Some)}
                }).collect::<Result<_>>()?);
            }
            batch
        };
        let table = &table_name(&i.table_name)?.value;
        let mut edits = vec![];
        if let Some(action) = i.on {
            let OnInsert::DuplicateKeyUpdate(assignments) = action else {
                return Err("unsupported ON CONFLICT".into());
            };
            let scope_for = |alias: &str| {
                writes
                    .view
                    .as_ref()
                    .map_or_else(|| self.scope(alias), |v| v.scope(alias))
            };
            let mut scope = scope_for(table);
            // Incoming columns occupy the second half of the row and need a qualifier.
            // NUL cannot occur in a SQL identifier.
            let alias = if let Some(alias) = &i.insert_alias {
                let name = &single(&alias.row_alias)?.value;
                require(name != table, "1066 42000 Not unique table/alias")?;
                name.as_str()
            } else {
                ""
            };
            let mut incoming = scope_for(&format!("\0{alias}"));
            if let Some(names) = i
                .insert_alias
                .as_ref()
                .and_then(|a| a.col_aliases.as_ref())
                .filter(|names| !names.is_empty())
            {
                require(
                    names.len() == fields.len(),
                    "1353 HY000 Column count mismatch",
                )?;
                for (&j, name) in fields.iter().zip(names) {
                    incoming[j].1 = name.value.clone();
                }
            }
            scope.extend(incoming);
            for a in assignments {
                let AssignmentTarget::ColumnName(target) = a.target else {
                    return Err("expected column".into());
                };
                let j = col(&scope, &Expr::Identifier(single(&target)?.clone()))?;
                require(
                    !self.rules.generated.contains_key(&j),
                    "generated column is read-only",
                )?;
                let term = Term::bind(&a.value, &scope, args)?;
                if alias.is_empty() && (self.columns.len()..scope.len()).any(|k| term.references(k))
                {
                    d.messages.push((1287,"'VALUES function' is deprecated and will be removed in a future release. Please use an alias (INSERT INTO ... VALUES (...) AS alias) and replace VALUES(col) in the ON DUPLICATE KEY UPDATE clause with alias.col instead".into()));
                }
                edits.push((j, term));
            }
        }
        if inputs.is_empty() {
            return Ok(json!({"affectedRows":0,"insertId":0}));
        }
        let mut count = 0;
        d.relaxed |= i.ignore;

        let mut last = 0;
        let mut first = None;
        #[cfg(not(target_arch = "wasm32"))]
        let mut trailing = None;
        for input in inputs {
            #[cfg(not(target_arch = "wasm32"))]
            d.messages.extend(trailing.take());
            let mut row: Row = self.columns.iter().map(|c| c.default.clone()).collect();
            let mut supplied = vec![false; self.columns.len()];
            for (&j, cell) in fields.iter().zip(input) {
                if let Some(value) = cell {
                    require(
                        !self.rules.generated.contains_key(&j),
                        "generated column is read-only",
                    )?;
                    row[j] = value;
                    supplied[j] = true;
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(&(missing, extra)) = writes.load_warnings.get(d.row) {
                let number = d.row + 1;
                for _ in 0..missing {
                    d.messages.push((
                        1261,
                        format!("Row {number} doesn't contain data for all columns"),
                    ));
                }
                // MySQL discards extra data after attempting the write, so a
                // duplicate-key warning for this row comes before 1262.
                if extra {
                    trailing = Some((1262, format!("Row {number} was truncated; it contained more data than there were input columns")));
                }
            }
            for (j, c) in self.columns.iter().enumerate() {
                require(
                    supplied[j] || !self.options.no_default.contains(&c.name),
                    "1364 HY000 Field does not have a default value",
                )?;
            }
            let mut generated = None;
            if let Some(j) = self.auto {
                if row[j] == Null || (!d.preserve_zero && row[j] == Num(0)) {
                    generated = Some(self.next);
                    row[j] = Num(self.next);
                }
            }
            for (&i, expr) in &self.rules.defaults {
                if !supplied[i] {
                    row[i] = expr.eval(&row)?;
                }
            }
            for action in before {
                action.apply(&mut row, None)?;
            }
            self.normalize_row(&mut row, d)?;
            if let Some(view) = &writes.view {
                if !view.accept(&row, i.ignore, d)? {
                    continue;
                }
            }
            if i.ignore || i.replace_into || !edits.is_empty() {
                let hits = self.conflicts(&row, table)?;
                if let Some(&(id, ref message)) = hits.first() {
                    if !edits.is_empty() {
                        let mut updated =
                            self.rows.get(&id).ok_or("missing duplicate row")?.clone();
                        updated.extend(row);
                        for (j, term) in &edits {
                            updated[*j] = term.eval(&updated)?;
                        }
                        updated.truncate(self.columns.len());
                        self.apply_update_clocks(
                            self.rows.get(&id).unwrap(),
                            &mut updated,
                            &edits,
                        )?;
                        d.row -= 1;
                        self.normalize_row(&mut updated, d)?;
                        if let Some(view) = &writes.view {
                            if !view.accept(&updated, i.ignore, d)? {
                                continue;
                            }
                        }
                        let prior = self.rows.get(&id).unwrap();
                        if updated.iter().zip(prior).any(|(a, b)| a.raw() != b.raw()) {
                            if i.ignore {
                                if let Some((_, message)) = self
                                    .conflicts(&updated, table)?
                                    .into_iter()
                                    .find(|(hit, _)| *hit != id)
                                {
                                    d.messages.push((1062, message));
                                    continue;
                                }
                            }
                            if let Some(j) = self.auto {
                                if let Num(n) = updated[j] {
                                    last = n
                                }
                            }
                            #[cfg(not(target_arch = "wasm32"))]
                            writes.image(Some(prior), Some(&updated));
                            self.remove_row(id)?;
                            self.store_named_row(id, updated, Some(table))?;
                            count += 2;
                        } else if d.found_rows {
                            count += 1;
                        }
                        writes.ids.push(id);
                        continue;
                    }
                    if i.ignore {
                        d.messages.push((1062, message.clone()));
                        continue;
                    }
                    for (id, _) in hits {
                        if self.rows.contains_key(&id) {
                            #[cfg(not(target_arch = "wasm32"))]
                            writes.image(self.rows.get(&id), None);
                            self.remove_row(id)?;
                            writes.ids.push(id);
                            count += 1;
                        }
                    }
                }
            }
            first = first.or(generated);
            if let Some(j) = self.auto {
                if let Num(n) = row[j] {
                    last = n
                }
            }
            self.serial += 1;
            #[cfg(not(target_arch = "wasm32"))]
            writes.image(None, Some(&row));
            self.store_named_row(self.serial, row, Some(table))?;
            writes.ids.push(self.serial);
            count += 1;
        }
        #[cfg(not(target_arch = "wasm32"))]
        d.messages.extend(trailing);
        let id = first.unwrap_or(last);
        Ok(json!({"affectedRows":count,"insertId":id}))
    }
    fn apply_update_clocks(&self, old: &Row, row: &mut Row, edits: &[(usize, Term)]) -> Result<()> {
        if !self.rules.updates.is_empty() && row.iter().zip(old).any(|(a, b)| a.raw() != b.raw()) {
            for (&i, clock) in &self.rules.updates {
                if !edits.iter().any(|(field, _)| *field == i) {
                    row[i] = clock.eval(row)?;
                }
            }
        }
        Ok(())
    }

    pub fn modify(
        &mut self,
        scope: &Scope,
        set: Option<Vec<Assignment>>,
        filter: Option<Expr>,
        args: &mut Args,
        writes: &mut Writes,
        before: &[program::RowProgram],
        d: &mut diagnostics::Diagnostics,
    ) -> Result<Value> {
        let delete = set.is_none();
        let mut edits = vec![];
        for a in set.unwrap_or_default() {
            let AssignmentTarget::ColumnName(n) = a.target else {
                return Err("expected column".into());
            };
            let field = col(scope, &Expr::Identifier(single(&n)?.clone()))?;
            require(
                !self.rules.generated.contains_key(&field),
                "generated column is read-only",
            )?;
            edits.push((field, Term::bind(&a.value, scope, args)?));
        }
        let p = predicate(filter.as_ref(), scope, args)?;
        let mut ids = self.matching(&p)?;
        if let Some(view) = &writes.view {
            let mut visible = Vec::new();
            for id in ids {
                if view.visible(self.rows.get(&id).unwrap())? {
                    visible.push(id);
                }
            }
            ids = visible;
        }
        writes.ids.extend_from_slice(&ids);
        let mut changed = 0;
        for &id in &ids {
            let old = self.rows.get(&id).unwrap();
            let mut row = old.clone();
            for (j, e) in &edits {
                row[*j] = e.eval(&row)?;
            }
            self.apply_update_clocks(old, &mut row, &edits)?;
            for action in before {
                action.apply(&mut row, (!delete).then_some(old))?;
            }
            if !delete && row == *old {
                continue;
            }
            changed += 1;
            for idx in self.indexes.values_mut() {
                idx.change(id, old, false)?;
            }
            #[cfg(not(target_arch = "wasm32"))]
            let prior = writes.images.as_ref().map(|_| old.clone());
            if delete {
                self.rows.remove_mut(&id);
            } else {
                self.normalize_row(&mut row, d)?;
                if let Some(view) = &writes.view {
                    view.accept(&row, false, d)?;
                }
                self.store_row(id, row)?;
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let (Some(images), Some(prior)) = (&mut writes.images, prior) {
                let next = self.rows.get(&id);
                if !next.is_some_and(|v| v.iter().zip(&prior).all(|(a, b)| a.raw() == b.raw())) {
                    images.push((Some(prior), next.cloned()));
                }
            }
        }
        if delete {
            Ok(json!({"affectedRows":ids.len()}))
        } else {
            Ok(json!({"affectedRows":ids.len(),"changedRows":changed}))
        }
    }
}

impl Table {
    pub(super) fn keep_sequence(&self, current: &Self) -> Option<Self> {
        if self.auto.is_none() || current.next <= self.next {
            return None;
        }
        Some(Self {
            next: current.next,
            ..self.clone()
        })
    }
}

fn is_point(t: &DataType) -> bool {
    matches!(t,DataType::Custom(n,args) if args.is_empty()&&n.to_string().eq_ignore_ascii_case("POINT"))
}

fn valid_date(s: &str) -> bool {
    let mut pieces = s.split('-');
    let (Some(y), Some(m), Some(d), None) =
        (pieces.next(), pieces.next(), pieces.next(), pieces.next())
    else {
        return false;
    };
    if y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return false;
    }
    let (Ok(y), Ok(m), Ok(d)) = (y.parse::<u32>(), m.parse::<u32>(), d.parse::<u32>()) else {
        return false;
    };
    let days = match m {
        2 if y % 400 == 0 || y % 4 == 0 && y % 100 != 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    y >= 1000 && d > 0 && d <= days
}

pub(crate) fn cast(mut value: Cell, kind: &DataType) -> Result<Cell> {
    if value == Null {
        return Ok(Null);
    }
    match kind {
        DataType::Custom(n, _) if n.to_string().eq_ignore_ascii_case("signed") => {
            if let Unsigned(n) = value {
                return Ok(Num(n as i64));
            }
            return value.raw().integer(i64::MIN as i128, i64::MAX as i128);
        }
        DataType::Custom(n, _) if n.to_string().eq_ignore_ascii_case("unsigned") => {
            if let Num(n) = value {
                if n < 0 {
                    return Ok(Unsigned(n as u64));
                }
            }
            return value.raw().integer(0, u64::MAX as i128);
        }
        DataType::Char(limit) => {
            let raw = match value.json() {
                Value::String(s) => s,
                v => v.to_string(),
            };
            return Ok(Text(
                if let Some(CharacterLength::IntegerLength { length, .. }) = limit {
                    raw.chars().take(*length as usize).collect()
                } else {
                    raw
                },
            ));
        }
        DataType::Date
        | DataType::Datetime(_)
        | DataType::Time(..)
        | DataType::Decimal(_)
        | DataType::JSON => {}
        _ => return Err("unsupported CAST".into()),
    }
    let column = Column {
        name: "CAST".into(),
        kind: kind.clone(),
        required: false,
        default: Null,
        collation: String::new(),
    };
    column.normalize(&mut value)?;
    Ok(value)
}

impl Table {
    pub(crate) fn remove_row(&mut self, id: u64) -> Result<()> {
        if let Some(row) = self.rows.get(&id) {
            for idx in self.indexes.values_mut() {
                idx.change(id, row, false)?;
            }
            self.rows.remove_mut(&id);
        }
        Ok(())
    }
    // Apply only this transaction's writes over a more recent committed root.
    pub(crate) fn merge_rows(&self, base: &Table, latest: &Table) -> Result<Table> {
        self.overlay_rows(base, latest, true)
    }
    // Project a transaction's own changes onto its original consistent read view.
    pub(crate) fn overlay_rows(
        &self,
        base: &Table,
        latest: &Table,
        check_conflicts: bool,
    ) -> Result<Table> {
        const STALE: &str = "1213 40001 concurrent modification, retry transaction";
        require(
            std::rc::Rc::ptr_eq(
                base.definition.as_ref().ok_or(STALE)?,
                latest.definition.as_ref().ok_or(STALE)?,
            ),
            STALE,
        )?;
        let mut merged = latest.clone();
        let changed = |a: Option<&Row>, b: Option<&Row>| {
            a != b
                || matches!((a,b),(Some(a),Some(b)) if a.iter().zip(b).any(|(x,y)|matches!(x,Collated(_))&&x.raw()!=y.raw()))
        };
        for (id, old) in base.rows.iter() {
            if changed(Some(old), self.rows.get(id)) {
                require(
                    !check_conflicts || !changed(Some(old), latest.rows.get(id)),
                    STALE,
                )?;
                if latest.rows.contains_key(id) {
                    merged.remove_row(*id)?;
                }
            }
        }
        for (id, row) in self.rows.iter() {
            if changed(Some(row), base.rows.get(id)) {
                require(
                    base.rows.contains_key(id) || !latest.rows.contains_key(id),
                    STALE,
                )?;
                merged.put(*id, row.clone())?;
            }
        }
        merged.next = merged.next.max(self.next);
        merged.serial = merged.serial.max(self.serial);
        Ok(merged)
    }
}
impl Table {
    pub(crate) fn reserve_from(&mut self, other: &Table) {
        self.serial = self.serial.max(other.serial);
        self.next = self.next.max(other.next);
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Table {
    pub(crate) fn temporal_type(&self, name: &str) -> Option<u8> {
        match self
            .columns
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name))?
            .kind
        {
            DataType::Date => Some(10),
            DataType::Datetime(_) => Some(12),
            DataType::Timestamp(..) => Some(7),
            _ => None,
        }
    }
}
