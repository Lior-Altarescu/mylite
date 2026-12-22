use super::*;
use Cell::*;

// Determine one comparison type for the entire list or result column. Pairwise
// casts during sorting can violate transitivity when numbers and text mix.
pub(super) enum Common {
    Identity,
    Decimal(i64),
    Approximate,
    String(String),
}

impl Common {
    pub(super) fn infer<'a>(values: impl Iterator<Item = &'a Cell>) -> Self {
        let mut text = false;
        let mut mode = None;
        let mut real = false;
        let mut signed = false;
        let mut unsigned = false;
        let mut scale = None;
        let mut other = false;
        for value in values {
            let digits = match value {
                Null => continue,
                Text(_) => {
                    text = true;
                    continue;
                }
                Collated(v) => {
                    text = true;
                    mode.get_or_insert(v.collation.as_str());
                    continue;
                }
                Num(_) => {
                    signed = true;
                    continue;
                }
                Unsigned(_) => {
                    unsigned = true;
                    continue;
                }
                Real(_) => {
                    real = true;
                    continue;
                }
                Fixed(d) => i64::from(d.scale()),
                Wide(d) => d.fractional_digit_count(),
                Sum(_) => 0,
                Average(_) => 4,
                _ => {
                    other = true;
                    continue;
                }
            };
            scale = Some(digits.max(scale.unwrap_or(0)));
        }
        if text {
            Self::String(mode.unwrap_or_else(|| collation::connection()).to_owned())
        } else if other {
            Self::Identity
        } else if real {
            Self::Approximate
        } else if scale.is_some() || signed && unsigned {
            Self::Decimal(scale.unwrap_or(0))
        } else {
            Self::Identity
        }
    }

    pub(super) fn convert(&self, value: &mut Cell) -> Result<()> {
        if *value == Null {
            return Ok(());
        }
        *value = match self {
            Self::Identity => return Ok(()),
            Self::String(mode) => {
                if matches!(value, Collated(v) if v.collation == *mode) {
                    return Ok(());
                }
                collation::Label::make(functions::string(value), mode)
            }
            Self::Decimal(scale) => Wide(value.big()?.with_scale(*scale)),
            Self::Approximate => match value {
                Real(_) => return Ok(()),
                Num(n) => Real((*n).into()),
                Fixed(d) => Real(*d),
                _ => Real(value.big()?.to_plain_string().parse().map_err(|_| "numeric overflow")?),
            },
        };
        Ok(())
    }
}

pub(super) fn align_columns(left: &mut [Row], right: &mut [Row], width: usize, types: &[WireType]) -> Result<()> {
    for i in 0..width {
        interrupt::check()?;
        let observed = Common::infer(left.iter().chain(right.iter()).map(|row| &row[i]));
        let kind = match types.get(i) {
            Some(ty) if ty.code == 253 && !matches!(observed, Common::String(_)) =>
                Common::String(collation::connection().to_owned()),
            Some(ty) if ty.code == 246 => Common::Decimal(ty.decimals.into()),
            Some(ty) if matches!(ty.code, 4 | 5) => Common::Approximate,
            Some(ty) if matches!(ty.code, 1 | 2 | 3 | 8 | 9) => Common::Identity,
            _ => observed,
        };
        if matches!(kind, Common::Identity) {
            continue;
        }
        for row in left.iter_mut().chain(right.iter_mut()) {
            interrupt::check()?;
            kind.convert(&mut row[i])?;
        }
    }
    Ok(())
}

// The same description drives value coercion (native and WASM) and wire
// metadata. NULL contributes no type. An unknown expression can still be
// resolved from the runtime rows, so don't force a numeric conversion on it.
impl WireType {
    pub(crate) fn literal(expr: &Expr) -> Option<Self> {
        match expr {
            Expr::Nested(e) => Self::literal(e),
            Expr::UnaryOp { op: UnaryOperator::Plus, expr } => Self::literal(expr),
            Expr::UnaryOp { op: UnaryOperator::Minus, expr } => {
                let mut ty = Self::literal(expr)?;
                if ty.unsigned { ty = Self::new(246, ty.length + 1); }
                Some(ty)
            }
            Expr::Value(Literal::Null) => Some(Self::new(6, 0)),
            Expr::Value(Literal::SingleQuotedString(_) | Literal::DoubleQuotedString(_)) =>
                Some(Self::new(253, 65535)),
            Expr::Value(Literal::Number(n, _)) => {
                if let Some((whole, fraction)) = n.split_once('.') {
                    if fraction.len() > 30 || !fraction.bytes().all(|b| b.is_ascii_digit()) { return None; }
                    let digits = whole.len() + fraction.len();
                    if digits > 65 { return None; }
                    let length = digits as u32 + 1 + u32::from(!fraction.is_empty());
                    return Some(Self { decimals: fraction.len() as u8, ..Self::new(246, length) });
                }
                let value = n.parse::<u64>().ok()?;
                let code = if value <= i32::MAX as u64 { 3 } else { 8 };
                let unsigned = value > i64::MAX as u64;
                Some(Self { unsigned, ..Self::new(code, n.len() as u32 + u32::from(!unsigned)) })
            }
            _ => None,
        }
    }

    pub(crate) fn set_type(self, other: Self) -> Self {
        let (a,b) = (self.code,other.code);
        if a == 6 { return other; }
        if b == 6 { return self; }
        if a == 253 || b == 253 { return Self::new(253,65535); }
        if a == 0 || b == 0 { return Self::new(0,0); }
        if a == b && self.unsigned == other.unsigned && self.decimals == other.decimals {
            return Self { length: self.length.max(other.length), ..self };
        }
        let numeric = |code| matches!(code,1|2|3|4|5|8|9|246);
        if !numeric(a) || !numeric(b) { return Self::new(0,0); }
        if matches!(a,4|5) || matches!(b,4|5) {
            return Self { decimals: 31, ..Self::new(5,22) };
        }
        let mixed = self.unsigned != other.unsigned;
        if a == 246 || b == 246 || mixed && (a == 8 && self.unsigned || b == 8 && other.unsigned) {
            let integral = |ty: Self| ty.length - u32::from(!ty.unsigned)
                - u32::from(ty.decimals > 0) - u32::from(ty.decimals);
            let scale = self.decimals.max(other.decimals);
            let digits = integral(self).max(integral(other)) + u32::from(scale);
            let length = digits.min(65) + 1 + u32::from(scale > 0);
            return Self { decimals: scale, ..Self::new(246,length) };
        }
        let ranks = [1,2,9,3,8];
        let rank = |ty: Self| ranks.iter().position(|&code| code == ty.code).unwrap()
            + usize::from(mixed && ty.unsigned);
        let index = rank(self).max(rank(other));
        let unsigned = self.unsigned && other.unsigned;
        let lengths = if unsigned { [3,5,8,10,20] } else { [4,6,9,11,20] };
        Self { unsigned, ..Self::new(ranks[index], lengths[index]) }
    }
}
