use super::*;
use std::ops::ControlFlow;

// MySQL initially allows a string-valued marker to choose binary evaluation.
// A numeric binding forces a statement-wide reprepare. At that point a
// non-null string marker also uses integer coercion, but changing its
// binding to a number will still trigger a subsequent reprepare.
#[derive(Clone, Copy, PartialEq)]
enum Binding {
    Binary,
    CoercedString,
    Number,
}

#[derive(Clone)]
pub(super) struct Marker {
    index: usize,
    binding: Binding,
}

pub(super) fn find(command: &Command) -> Vec<Marker> {
    use BinaryOperator as Op;
    let Command::Sql(Statement::Query(q), _) = command else {
        return vec![];
    };
    let mut operands = std::collections::HashSet::new();
    let mut params = Vec::new();
    // Collect identity only during this immutable traversal. Two equal
    // placeholder expressions can have different types in a single SELECT.
    let mut operand = |mut expr: &Expr| {
        while let Expr::Nested(inner) = expr {
            expr = inner;
        }
        if matches!(expr, Expr::Value(Literal::Placeholder(_))) {
            operands.insert(std::ptr::from_ref(expr));
        }
    };
    let _ = visit_expressions(q.as_ref(), |expr| {
        match expr {
            Expr::Value(Literal::Placeholder(_)) => params.push(std::ptr::from_ref(expr)),
            Expr::UnaryOp {
                op: UnaryOperator::PGBitwiseNot,
                expr,
            } => operand(expr),
            Expr::BinaryOp {
                left,
                op: Op::BitwiseOr | Op::BitwiseAnd | Op::BitwiseXor,
                right,
            } => {
                operand(left);
                operand(right);
            }
            Expr::BinaryOp {
                left,
                op: Op::PGBitwiseShiftLeft | Op::PGBitwiseShiftRight,
                ..
            } => operand(left),
            Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("BIT_COUNT") => {
                if let FunctionArguments::List(args) = &f.args {
                    if let [FunctionArg::Unnamed(FunctionArgExpr::Expr(e))] = args.args.as_slice() {
                        operand(e);
                    }
                }
            }
            _ => (),
        }
        ControlFlow::<()>::Continue(())
    });
    params
        .into_iter()
        .enumerate()
        .filter(|(_, p)| operands.contains(p))
        .map(|(index, _)| Marker {
            index,
            binding: Binding::Binary,
        })
        .collect()
}

pub(super) fn convert(markers: &mut [Marker], args: &mut [Value]) -> Result<()> {
    let number = |v: &Value| v.is_number() || v.is_boolean();
    let reprepare = markers
        .iter()
        .any(|m| m.binding != Binding::Number && args.get(m.index).is_some_and(number));
    for marker in markers {
        let Some(v) = args.get_mut(marker.index) else {
            continue;
        };
        if reprepare {
            marker.binding = if v.is_null() {
                Binding::Binary
            } else if number(v) {
                Binding::Number
            } else {
                Binding::CoercedString
            };
        }
        if marker.binding == Binding::Binary || v.is_null() {
            continue;
        }
        let integer = match v {
            Value::String(s) => binary::integer_bytes(s.as_bytes()),
            #[cfg(not(target_arch = "wasm32"))]
            Value::Object(obj) if obj.len() == 1 && obj.contains_key("$wire_bytes") => {
                let bytes = binary::unpack_bytes(
                    obj["$wire_bytes"]
                        .as_str()
                        .ok_or("invalid binary parameter")?,
                )?;
                binary::integer_bytes(&bytes)
            }
            _ => continue,
        };
        *v = json!(integer as i64);
    }
    Ok(())
}
