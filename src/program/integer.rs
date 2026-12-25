use super::*;

#[derive(Clone, Copy)]
pub(crate) struct IntegerType {
    bits: u8,
    unsigned: bool,
}

impl IntegerType {
    pub(super) fn year_input(
        value: Cell,
        relaxed: bool,
        warnings: &mut Vec<(u16, String)>,
    ) -> Result<i64> {
        let input = Self {
            bits: 64,
            unsigned: false,
        };
        let Cell::Num(year) = input.convert(value, relaxed, warnings)? else {
            return Err("1264 22003 Out of range year value".into());
        };
        Ok(year)
    }

    pub(super) fn parse<'a>(ty: &Token, rest: &'a [Token]) -> Result<(Self, &'a [Token])> {
        let bits = match word(ty).as_str() {
            "TINYINT" => 8,
            "SMALLINT" => 16,
            "MEDIUMINT" => 24,
            "INT" | "INTEGER" => 32,
            "BIGINT" => 64,
            _ => return Err("1064 42000 Expected variable declaration".into()),
        };
        let (unsigned, rest) = match rest {
            [t, tail @ ..] if word(t) == "UNSIGNED" => (true, tail),
            [t, tail @ ..] if word(t) == "SIGNED" => (false, tail),
            _ => (false, rest),
        };
        Ok((Self { bits, unsigned }, rest))
    }

    pub(super) fn convert(
        self,
        value: Cell,
        relaxed: bool,
        warnings: &mut Vec<(u16, String)>,
    ) -> Result<Cell> {
        if value == Cell::Null {
            return Ok(value);
        }
        let magnitude = 1i128 << (self.bits - u8::from(!self.unsigned));
        let min = if self.unsigned { 0 } else { -magnitude };
        let result = value.integer(min, magnitude - 1);
        if relaxed {
            if let Err(message) = &result {
                if message.starts_with("1264 ") {
                    warnings.push((1264, "Out of range value".into()));
                    let bound = if value.big()? < 0i32 {
                        min
                    } else {
                        magnitude - 1
                    };
                    return Ok(if bound > i64::MAX as i128 {
                        Cell::Unsigned(bound as u64)
                    } else {
                        Cell::Num(bound as i64)
                    });
                }
            }
        }
        if result.as_ref().is_err_and(|e| e.starts_with("1366 ")) {
            if let Cell::Text(text) = &value {
                let digits = text
                    .trim_start()
                    .trim_start_matches(['-', '+'])
                    .trim_start_matches('.');
                let has_digits = digits.as_bytes().first().is_some_and(u8::is_ascii_digit);
                if relaxed {
                    warnings.push((
                        if has_digits { 1265 } else { 1366 },
                        "Invalid integer value".into(),
                    ));
                    return self.convert(numbers::numeric_prefix(&value)?, true, warnings);
                }
                if has_digits {
                    return Err("1265 01000 Data truncated for integer variable".into());
                }
            }
        }
        result
    }

    // Classic protocol type, display length and UNSIGNED_FLAG.
    pub(crate) fn metadata(self) -> (u8, u8, u16) {
        let (code, length) = match self.bits {
            8 => (1, 4),
            16 => (2, 6),
            24 => (9, 9),
            32 => (3, 11),
            64 => (8, 20),
            _ => unreachable!(),
        };
        (
            code,
            length - u8::from(self.unsigned && self.bits != 64),
            if self.unsigned { 32 } else { 0 },
        )
    }
}
