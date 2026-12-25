// Resolve literal and single-table projections without reading rows. This also describes
// prepared statements and SELECTs whose input tables are empty.
use super::*;

#[derive(Clone, Copy)]
enum Kind {
    Null,
    Integer { bits: u8, unsigned: bool },
    Decimal(u32),
    Text,
    Binary,
}

pub(crate) struct Column {
    #[cfg(not(target_arch = "wasm32"))]
    name: String,
    kind: Kind,
    // Numeric display width, maximum text characters, or binary bytes.
    width: u64,
    required: bool,
    fixed: bool,
    declared_string: bool,
    // Smaller coercibility wins. A column overrides an ordinary literal.
    mode: Option<(String, u8)>,
    conflict: bool,
}

impl Column {
    fn projection(item: &SelectItem, table: Option<&Table>) -> Option<Self> {
        let expr = match item {
            SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => expr,
            _ => return None,
        };
        let (expr, explicit) = match expr {
            Expr::Collate { expr, collation } => (
                expr.as_ref(),
                Some(single(collation).ok()?.value.to_ascii_lowercase()),
            ),
            _ => (expr, None),
        };
        let source = table::union_source(expr, table);
        let mut required = source.is_none_or(|(_, _, required, _)| required);
        let mut fixed = false;
        let (kind, width) = match expr {
            Expr::Value(Literal::Null) => (Kind::Null, 0),
            Expr::Value(Literal::SingleQuotedString(s) | Literal::DoubleQuotedString(s)) => {
                (Kind::Text, s.chars().count() as u64)
            }
            Expr::Value(Literal::HexStringLiteral(s)) => (Kind::Binary, (s.len() / 2) as u64),
            _ => match source.map(|(_, kind, _, _)| kind) {
                Some(kind @ (DataType::Char(length) | DataType::Varchar(length))) => {
                    fixed = matches!(kind, DataType::Char(_));
                    let width = match length {
                        Some(CharacterLength::IntegerLength { length, .. }) => *length,
                        None => 1,
                        _ => return None,
                    };
                    (Kind::Text, width)
                }
                Some(kind @ (DataType::Binary(_) | DataType::Varbinary(_))) => {
                    fixed = matches!(kind, DataType::Binary(_));
                    (Kind::Binary, binary::width(kind)?)
                }
                kind => {
                    use DataType::*;
                    let field = table::union_number(expr, table)?;
                    required = field.required;
                    let bits = match kind {
                        Some(TinyInt(_) | UnsignedTinyInt(_) | Bool | Boolean) => 8,
                        Some(SmallInt(_) | UnsignedSmallInt(_)) => 16,
                        Some(MediumInt(_) | UnsignedMediumInt(_)) => 24,
                        Some(Int(_) | Integer(_) | UnsignedInt(_) | UnsignedInteger(_)) => 32,
                        _ => 64,
                    };
                    let kind = if field.decimal {
                        Kind::Decimal(field.scale)
                    } else {
                        Kind::Integer {
                            bits,
                            unsigned: field.unsigned,
                        }
                    };
                    (
                        kind,
                        u64::from(field.precision)
                            + u64::from(!field.unsigned)
                            + u64::from(field.scale != 0),
                    )
                }
            },
        };
        Some(Self {
            #[cfg(not(target_arch = "wasm32"))]
            name: match item {
                SelectItem::ExprWithAlias { alias, .. } => alias.value.clone(),
                _ => source.map_or_else(|| expr.to_string(), |(name, _, _, _)| name.to_owned()),
            },
            kind,
            width,
            required: required && !matches!(kind, Kind::Null),
            fixed,
            mode: explicit.map(|s| (s, 0)).or_else(|| {
                let (_, _, _, mode) = source?;
                (matches!(kind, Kind::Text) && !mode.is_empty()).then(|| (mode.to_owned(), 2))
            }),
            conflict: false,
            declared_string: source.is_some() && matches!(kind, Kind::Text | Kind::Binary),
        })
    }

