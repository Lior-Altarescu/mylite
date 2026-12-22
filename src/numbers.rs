use super::*;
use bigdecimal::{BigDecimal as Big, RoundingMode};
use rust_decimal::prelude::ToPrimitive;
use Cell::*;
thread_local! {static SIGNED_DIFFERENCE:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};}
pub(super) fn begin_statement(mode: Option<&str>) {
    SIGNED_DIFFERENCE.set(mode.is_some_and(|m| m.contains("NO_UNSIGNED_SUBTRACTION")));
}
pub(super) fn unsigned_difference(a: &Cell, b: &Cell) -> Result<Cell> {
    let result = Wide(a.big()? - b.big()?);
    let (min, max) = if SIGNED_DIFFERENCE.get() {
        (i64::MIN as i128, i64::MAX as i128)
    } else {
        (0, u64::MAX as i128)
    };
    result
        .integer(min, max)
        .map_err(|_| "1690 22003 BIGINT value is out of range".into())
}
impl Cell {
    pub(super) fn big(&self) -> Result<Big> {
        match self {
            Num(n) => Ok((*n).into()),
            Sum(n) => Ok((*n).into()),
            Average(n) => Ok(Big::new((*n).into(), 4)),
            Unsigned(n) => Ok((*n).into()),
            Wide(n) => Ok(n.clone()),
            Fixed(d) | Real(d) => Ok(Big::new(d.mantissa().into(), d.scale() as i64)),
            Text(t) => {
                let t = t.trim();
                require(
                    t.len() <= 128 && !t.contains(['e', 'E']),
                    "1366 HY000 invalid number",
                )?;
                t.parse().map_err(|_| "1366 HY000 invalid number".into())
            }
            _ => Err("expected numeric value".into()),
        }
    }
    pub(super) fn integer(&self, min: i128, max: i128) -> Result<Cell> {
        if let Num(n) = self {
            require(
                (min..=max).contains(&(*n as i128)),
                "1264 22003 Out of range value",
            )?;
            return Ok(Num(*n));
        }
        let n = self
            .big()?
            .with_scale_round(0, RoundingMode::HalfUp)
            .to_i128()
            .ok_or("1264 22003 Out of range value")?;
        require((min..=max).contains(&n), "1264 22003 Out of range value")?;
        Ok(if n > i64::MAX as i128 {
            Unsigned(n as u64)
        } else {
            Num(n as i64)
        })
    }
}
pub(super) fn bounds(t: &DataType) -> Option<(i128, i128)> {
    use DataType::*;
    let (bits, signed) = match t {
        TinyInt(_) | Bool | Boolean => (8, true),
        UnsignedTinyInt(_) => (8, false),
        SmallInt(_) => (16, true),
        UnsignedSmallInt(_) => (16, false),
        MediumInt(_) => (24, true),
        UnsignedMediumInt(_) => (24, false),
        Integer(_) | Int(_) => (32, true),
        UnsignedInteger(_) | UnsignedInt(_) => (32, false),
        BigInt(_) => (64, true),
        UnsignedBigInt(_) => (64, false),
        _ => return None,
    };
    let end = 1i128 << (bits - i32::from(signed));
    Some((if signed { -end } else { 0 }, end - 1))
}
pub(super) fn wide_op(a: &Cell, op: &BinaryOperator, b: &Cell) -> Result<Cell> {
    use BinaryOperator::*;
    let (x, y) = (a.big()?, b.big()?);
    Ok(match op {
        Eq => Num((x == y) as i64),
        NotEq => Num((x != y) as i64),
        Lt => Num((x < y) as i64),
        LtEq => Num((x <= y) as i64),
        Gt => Num((x > y) as i64),
        GtEq => Num((x >= y) as i64),
        Divide if y == Big::from(0) => Null,
        Divide => {
            let scale = x.fractional_digit_count() + 4;
            Wide((x / y).with_scale_round(scale, RoundingMode::HalfUp))
        }
        Plus | Minus | Multiply => {
            let n = Wide(match op {
                Plus => x + y,
                Minus => x - y,
                _ => x * y,
            });
            if matches!(a, Num(_) | Unsigned(_)) && matches!(b, Num(_) | Unsigned(_)) {
                n.integer(0, u64::MAX as i128)?
            } else {
                n
            }
        }
        _ => return Err("unsupported wide operator".into()),
    })
}

// Conversion in mixed comparisons and arithmetic accepts a numeric prefix.
// Strict column assignments continue to use the full input.
pub(super) fn numeric_prefix(value: &Cell) -> Result<Cell> {
    let Text(text) = value.raw() else {
        return Ok(value.clone());
    };
    let t = text.trim_start();
    let mut end = 0;
    let mut dot = false;
    for (i, b) in t.bytes().enumerate() {
        match b {
            b'0'..=b'9' => {}
            b'+' | b'-' if i == 0 => {}
            b'.' if !dot => dot = true,
            _ => break,
        }
        end = i + 1;
    }
    let prefix = &t[..end];
    if !prefix.bytes().any(|b| b.is_ascii_digit()) {
        return Ok(Real(rust_decimal::Decimal::ZERO));
    }
    // Only consume the exponent when it includes at least one digit.
    if matches!(t.as_bytes().get(end), Some(b'e' | b'E')) {
        let mut start = end + 1;
        if matches!(t.as_bytes().get(start), Some(b'+' | b'-')) {
            start += 1;
        }
        let digits = t[start..].bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 {
            return rust_decimal::Decimal::from_scientific(&t[..start + digits])
                .map(Real).map_err(|_| "numeric overflow".into());
        }
    }
    Ok(Real(prefix.parse().map_err(|_| "numeric overflow")?))
}
