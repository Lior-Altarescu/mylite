use super::*;
use rust_decimal::{Decimal, prelude::{FromPrimitive, ToPrimitive}};

pub(crate) fn statistic(name: &str) -> bool {
    matches!(name, "STD" | "STDDEV" | "STDDEV_POP" | "STDDEV_SAMP"
        | "VARIANCE" | "VAR_POP" | "VAR_SAMP")
}

// Keep exact moments until the final division. Subtracting floating-point
// prefix sums loses small differences when the values share a large offset.
#[derive(Default)]
pub(crate) struct Moments {
    count: u64,
    sum: bigdecimal::BigDecimal,
    squares: bigdecimal::BigDecimal,
    start: usize,
    end: usize,
}

impl Moments {
    fn change(&mut self, value: &Cell, add: bool) -> Result<()> {
        if *value == Null {
            return Ok(());
        }
        let x = value.big()?;
        let square = &x * &x;
        if add {
            self.count += 1;
            self.sum += x;
            self.squares += square;
        } else {
            self.count -= 1;
            self.sum -= x;
            self.squares -= square;
        }
        Ok(())
    }

    fn result(&self, name: &str) -> Result<Cell> {
        let correction = u64::from(name.ends_with("_SAMP"));
        if self.count <= correction {
            return Ok(Null);
        }
        let numerator = &self.squares * bigdecimal::BigDecimal::from(self.count) - &self.sum * &self.sum;
        let denominator = self.count as f64 * (self.count - correction) as f64;
        let v = numerator.to_f64().ok_or("1690 22003 DOUBLE overflow")? / denominator;
        Decimal::from_f64(if name.starts_with("STD") { v.sqrt() } else { v })
            .map(Real).ok_or_else(|| "1690 22003 DOUBLE overflow".into())
    }

    pub(crate) fn slide(&mut self, name: &str, start: usize, end: usize,
                        ids: &[usize], rows: &[Row], field: usize) -> Result<Cell> {
        // Ordered ROWS and RANGE bounds move forward. A disjoint frame can
        // start fresh, including after an empty frame or calendar gap.
        if self.end <= start || start < self.start || end < self.end {
            *self = Self::default();
            self.end = start;
        } else {
            for &id in &ids[self.start..start] {
                interrupt::check()?;
                self.change(&rows[id][field], false)?;
            }
        }
        for &id in &ids[self.end..end] {
            interrupt::check()?;
            self.change(&rows[id][field], true)?;
        }
        self.start = start;
        self.end = end;
        self.result(name)
    }
}

pub(super) fn variance<'a>(name: &str, values: impl Iterator<Item=&'a Cell>) -> Result<Cell> {
    let mut state = Moments::default();
    for value in values {
        interrupt::check()?;
        state.change(value, true)?;
    }
    state.result(name)
}

pub(super) struct Window {
    pub name: String,
    pub inputs: Vec<Output>,
    pub positions: Vec<usize>,
    pub arity: usize,
    pub partitions: usize,
    pub order: Vec<bool>,
    pub frame: Option<WindowFrame>,
    pub distance: usize,
    pub fallback: Cell,
}

