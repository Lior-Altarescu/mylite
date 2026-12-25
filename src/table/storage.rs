use super::{require, CharacterLength, DataType, Result, Table};
use DataType::*;
impl Table {
    pub(super) fn engine(&self) -> std::string::String {
        self.ddl()
            .engine
            .as_ref()
            .map_or("INNODB".into(), |e| e.name.to_ascii_uppercase())
    }
    fn charset_bytes(&self) -> u64 {
        match self
            .ddl()
            .default_charset
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "ascii" | "latin1" => 1,
            "utf8" | "utf8mb3" => 3,
            _ => 4,
        }
    }
    fn width(&self, kind: &DataType) -> Result<u64> {
        let width = match kind {
            Varchar(Some(CharacterLength::IntegerLength { length, .. }))
            | Char(Some(CharacterLength::IntegerLength { length, .. })) => length
                .checked_mul(self.charset_bytes())
                .ok_or("column too large")?,
            Char(None) => self.charset_bytes(),
            Binary(Some(n)) | Varbinary(Some(n)) => *n,
            BigInt(_) | UnsignedBigInt(_) | Float(_) | Datetime(_) => 8,
            TinyInt(_) | Bool | Boolean => 1,
            Enum(values, _) => {
                if values.len() > 255 {
                    2
                } else {
                    1
                }
            }
            Text | TinyBlob | Blob(_) | MediumBlob | LongBlob => 10,
            _ => 4,
        };
        require(width <= 65535, "column too large")?;
        Ok(width)
    }
    // InnoDB can widen a variable-width column in place only when the
    // number of bytes used for its length stays the same.
    pub(super) fn copy_for_type_change(&self, old: &DataType, new: &DataType) -> Result<bool> {
        if old == new || !self.engine().eq_ignore_ascii_case("INNODB") {
            return Ok(false);
        }
        match (old, new) {
            (Varchar(_), Varchar(_)) | (Varbinary(_), Varbinary(_)) => {
                let (a, b) = (self.width(old)?, self.width(new)?);
                Ok(b < a || (a <= 255 && b > 255))
            }
            (Int(_) | Integer(_), Int(_) | Integer(_)) => Ok(false),
            _ => Ok(true),
        }
    }
    pub(super) fn layout(&self) -> Result<()> {
        let engine = self.engine();
        require(
            matches!(engine.as_str(), "INNODB" | "MEMORY" | "MYISAM"),
            "unsupported engine",
        )?;
        let mut bytes = self
            .columns
            .iter()
            .filter(|c| !c.required)
            .count()
            .div_ceil(8) as u64;
        for c in &self.columns {
            let width = self.width(&c.kind)?;
            if engine == "INNODB" {
                require(
                    !matches!(
                        c.name.to_ascii_uppercase().as_str(),
                        "DB_ROW_ID" | "DB_TRX_ID" | "DB_ROLL_PTR"
                    ),
                    "reserved InnoDB column",
                )?;
            }
            if engine == "MEMORY" {
                require(
                    !matches!(
                        c.kind,
                        Text | TinyBlob | Blob(_) | MediumBlob | LongBlob | JSON
                    ),
                    "1163 42000 The used table type doesn't support BLOB/TEXT columns",
                )?;
            }
            if matches!(c.kind, Varchar(_) | Varbinary(_)) {
                bytes += if width > 255 { 2 } else { 1 };
            }
            bytes += width;
        }
        require(bytes <= 65535, "row too large")?;
        require(
            self.options.invisible.len() < self.columns.len(),
            "table needs a visible column",
        )
    }
    pub(super) fn key_parts(
        &self,
        name: &str,
        fields: &[usize],
        unique: bool,
    ) -> Result<Vec<Option<usize>>> {
        let engine = self.engine();
        let max = if engine == "MYISAM" { 1000 } else { 3072 };
        let part_max = if self.options.compact { 767 } else { max };
        require(fields.len() <= 16, "too many key parts")?;
        require(
            name == "primary"
                || self
                    .indexes
                    .keys()
                    .filter(|n| n.as_str() != "primary")
                    .count()
                    < 64,
            "too many indexes",
        )?;
        let mut widths = Vec::new();
        let mut total = 0;
        for &field in fields {
            let c = &self.columns[field];
            let mut width = self.width(&c.kind)?;
            let mut prefix = self
                .options
                .prefixes
                .get(&(name.into(), c.name.to_ascii_lowercase()))
                .copied();
            let unit = match c.kind {
                Char(_) | Varchar(_) | Text => self.charset_bytes(),
                _ => 1,
            };
            if matches!(c.kind, Text | TinyBlob | Blob(_) | MediumBlob | LongBlob) {
                require(prefix.is_some(), "TEXT and BLOB keys need a prefix")?;
                width = crate::binary::width(&c.kind).unwrap_or(65535);
            }
            if let Some(n) = prefix {
                require(
                    matches!(
                        c.kind,
                        Text | TinyBlob
                            | Blob(_)
                            | MediumBlob
                            | LongBlob
                            | Varchar(_)
                            | Char(_)
                            | Binary(_)
                            | Varbinary(_)
                    ) && n > 0
                        && n <= width / unit,
                    "invalid key prefix",
                )?;
                if n * unit == width {
                    prefix = None;
                }
                width = n * unit;
            }
            if width > part_max && self.options.relaxed && !unique && fields.len() == 1 {
                prefix = Some(part_max / unit);
                width = part_max;
            }
            require(width <= part_max, "index part too wide")?;
            total += width;
            widths.push(prefix.map(|n| n as usize));
        }
        require(total <= max, "index too wide")?;
        Ok(widths)
    }
}