    fn bytes(&self) -> u64 {
        if matches!(self.kind, Kind::Text) {
            self.width.saturating_mul(4)
        } else {
            self.width
        }
    }

    fn merge(&mut self, other: Self) {
        use Kind::*;
        self.required &= other.required;
        self.conflict |= other.conflict;
        if let Some((right, rank)) = other.mode.as_ref() {
            match &self.mode {
                Some((_, left_rank)) if left_rank < rank => {}
                Some((left, left_rank)) if left_rank == rank && left != right => {
                    if *rank == 0 || (!left.ends_with("_bin") && !right.ends_with("_bin")) {
                        self.conflict = true;
                    } else if right.ends_with("_bin") {
                        self.mode = other.mode.clone();
                    }
                }
                _ => self.mode = other.mode.clone(),
            }
        }
        let width = self.width.max(other.width);
        self.fixed = match (self.kind, other.kind) {
            (Text | Binary, Text | Binary) => self.fixed && other.fixed,
            _ => self.fixed || other.fixed,
        };
        // A text column's collation takes precedence over a binary literal.
        // A binary column, however, keeps the result binary.
        let prefer_text = match (self.kind, other.kind) {
            (Text, Binary) => self.declared_string && !other.declared_string,
            (Binary, Text) => other.declared_string && !self.declared_string,
            _ => false,
        };
        self.declared_string |= other.declared_string;
        (self.kind, self.width) = match (self.kind, other.kind) {
            (Null, k) | (k, Null) => (k, width),
            _ if prefer_text => (Text, width),
            (Binary, _) | (_, Binary) => (Binary, self.bytes().max(other.bytes())),
            (Text, _) | (_, Text) => (Text, width),
            (
                Integer {
                    bits: a,
                    unsigned: x,
                },
                Integer {
                    bits: b,
                    unsigned: y,
                },
            ) => {
                let bits = a.max(b);
                if x == y {
                    (Integer { bits, unsigned: x }, width)
                } else if (x && a == 64) || (y && b == 64) {
                    (Decimal(0), width + 1)
                } else {
                    let unsigned_bits = if x { a } else { b };
                    let bits = if unsigned_bits < bits {
                        bits
                    } else {
                        match bits {
                            8 => 16,
                            16 => 24,
                            24 => 32,
                            _ => 64,
                        }
                    };
                    (
                        Integer {
                            bits,
                            unsigned: false,
                        },
                        width,
                    )
                }
            }
            _ => {
                let digits = |c: &Self| match c.kind {
                    Decimal(n) => (c.width - 1 - u64::from(n != 0) - u64::from(n), n),
                    Integer { unsigned: true, .. } => (c.width, 0),
                    _ => (c.width - 1, 0),
                };
                let (a, sa) = digits(self);
                let (b, sb) = digits(&other);
                let scale = sa.max(sb);
                (
                    Decimal(scale),
                    (a.max(b) + u64::from(scale)).min(65) + 1 + u64::from(scale != 0),
                )
            }
        };
    }

