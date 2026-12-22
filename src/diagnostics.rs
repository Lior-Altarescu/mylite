use super::*;

pub(super) const DEFAULT_MODE:&str="ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION";

#[derive(Clone, Default)]
pub(crate) struct Diagnostics {
    pub relaxed: bool,
    pub found_rows: bool,
    pub preserve_zero: bool,
    pub row: usize,
    pub generated_id: Option<i64>,
    pub messages: Vec<(u16, String)>,
}
impl Database {
    pub(crate) fn set_mode(&mut self, value: &[Expr]) -> Result<()> {
        let mode = match value {
            [Expr::Value(Literal::SingleQuotedString(s))] => {
                let requested = s.to_ascii_uppercase();
                let modes: Vec<_> = requested.split(',').filter(|x| !x.is_empty()).collect();
                let valid = [
                    "NO_UNSIGNED_SUBTRACTION",
                    "NO_AUTO_VALUE_ON_ZERO",
                    "STRICT_TRANS_TABLES",
                    "STRICT_ALL_TABLES",
                    "NO_ENGINE_SUBSTITUTION",
                    "TIME_TRUNCATE_FRACTIONAL",
                ];
                if requested == DEFAULT_MODE {
                    None
                } else {
                    require(
                        modes.iter().all(|m| valid.contains(m)),
                        "1231 42000 Variable 'sql_mode' can't be set to the requested value",
                    )?;
                    Some(
                        valid
                            .into_iter()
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
    pub fn warning_count(&self) -> u16 {
        self.warnings.len().min(u16::MAX as usize) as u16
    }
    pub(crate) fn show_warnings(&self, arrays: bool, request: Report) -> Value {
        let level = if self.has_error { "Error" } else { "Warning" };
        let visible = !request.errors_only || self.has_error;
        if request.count {
            let n = if visible { self.warning_count() } else { 0 };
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
            return json!({"columns":[column],"rows":[row]});
        }
        let rows: Vec<_> = self
            .warnings
            .iter()
            .skip(request.offset)
            .take(if visible { request.limit } else { 0 })
            .map(|(code, msg)| {
                if arrays {
                    json!([level, code, msg])
                } else {
                    json!({"Level":level,"Code":code,"Message":msg})
                }
            })
            .collect();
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
