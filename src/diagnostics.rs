use super::*;

pub(super) const DEFAULT_MODE:&str="ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION";

#[derive(Clone, Default)]
pub(crate) struct Diagnostics {
    pub relaxed: bool,
    pub row: usize,
    pub messages: Vec<(u16, String)>,
}
impl Database {
    pub(crate) fn set_mode(&mut self, value: &[Expr]) -> Result<()> {
        let mode = match value {
            [Expr::Value(Literal::SingleQuotedString(s))] => {
                let requested = s.to_ascii_uppercase();
                let modes: Vec<_> = requested.split(',').filter(|x| !x.is_empty()).collect();
                let valid = [
                    "STRICT_TRANS_TABLES",
                    "STRICT_ALL_TABLES",
                    "NO_ENGINE_SUBSTITUTION",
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
    pub(crate) fn show_warnings(&self, arrays: bool) -> Value {
        let rows: Vec<_> = self
            .warnings
            .iter()
            .map(|(code, msg)| {
                if arrays {
                    json!(["Warning", code, msg])
                } else {
                    json!({"Level":"Warning","Code":code,"Message":msg})
                }
            })
            .collect();
        json!({"columns":["Level","Code","Message"],"rows":rows})
    }
}