    fn convert(&self, cell: &mut Cell, name: &str, row: usize, version: Version) -> Result<()> {
        if matches!(cell, Cell::Null) {
            return Ok(());
        }
        match self.kind {
            Kind::Text if !matches!(cell, Cell::Text(_)) => {
                *cell = Cell::Text(match cell {
                    Cell::Bytes(bytes) => match std::str::from_utf8(bytes) {
                        Ok(s) => s.to_owned(),
                        Err(_) if !matches!(version, Version::V84) => {
                            return Err(
                                "3854 HY000 Cannot convert string from binary to utf8mb4".into()
                            );
                        }
                        Err(e) => {
                            let offset = e.valid_up_to();
                            let suffix = &bytes[offset..];
                            let mut preview = String::new();
                            for &byte in suffix.iter().take(6) {
                                if byte.is_ascii_graphic() || byte == b' ' {
                                    preview.push(char::from(byte));
                                } else {
                                    preview.push_str(&format!("\\x{byte:02X}"));
                                }
                            }
                            if suffix.len() > 6 {
                                preview.push_str("...");
                            }
                            diagnostics::expression_warning(1366, format!(
                                "Incorrect string value: '{preview}' for column '{name}' at row {row}"
                            ));
                            String::from_utf8_lossy(&bytes[..offset]).into_owned()
                        }
                    },
                    _ => functions::string(cell),
                })
            }
            Kind::Binary => {
                if !matches!(cell, Cell::Bytes(_)) {
                    *cell = Cell::Bytes(functions::string(cell).into_bytes());
                }
                if self.fixed {
                    if let Cell::Bytes(bytes) = cell {
                        bytes.resize(self.width as usize, 0);
                    }
                }
            }
            Kind::Decimal(scale) => *cell = Cell::Wide(cell.big()?.with_scale(i64::from(scale))),
            _ => {}
        }
        Ok(())
    }
}

pub(super) fn columns(db: &Database, body: &SetExpr) -> Option<Vec<Column>> {
    match body {
        SetExpr::Select(s) => {
            let table = match s.from.as_slice() {
                [source] if source.joins.is_empty() => db
                    .resolve_table(&source.relation)
                    .ok()
                    .and_then(|(name, _)| db.tables.get(&name)),
                _ => None,
            };
            s.projection
                .iter()
                .map(|item| Column::projection(item, table))
                .collect()
        }
        SetExpr::Query(q) => columns(db, &q.body),
        SetExpr::SetOperation { left, right, .. } => {
            let mut result = columns(db, left)?;
            let tail = columns(db, right)?;
            if result.len() != tail.len() {
                return None;
            }
            for (column, other) in result.iter_mut().zip(tail) {
                column.merge(other);
            }
            Some(result)
        }
        _ => None,
    }
}

pub(super) fn convert(
    rows: &mut [Row],
    columns: &[Column],
    names: &[String],
    db: &Database,
    op: SetOperator,
) -> Result<()> {
    if columns
        .iter()
        .any(|c| c.conflict && matches!(c.kind, Kind::Text))
    {
        return Err(format!(
            "1271 HY000 Illegal mix of collations for operation '{op}'"
        ));
    }
    for (index, row) in rows.iter_mut().enumerate() {
        for ((cell, column), name) in row.iter_mut().zip(columns).zip(names) {
            column.convert(cell, name, index + 1, db.version)?;
            if let Cell::Text(value) = cell {
                let mode = column
                    .mode
                    .as_ref()
                    .map(|m| m.0.as_str())
                    .or(db.connection_collation)
                    .unwrap_or(collation::DEFAULT);
                *cell = collation::Label::make(std::mem::take(value), mode);
            }
        }
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn fields(db: &Database, body: &SetExpr, charset: u16) -> Option<Vec<Value>> {
    columns(db, body)?
        .into_iter()
        .map(|c| {
            use Kind::*;
            let string_type = if c.fixed { 254 } else { 253 };
            let (ty, flags, decimals, cs) = match c.kind {
                Null | Binary => (string_type, 128, 0, 63),
                Text => {
                    let binary = c.mode.as_ref().is_some_and(|m| m.0.ends_with("_bin"));
                    (string_type, u32::from(binary) << 7, 0, charset)
                }
                Integer { bits, unsigned } => {
                    let ty = match bits {
                        8 => 1,
                        16 => 2,
                        24 => 9,
                        32 => 3,
                        _ => 8,
                    };
                    (ty, u32::from(unsigned) << 5, 0, 63)
                }
                Decimal(scale) => (246, 0, scale, 63),
            };
            if ty == 253 && c.bytes() > 65535 {
                return None;
            }
            Some(
                json!({"name":c.name,"orgName":c.name,"type":ty,"length":c.bytes(),
            "flags":flags | u32::from(c.required),"decimals":decimals,"charset":cs}),
            )
        })
        .collect()
}
