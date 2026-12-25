use super::*;

pub(super) const DATE_TRUNCATION: &str = "Time discarded from date variable";
pub(super) const DECIMAL_TRUNCATION: &str = "Data truncated for decimal variable";

pub(super) const DEFAULT_MODE:&str="ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION";

// MySQL sql_mode_t values in SHOW VARIABLES order. Some default flags
// are only accepted as part of the complete default setting.
const SQL_MODES: &[(&str, u64)] = &[
    ("ONLY_FULL_GROUP_BY", 1 << 5),
    ("NO_UNSIGNED_SUBTRACTION", 1 << 6),
    ("NO_AUTO_VALUE_ON_ZERO", 1 << 19),
    ("STRICT_TRANS_TABLES", 1 << 21),
    ("STRICT_ALL_TABLES", 1 << 22),
    ("NO_ENGINE_SUBSTITUTION", 1 << 30),
    ("TIME_TRUNCATE_FRACTIONAL", 1 << 32),
];

#[derive(Clone, Default)]
pub(crate) struct Diagnostics {
    pub relaxed: bool,
    pub found_rows: bool,
    pub preserve_zero: bool,
    pub row: usize,
    pub messages: Vec<(u16, String)>,
}
impl Database {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn sql_mode_flags(&self) -> u64 {
        let mode = self.mode.as_deref().unwrap_or(DEFAULT_MODE);
        let mut flags = 0;
        for name in mode.split(',') {
            flags |= match name {
                "NO_ZERO_IN_DATE" => 1 << 23,
                "NO_ZERO_DATE" => 1 << 24,
                "ERROR_FOR_DIVISION_BY_ZERO" => 1 << 26,
                _ => SQL_MODES.iter().find(|m| m.0 == name).map_or(0, |m| m.1),
            };
        }
        flags
    }
    pub(crate) fn set_mode(&mut self, value: &[Expr]) -> Result<()> {
        let mode = match value {
            [Expr::Value(Literal::SingleQuotedString(s))] => {
                let requested = s.to_ascii_uppercase();
                let modes: Vec<_> = requested.split(',').filter(|x| !x.is_empty()).collect();
                if requested == DEFAULT_MODE {
                    None
                } else {
                    require(
                        modes
                            .iter()
                            .all(|m| SQL_MODES.iter().any(|(name, _)| name == m)),
                        "1231 42000 Variable 'sql_mode' can't be set to the requested value",
                    )?;
                    Some(
                        SQL_MODES
                            .iter()
                            .map(|&(name, _)| name)
                            .filter(|m| modes.contains(m))
                            .collect::<Vec<_>>()
                            .join(","),
                    )
                }
            }
            [Expr::Identifier(i)] if i.value.eq_ignore_ascii_case("default") => None,
            _ => return Err("unsupported sql_mode".into()),
        };
        self.relaxed = mode.as_ref().is_some_and(|m| !m.contains("STRICT_"));
        self.mode = mode;
        Ok(())
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub fn replication_diagnostics(&mut self, note: Option<(u16, String)>) {
        self.warnings.clear();
        self.has_error = false;
        self.warnings.extend(note);
    }
    pub fn warning_count(&self) -> u16 {
        self.warnings.len().min(u16::MAX as usize) as u16
    }
    pub(crate) fn show_warnings(&self, arrays: bool, request: Report) -> Value {
        let error = |(code, msg): &(u16, String)| {
            self.has_error || (*code == 1758 && msg == "Invalid condition number")
        };
        let visible = self
            .warnings
            .iter()
            .filter(|row| !request.errors_only || error(row));
        if request.count {
            let n = visible.count().min(u16::MAX as usize) as u16;
            let column = if request.errors_only {
                "@@session.error_count"
            } else {
                "@@session.warning_count"
            };
            let row = if arrays {
                json!([n])
            } else {
                json!({(column):n})
            };
            #[cfg(not(target_arch = "wasm32"))]
            if self.wire_columns {
                return json!({"columns":[column],"rows":[row],"fields":[
                    {"name":column,"type":8,"length":21,"flags":160,"decimals":0,"charset":63}
                ]});
            }
            return json!({"columns":[column],"rows":[row]});
        }
        let rows: Vec<_> = visible
            .skip(request.offset)
            .take(request.limit)
            .map(|row @ (code, msg)| {
                let level = if error(row) {
                    "Error"
                } else if !self.has_error
                    && (matches!(*code, 1449 | 1537 | 1544 | 1588 | 3083 | 3084 | 3162 | 3163)
                        || (*code == 1305 && msg.starts_with("Event "))
                        || (*code == 1292 && msg == DATE_TRUNCATION)
                        || (*code == 1265 && msg == DECIMAL_TRUNCATION))
                {
                    "Note"
                } else {
                    "Warning"
                };
                if arrays {
                    json!([level, code, msg])
                } else {
                    json!({"Level":level,"Code":code,"Message":msg})
                }
            })
            .collect();
        #[cfg(not(target_arch = "wasm32"))]
        if self.wire_columns {
            let charset = self.wire_charset();
            return json!({"columns":["Level","Code","Message"],"rows":rows,"fields":[
                {"name":"Level","type":253,"length":28,"flags":1,"decimals":31,"charset":charset},
                {"name":"Code","type":3,"length":5,"flags":161,"decimals":0,"charset":63},
                {"name":"Message","type":253,"length":2048,"flags":1,"decimals":31,"charset":charset}
            ]});
        }
        json!({"columns":["Level","Code","Message"],"rows":rows})
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Report {
    pub errors_only: bool,
    pub count: bool,
    pub offset: usize,
    pub limit: usize,
}

// Scalar expressions are evaluated without a mutable Database. Scope their
// diagnostics to the current command, including nested routine invocations.
thread_local! {
    static PREPARED_EXECUTION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static EXPRESSION_WARNINGS: std::cell::RefCell<Option<Vec<(u16,String)>>> = const { std::cell::RefCell::new(None) };
}
pub(super) fn expression_warning(code: u16, message: String) {
    EXPRESSION_WARNINGS.with_borrow_mut(|slot| {
        if let Some(list) = slot {
            if list.len() < usize::from(u16::MAX) {
                list.push((code, message));
            }
        }
    });
}
pub(super) fn collect_expression_warnings<T>(run: impl FnOnce() -> T) -> (T, Vec<(u16, String)>) {
    let outer = EXPRESSION_WARNINGS.replace(Some(Vec::new()));
    let result = run();
    (
        result,
        EXPRESSION_WARNINGS.replace(outer).unwrap_or_default(),
    )
}

// Literal length resolution runs when preparing a statement. Its warnings
// must not be repeated on each subsequent prepared execution.
pub(super) fn resolving_literals() -> bool {
    !PREPARED_EXECUTION.get()
}

pub(super) fn command_warnings<T>(prepared: bool, run: impl FnOnce() -> T) -> (T, Vec<(u16, String)>) {
    let outer = PREPARED_EXECUTION.replace(prepared);
    let result = collect_expression_warnings(run);
    PREPARED_EXECUTION.set(outer);
    result
}