impl Window {
    pub fn bind(name: String, f: &Function, spec: &WindowSpec, scope: &Scope,
                db: &Database, params: &mut Args) -> Result<Self> {
        require(spec.window_name.is_none(), "unsupported window name")?;
        let FunctionArguments::List(a) = &f.args else { return Err("expected arguments".into()) };
        require(a.duplicate_treatment.is_none() && a.clauses.is_empty(), "unsupported window options")?;
        let mut inputs = vec![];
        let mut args = a.args.as_slice();
        let mut distance = 1;
        let mut fallback = Null;
        let value = match name.as_str() {
            "ROW_NUMBER" | "RANK" | "DENSE_RANK" | "PERCENT_RANK" | "CUME_DIST" | "NTILE" => false,
            "COUNT" if matches!(args, [FunctionArg::Unnamed(FunctionArgExpr::Wildcard)]) => {
                args = &[];
                false
            }
            "LAG" | "LEAD" | "FIRST_VALUE" | "LAST_VALUE" | "NTH_VALUE" |
            "MIN" | "MAX" | "SUM" | "AVG" | "COUNT" | "JSON_ARRAYAGG" | "JSON_OBJECTAGG" => true,
            n if statistic(n) => true,
            _ => return Err("unsupported window function".into()),
        };
        let arity = if name == "JSON_OBJECTAGG" { 2 } else { usize::from(value) };
        for _ in 0..arity {
            let [FunctionArg::Unnamed(FunctionArgExpr::Expr(e)), rest @ ..] = args else {
                return Err("expected window value".into());
            };
            inputs.push(Output::parse(e, scope, db, params)?);
            args = rest;
        }
        let mut constant = |arg: &FunctionArg| {
            let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = arg else {
                return Err("expected constant window argument".to_owned());
            };
            Term::bind(e, &vec![], params)?.eval(&[])
        };
        let positive = matches!(name.as_str(), "NTILE" | "NTH_VALUE");
        if positive || (matches!(name.as_str(), "LAG" | "LEAD") && !args.is_empty()) {
            let Some(arg) = args.first() else { return Err("missing window offset".into()) };
            let Num(n) = constant(arg)? else { return Err("1210 HY000 Invalid window offset".into()) };
            require(n >= i64::from(positive), "1210 HY000 Invalid window offset")?;
            distance = usize::try_from(n).unwrap_or(usize::MAX);
            args = &args[1..];
            if !positive && args.len() == 1 {
                fallback = constant(&args[0])?;
                args = &[];
            }
        }
        require(args.is_empty(), "wrong number of window arguments")?;
        for expr in spec.partition_by.iter().chain(spec.order_by.iter().map(|o| &o.expr)) {
            inputs.push(Output::parse(expr, scope, db, params)?);
        }
        require(!inputs.iter().any(has_window), "3593 HY000 Nested window function")?;
        let mut frame = spec.window_frame.clone();
        bind_frame(&mut frame, params)?;
        Ok(Self { name, inputs, positions: vec![], arity, partitions: spec.partition_by.len(),
            order: spec.order_by.iter().map(|o| o.asc.unwrap_or(true)).collect(),
            frame, distance, fallback })
    }

    // Calculated keys occupy private, hidden columns. Normalize each such
    // column as a whole so peer equality and partition equality agree even
    // when CASE or COALESCE selects different types on different rows.
    pub fn normalize_keys(&self, rows: &mut [Row]) -> Result<()> {
        for &slot in &self.positions[self.arity..] {
            let common = coercion::Common::infer(rows.iter().map(|row| &row[slot]));
            for row in &mut *rows {
                common.convert(&mut row[slot])?;
            }
        }
        Ok(())
    }

    pub fn evaluate(&self, rows: &[Row]) -> Result<Vec<Cell>> {
        let start = self.arity;
        let end = start + self.partitions;
        let order: Vec<_> = self.positions[end..].iter().copied().zip(self.order.iter().copied()).collect();
        sets::window(&self.name, &self.positions[..start], self.frame.as_ref(), &self.positions[start..end],
            &order, rows, self.distance, &self.fallback)
    }
}

// Resolve the chain iteratively so cycles fail without recursive expansion.
pub(super) fn expand(mut spec: WindowSpec, windows: &BTreeMap<String, WindowSpec>) -> Result<WindowSpec> {
    let mut seen = std::collections::BTreeSet::new();
    while let Some(id) = spec.window_name.take() {
        let key = id.value.to_ascii_lowercase();
        require(seen.insert(key.clone()), "3580 HY000 Circular window inheritance")?;
        let parent = windows.get(&key).ok_or("3579 HY000 Unknown window")?;
        require(spec.partition_by.is_empty(), "3581 HY000 Cannot redefine window partition")?;
        require(spec.order_by.is_empty() || parent.order_by.is_empty(), "3582 HY000 Cannot redefine window order")?;
        require(parent.window_frame.is_none(), "3583 HY000 Cannot inherit framed window")?;
        spec.partition_by.clone_from(&parent.partition_by);
        if spec.order_by.is_empty() {
            spec.order_by.clone_from(&parent.order_by);
        }
        spec.window_name.clone_from(&parent.window_name);
    }
    Ok(spec)
}


pub(super) fn bind_frame(frame: &mut Option<WindowFrame>, params: &mut Args) -> Result<()> {

    if let Some(frame) = frame {
        for edge in std::iter::once(&mut frame.start_bound).chain(frame.end_bound.as_mut()) {
            if let WindowFrameBound::Following(Some(e)) | WindowFrameBound::Preceding(Some(e)) = edge {
                let is_interval = matches!(e.as_ref(), Expr::Interval(_));
                let target = match e.as_mut() {
                    Expr::Interval(interval) => interval.value.as_mut(),
                    expr => expr,
                };
                if matches!(target, Expr::Value(Literal::Placeholder(_))) {
                    let value = match Term::bind(target, &vec![], params)?.eval(&[])? {
                        Num(n) if n >= 0 => Literal::Number(n.to_string(), false),
                        Text(s) if is_interval => Literal::SingleQuotedString(s),
                        Fixed(n) if frame.units == WindowFrameUnits::Range && !n.is_sign_negative() => Literal::Number(n.normalize().to_string(), false),
                        _ => return Err("1210 HY000 Invalid frame offset".into()),
                    };
                    *target = Expr::Value(value);
                }
            }
        }
    }
    Ok(())
}

