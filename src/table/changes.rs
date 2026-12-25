// Record direct writes in execution order. On SQL-layer FK profiles,
// cascades precede their parent event, deepest child first.
use super::*;
use std::{cmp::Reverse, rc::Rc};

pub struct RowChanges {
    pub schema: String,
    pub name: String,
    pub types: Vec<u8>,
    pub metadata: Vec<u8>,
    pub nullable: Vec<u8>,
    pub signedness: Vec<u8>,
    pub flags: u16,
    pub rows: Vec<(u8, Vec<u8>)>,
}

mod json;
mod packed;

enum Format<'a> {
    Integer(usize),
    Float(usize),
    Decimal(u8, u8),
    Temporal(u8, u8),
    String(usize),
    Char(usize),
    Blob(usize),
    Bit(u8),
    Json,
    Point,
    Enum(&'a [EnumMember], usize),
    Set(&'a [String], usize),
}

fn format(column: &Column) -> Option<(u8, Format<'_>, bool)> {
    use DataType::*;
    let int = |ty, n, unsigned| Some((ty, Format::Integer(n), unsigned));
    let temporal =
        |ty, p: Option<u64>| Some((ty, Format::Temporal(ty, p.unwrap_or(0) as u8), false));
    let char_width = || match column.collation.split('_').next()? {
        "ascii" => Some(1),
        "utf8mb3" | "utf8" => Some(3),
        "utf8mb4" => Some(4),
        _ => None,
    };
    match column.kind {
        Bool | Boolean | TinyInt(_) => int(1, 1, false),
        UnsignedTinyInt(_) => int(1, 1, true),
        SmallInt(_) => int(2, 2, false),
        UnsignedSmallInt(_) => int(2, 2, true),
        MediumInt(_) => int(9, 3, false),
        UnsignedMediumInt(_) => int(9, 3, true),
        Int(_) | Integer(_) => int(3, 4, false),
        UnsignedInt(_) | UnsignedInteger(_) => int(3, 4, true),
        BigInt(_) => int(8, 8, false),
        UnsignedBigInt(_) => int(8, 8, true),
        Float(None | Some(0..=24)) => Some((4, Format::Float(4), false)),
        Double | DoublePrecision | Float(Some(25..=53)) => Some((5, Format::Float(8), false)),
        Decimal(spec) => {
            let (p, s) = precision(spec).ok()?;
            Some((246, Format::Decimal(p as u8, s as u8), false))
        }
        JSON => Some((245, Format::Json, false)),
        ref kind if is_point(kind) => Some((255, Format::Point, false)),
        Date => temporal(10, None),
        Timestamp(p, _) => temporal(17, p),
        Datetime(p) => temporal(18, p),
        Time(p, _) => temporal(19, p),
        Varchar(Some(CharacterLength::IntegerLength { length, .. })) => {
            let max = u16::try_from(length.checked_mul(char_width()?)?).ok()?;
            Some((15, Format::String(max as usize), false))
        }
        Varbinary(Some(length)) if length <= 65535 => {
            Some((15, Format::String(length as usize), false))
        }
        Char(Some(CharacterLength::IntegerLength { length, .. })) if length <= 255 => {
            Some((254, Format::Char((length * char_width()?) as usize), false))
        }
        Char(None) => Some((254, Format::Char(char_width()? as usize), false)),
        Binary(Some(n)) if n <= 255 => Some((254, Format::Char(n as usize), false)),
        TinyText
        | DataType::Text
        | MediumText
        | LongText
        | TinyBlob
        | Blob(_)
        | MediumBlob
        | LongBlob => {
            if binary::width(&column.kind).is_none() {
                char_width()?;
            }
            let width = match column.kind {
                TinyText | TinyBlob => 1,
                MediumText | MediumBlob => 3,
                LongText | LongBlob => 4,
                _ => 2,
            };
            Some((252, Format::Blob(width), false))
        }
        Bit(n) if (1..=64).contains(&n.unwrap_or(1)) => {
            Some((16, Format::Bit(n.unwrap_or(1) as u8), false))
        }
        Enum(ref opts, _) if opts.len() <= 65535 => Some((
            254,
            Format::Enum(opts, if opts.len() > 255 { 2 } else { 1 }),
            false,
        )),
        Set(ref opts) if (1..=64).contains(&opts.len()) => {
            let width = match opts.len().div_ceil(8) {
                6.. => 8,
                n => n,
            };
            Some((254, Format::Set(opts, width), false))
        }
        _ => None,
    }
}

fn encode(row: &Row, formats: &[Format<'_>]) -> Option<Vec<u8>> {
    let mut bytes = vec![0; row.len().div_ceil(8)];
    for (i, (v, kind)) in row.iter().zip(formats).enumerate() {
        let raw;
        let value = if matches!(v, Collated(_)) {
            raw = v.raw();
            &raw
        } else {
            v
        };
        match (kind, value) {
            (_, Null) => bytes[i / 8] |= 1 << (i % 8),
            (Format::Json, Document(text)) => json::write(&mut bytes, text)?,
            (Format::Point, Point(x, y)) => {
                // Four-byte SRID followed by a little-endian WKB point.
                bytes.extend(25u32.to_le_bytes());
                bytes.extend(0u32.to_le_bytes());
                bytes.push(1);
                bytes.extend(1u32.to_le_bytes());
                for coordinate in [x, y] {
                    bytes.extend(coordinate.to_string().parse::<f64>().ok()?.to_le_bytes());
                }
            }
            (Format::Integer(n), Num(v)) => bytes.extend(&v.to_le_bytes()[..*n]),
            (Format::Integer(n), Unsigned(v)) => bytes.extend(&v.to_le_bytes()[..*n]),
            (Format::Float(4), Real(v)) => {
                bytes.extend(v.to_string().parse::<f32>().ok()?.to_le_bytes())
            }
            (Format::Float(8), Real(v)) => {
                bytes.extend(v.to_string().parse::<f64>().ok()?.to_le_bytes())
            }
            (Format::Decimal(p, s), Fixed(v)) => {
                packed::decimal(&mut bytes, &v.to_string(), *p, *s)?
            }
            (Format::Decimal(p, s), Wide(v)) => {
                packed::decimal(&mut bytes, &v.to_plain_string(), *p, *s)?
            }
            (Format::Temporal(ty, p), Text(t) | Timestamp(t)) => {
                packed::temporal(&mut bytes, *ty, *p, t)?
            }
            (Format::Bit(bits), Num(n)) => {
                bytes.extend(&n.to_be_bytes()[8 - bits.div_ceil(8) as usize..])
            }
            (Format::Enum(opts, width), Text(s)) => {
                let n = opts
                    .iter()
                    .position(|o| matches!(o, EnumMember::Name(v) if v == s))?
                    + 1;
                bytes.extend(&(n as u16).to_le_bytes()[..*width]);
            }
            (Format::Set(opts, width), Text(s)) => {
                let mut mask = 0u64;
                for item in s.split(',').filter(|_| !s.is_empty()) {
                    mask |= 1 << opts.iter().position(|o| o == item)?;
                }
                bytes.extend(&mask.to_le_bytes()[..*width]);
            }
            (Format::String(_) | Format::Char(_) | Format::Blob(_), cell) => {
                let data = match cell {
                    Text(s) => s.as_bytes(),
                    Bytes(b) => b.as_slice(),
                    _ => return None,
                };
                let width = match kind {
                    Format::Blob(w) if (data.len() as u64) < (1u64 << (8 * w)) => *w,
                    Format::String(max) | Format::Char(max) if data.len() <= *max => {
                        if *max > 255 {
                            2
                        } else {
                            1
                        }
                    }
                    _ => return None,
                };
                bytes.extend(&(data.len() as u32).to_le_bytes()[..width]);
                bytes.extend(data);
            }
            _ => return None,
        }
    }
    Some(bytes)
}

#[derive(Clone, Default)]
pub(crate) struct RowLog {
    statements: Tree<(usize, Reverse<usize>), Rc<RowChanges>>,
    bytes: usize,
    unsupported: bool,
}

impl RowLog {
    pub(crate) fn append(
        &mut self,
        key: &str,
        table: &Table,
        flags: u16,
        images: Vec<(Option<Row>, Option<Row>)>,
    ) {
        let position = self.statements.size();
        self.record(position, key, table, flags | 1, images);
    }

    pub(crate) fn cascade(
        &mut self,
        previous: &RowLog,
        key: &str,
        table: &Table,
        flags: u16,
        images: Vec<(Option<Row>, Option<Row>)>,
    ) {
        // The source already applied this action. Relax checks until the
        // parent image is replayed and keep the statement open.
        self.record(previous.statements.size(), key, table, flags | 2, images);
    }

    fn record(
        &mut self,
        position: usize,
        key: &str,
        table: &Table,
        flags: u16,
        images: Vec<(Option<Row>, Option<Row>)>,
    ) {
        if self.unsupported {
            return;
        }
        let Some(change) = RowChanges::capture(key, table, flags, images) else {
            self.unsupported = true;
            return;
        };
        self.bytes += change.rows.iter().map(|(_, row)| row.len()).sum::<usize>()
            + change.types.len()
            + change.metadata.len()
            + change.nullable.len()
            + change.signedness.len()
            + change.schema.len()
            + change.name.len()
            + 64;
        if self.bytes > 64 * 1024 * 1024 {
            self.unsupported = true;
            self.statements = Default::default();
            return;
        }
        self.statements
            .insert_mut((position, Reverse(self.statements.size())), Rc::new(change));
    }
}

impl RowChanges {
    fn capture(
        key: &str,
        table: &Table,
        flags: u16,
        images: Vec<(Option<Row>, Option<Row>)>,
    ) -> Option<Self> {
        let (schema, name) = schema::parts(key);
        if schema.len() > 255 || name.len() > 255 {
            return None;
        }
        let mut change = RowChanges {
            schema: schema.into(),
            name: name.into(),
            types: vec![],
            metadata: vec![],
            signedness: vec![],
            nullable: vec![0; table.columns.len().div_ceil(8)],
            flags,
            rows: vec![],
        };
        let mut formats = vec![];
        let mut numeric = 0;
        for (i, column) in table.columns.iter().enumerate() {
            let (ty, fmt, unsigned) = format(column)?;
            change.types.push(ty);
            if !column.required {
                change.nullable[i / 8] |= 1 << (i % 8);
            }
            if matches!(
                fmt,
                Format::Integer(_) | Format::Float(_) | Format::Decimal(..)
            ) {
                if numeric % 8 == 0 {
                    change.signedness.push(0);
                }
                if unsigned {
                    change.signedness[numeric / 8] |= 0x80 >> (numeric % 8);
                }
                numeric += 1;
            }
            match fmt {
                Format::Integer(_) | Format::Temporal(10, _) => {}
                Format::Temporal(_, p) => change.metadata.push(p),
                Format::Decimal(p, s) => change.metadata.extend([p, s]),
                Format::Float(w) | Format::Blob(w) => change.metadata.push(w as u8),
                Format::Json | Format::Point => change.metadata.push(4),
                Format::Bit(bits) => change.metadata.extend([bits % 8, bits / 8]),
                Format::Enum(_, w) => change.metadata.extend([247, w as u8]),
                Format::Set(_, w) => change.metadata.extend([248, w as u8]),
                Format::Char(max) => change
                    .metadata
                    .extend([254 ^ (((max >> 8) as u8) << 4), max as u8]),
                Format::String(max) => change.metadata.extend((max as u16).to_le_bytes()),
            }
            formats.push(fmt);
        }

        for (before, after) in images {
            let (ty, bytes) = match (before, after) {
                (None, Some(row)) => (30, encode(&row, &formats)?),
                (Some(row), None) => (32, encode(&row, &formats)?),
                (Some(row), Some(next)) => {
                    let mut pair = encode(&row, &formats)?;
                    pair.extend(encode(&next, &formats)?);
                    (31, pair)
                }
                (None, None) => return None,
            };
            change.rows.push((ty, bytes));
        }
        Some(change)
    }
}

impl Database {
    pub fn committed_row_changes(&self, old: &Self) -> Option<Vec<Rc<RowChanges>>> {
        if self.account_revision() != old.account_revision()
            || self.schemas != old.schemas
            || !self.schema_defaults.ptr_eq(&old.schema_defaults)
            || !self.views.ptr_eq(&old.views)
            // Event DDL is captured as a query. The scheduler also updates
            // LAST_EXECUTED and expires events independently of row writes.
            || (!self.events.ptr_eq(&old.events) && self.events.iter().any(|(key,event)|
                old.events.get(key).is_none_or(|prev|!event.same_definition(prev))))
            || !self.triggers.ptr_eq(&old.triggers)
            || !self.procedures.ptr_eq(&old.procedures)
            || !self.routines.ptr_eq(&old.routines)
            || self.tables.size() != old.tables.size()
        {
            return None;
        }

        for (key, table) in self.tables.iter() {
            let before = old.tables.get(key)?;
            if !Rc::ptr_eq(table.definition.as_ref()?, before.definition.as_ref()?) {
                return None;
            }
        }
        // An explicit GTID can commit without publishing a fresh image.
        if self.row_log.statements.ptr_eq(&old.row_log.statements)
            && self.tables.ptr_eq(&old.tables)
        {
            return Some(vec![]);
        }
        if self.row_log.unsupported {
            return None;
        }
        Some(
            self.row_log
                .statements
                .iter()
                .map(|(_, s)| s.clone())
                .collect(),
        )
    }
}

// Project a logged change onto a snapshot which excludes session-local writes.
// An incompatible DDL or conflicting row must stop snapshot replication.
impl Database {
    pub fn project_commit(&self, base: &Self, target: &Self) -> Result<Self> {
        const CONFLICT: &str = "Replication conflict after unlogged changes";
        let mut out = target.fork();
        out.row_log = self.row_log.clone();
        if self.account_revision() != base.account_revision() {
            require(
                target.account_revision() == base.account_revision(),
                CONFLICT,
            )?;
            out.replicate_accounts(self);
        }
        if self.schemas != base.schemas {
            require(target.schemas == base.schemas, CONFLICT)?;
            out.schemas = self.schemas.clone();
        }
        macro_rules! metadata {
            ($($field:ident),*) => {$(
                if !self.$field.ptr_eq(&base.$field) {
                    require(target.$field.ptr_eq(&base.$field), CONFLICT)?;
                    out.$field = self.$field.clone();
                }
            )*};
        }
        metadata!(
            schema_defaults,
            views,
            events,
            triggers,
            procedures,
            routines
        );
        let same = |a: &Table, b: &Table| matches!((&a.definition,&b.definition),(Some(x),Some(y)) if std::rc::Rc::ptr_eq(x,y));
        for (key, old) in base.tables.iter() {
            let current = self.tables.get(key);
            if current.is_some_and(|t| same(t, old) && t.rows.ptr_eq(&old.rows)) {
                continue;
            }
            let dest = target.tables.get(key).ok_or(CONFLICT)?;
            require(same(dest, old), CONFLICT)?;
            if dest.rows.ptr_eq(&old.rows) {
                if let Some(t) = current {
                    out.tables.insert_mut(key.clone(), t.clone());
                } else {
                    out.tables.remove_mut(key);
                }
            } else {
                let t = current.filter(|t| same(t, old)).ok_or(CONFLICT)?;
                out.tables
                    .insert_mut(key.clone(), t.project_rows(old, dest)?);
            }
        }
        for (key, t) in self.tables.iter() {
            if !base.tables.contains_key(key) {
                require(!target.tables.contains_key(key), CONFLICT)?;
                out.tables.insert_mut(key.clone(), t.clone());
            }
        }
        Ok(out)
    }
}

impl Table {
    // Private inserts on either side can consume the same internal row ID.
    // Match the original values before changing a row, including text case.
    fn project_rows(&self, base: &Self, target: &Self) -> Result<Self> {
        let mut result = target.clone();
        let equal = |a: &Row, b: &Row| a == b && a.iter().zip(b).all(|(x, y)| x.raw() == y.raw());
        let mut updates = vec![];
        for (id, old) in base.rows.iter() {
            let next = self.rows.get(id);
            if next.is_some_and(|row| equal(row, old)) {
                continue;
            }
            let key = if result.rows.get(id).is_some_and(|row| equal(row, old)) {
                *id
            } else {
                result
                    .rows
                    .iter()
                    .find(|(_, row)| equal(row, old))
                    .map(|(k, _)| *k)
                    .ok_or("Missing original row after unlogged changes")?
            };
            result.remove_row(key)?;
            if let Some(row) = next {
                updates.push((key, row));
            }
        }
        for (key, row) in updates {
            result.store_row(key, row.clone())?;
        }
        for (id, row) in self.rows.iter() {
            if base.rows.contains_key(id) {
                continue;
            }
            let key = if result.rows.contains_key(id) {
                result.serial + 1
            } else {
                *id
            };
            result.serial = result.serial.max(key);
            result.store_row(key, row.clone())?;
        }
        result.next = result.next.max(self.next);
        result.serial = result.serial.max(self.serial);
        Ok(result)
    }
}
