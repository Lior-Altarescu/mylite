use super::*;

pub(crate) struct NumericField {
    pub(crate) decimal: bool,
    pub(crate) precision: u32,
    pub(crate) scale: u32,
    pub(crate) unsigned: bool,
    pub(crate) required: bool,
}

pub(super) fn numeric_field<'a>(
    expr: &Expr,
    lookup: &impl Fn(&Expr) -> Option<&'a Column>,
    signed_difference: bool,
) -> Option<NumericField> {
    use DataType::*;
    let (decimal, precision, scale, unsigned, required) = match expr {
        Expr::UnaryOp {
            op: UnaryOperator::PGBitwiseNot,
            expr,
        } => (
            false,
            21,
            0,
            true,
            numeric_field(expr, lookup, signed_difference).is_some_and(|f| f.required),
        ),
        Expr::BinaryOp {
            left,
            op:
                BinaryOperator::BitwiseAnd
                | BinaryOperator::BitwiseOr
                | BinaryOperator::BitwiseXor
                | BinaryOperator::PGBitwiseShiftLeft
                | BinaryOperator::PGBitwiseShiftRight,
            right,
        } => {
            let required = [left, right]
                .iter()
                .all(|v| numeric_field(v, lookup, signed_difference).is_some_and(|f| f.required));
            (false, 21, 0, true, required)
        }
        Expr::BinaryOp {
            left,
            op: BinaryOperator::MyIntegerDivide,
            right,
        } => {
            let lhs = numeric_field(left, lookup, signed_difference)?;
            let rhs = numeric_field(right, lookup, signed_difference)?;
            // DIV can yield NULL for a zero divisor.
            (
                false,
                (lhs.precision - lhs.scale + rhs.scale).min(20),
                0,
                lhs.unsigned || rhs.unsigned,
                false,
            )
        }
        Expr::Nested(inner) => return numeric_field(inner, lookup, signed_difference),
        Expr::UnaryOp {
            op: UnaryOperator::Plus | UnaryOperator::Minus,
            expr: inner,
        } => {
            let mut field = numeric_field(inner, lookup, signed_difference)?;
            if matches!(
                expr,
                Expr::UnaryOp {
                    op: UnaryOperator::Minus,
                    ..
                }
            ) {
                field.unsigned = false;
            }
            return Some(field);
        }
        Expr::Value(Literal::HexStringLiteral(_) | Literal::SingleQuotedByteStringLiteral(_)) => {
            (false, 20, 0, true, true)
        }
        Expr::Value(Literal::Number(n, _)) => {
            if n.contains(['e', 'E']) {
                return None;
            } else if let Some((whole, fraction)) = n.split_once('.') {
                (
                    true,
                    (whole.len() + fraction.len()) as u32,
                    fraction.len() as u32,
                    false,
                    true,
                )
            } else {
                (
                    false,
                    n.len() as u32,
                    0,
                    n.parse::<u64>().ok()? > i64::MAX as u64,
                    true,
                )
            }
        }
        Expr::BinaryOp { left, op, right }
            if matches!(
                op,
                BinaryOperator::Plus | BinaryOperator::Minus | BinaryOperator::Multiply
            ) =>
        {
            let left = numeric_field(left, lookup, signed_difference)?;
            let right = numeric_field(right, lookup, signed_difference)?;
            let required = left.required && right.required;
            let decimal = left.decimal || right.decimal;
            let unsigned = !(*op == BinaryOperator::Minus && signed_difference)
                && if decimal {
                    left.unsigned && right.unsigned
                } else {
                    left.unsigned || right.unsigned
                };
            let (precision, scale) = if *op == BinaryOperator::Multiply {
                (
                    left.precision + right.precision,
                    (left.scale + right.scale).min(30),
                )
            } else {
                let scale = left.scale.max(right.scale);
                (
                    (left.precision - left.scale).max(right.precision - right.scale) + scale + 1,
                    scale,
                )
            };
            let precision = if decimal {
                precision.min(65)
            } else {
                precision
            };
            (decimal, precision, scale, unsigned, required)
        }
        _ => {
            let column = lookup(expr)?;
            let (precision, unsigned) = match column.kind {
                TinyInt(_) | Bool | Boolean => (3, false),
                UnsignedTinyInt(_) => (3, true),
                SmallInt(_) => (5, false),
                UnsignedSmallInt(_) => (5, true),
                MediumInt(_) => (8, false),
                UnsignedMediumInt(_) => (8, true),
                Int(_) | Integer(_) => (10, false),
                UnsignedInt(_) | UnsignedInteger(_) => (10, true),
                BigInt(_) => (19, false),
                UnsignedBigInt(_) => (20, true),
                Decimal(spec) => {
                    let (precision, scale) = precision(spec).ok()?;
                    return Some(NumericField {
                        decimal: true,
                        precision,
                        scale,
                        unsigned: false,
                        required: column.required,
                    });
                }
                _ => return None,
            };
            (false, precision, 0, unsigned, column.required)
        }
    };
    Some(NumericField {
        decimal,
        precision,
        scale,
        unsigned,
        required,
    })
}