pub(super) fn grouped(o: &Output) -> bool {
    match o {
        Output::Window(w) => w.inputs.iter().any(grouped),
        Output::Formula(_, parts) => parts.iter().any(grouped),
        Output::Aggregate(..) | Output::Collection(_) | Output::Grouping(..) => true,
        _ => false,
    }
}

pub(super) fn has_window(o: &Output) -> bool {
    match o {
        Output::Window(_) => true,
        Output::Formula(_, parts) => parts.iter().any(has_window),
        _ => false,
    }
}

// Preserve the scalar binder's original layout, with source fields followed
// by extracted aggregates and window functions. Only carry referenced fields
// across grouping and HAVING.
pub(super) struct Deferred {
    target: usize,
    term: Term,
    width: usize,
    slots: Vec<(usize, usize)>,
}

impl Deferred {
    pub fn split(outputs: &mut Vec<(String, Output)>, width: usize, having: Option<&Term>) -> Result<Vec<Self>> {
        let mut formulas = vec![];
        for target in 0..outputs.len() {
            let o = &mut outputs[target].1;
            if !matches!(o, Output::Formula(..)) || !has_window(o) {
                continue;
            }
            require(!having.is_some_and(|t| t.references(target)), "3594 HY000 Window alias in HAVING")?;
            let Output::Formula(term, parts) = std::mem::replace(o, Output::Constant(Null)) else {
                unreachable!()
            };
            let mut slots = vec![];
            for i in 0..width {
                if term.references(i) {
                    slots.push((i, outputs.len()));
                    outputs.push((String::new(), Output::Field(i)));
                }
            }
            let size = width + parts.len();
            for (i, part) in parts.into_iter().enumerate() {
                slots.push((width + i, outputs.len()));
                outputs.push((String::new(), part));
            }
            formulas.push(Self { target, term, width: size, slots });
        }
        Ok(formulas)
    }

    pub fn apply(&self, rows: &mut [Row]) -> Result<()> {
        let mut input = vec![Null; self.width];
        for row in rows {
            interrupt::check()?;
            for &(i, slot) in &self.slots {
                input[i] = match &row[slot] {
                    v @ (Sum(_) | Average(_)) => Wide(v.big()?),
                    v => v.clone(),
                };
            }
            row[self.target] = self.term.eval(&input)?;
        }
        Ok(())
    }
}

// Named windows belong to the current query block, including when they
// appear inside a scalar function or a CASE arm.
pub(super) fn resolve(expr: &mut Expr, windows: &BTreeMap<String, WindowSpec>) -> Result<bool> {
    use std::ops::ControlFlow;
    struct Resolve<'a> {
        windows: &'a BTreeMap<String, WindowSpec>,
        depth: usize,
        found: bool,
    }
    impl VisitorMut for Resolve<'_> {
        type Break = String;
        fn pre_visit_query(&mut self, _: &mut Query) -> ControlFlow<String> {
            self.depth += 1;
            ControlFlow::Continue(())
        }
        fn post_visit_query(&mut self, _: &mut Query) -> ControlFlow<String> {
            self.depth -= 1;
            ControlFlow::Continue(())
        }
        fn pre_visit_expr(&mut self, e: &mut Expr) -> ControlFlow<String> {
            if self.depth == 0 {
                if let Expr::Function(f) = e {
                    if let Some(over) = &mut f.over {
                        self.found = true;
                        let spec = match over {
                            WindowType::WindowSpec(w) => w,
                            WindowType::NamedWindow(id) => {
                                let Some(w) = self.windows.get(&id.value.to_ascii_lowercase()) else {
                                    return ControlFlow::Break("3579 HY000 Unknown window".into());
                                };
                                w
                            }
                        };
                        match expand(spec.clone(), self.windows) {
                            Ok(w) => *over = WindowType::WindowSpec(w),
                            Err(e) => return ControlFlow::Break(e),
                        }
                    }
                }
            }
            ControlFlow::Continue(())
        }
    }
    let mut visitor = Resolve { windows, depth: 0, found: false };
    match VisitMut::visit(expr, &mut visitor) {
        ControlFlow::Break(e) => Err(e),
        _ => Ok(visitor.found),
    }
}
