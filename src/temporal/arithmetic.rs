use super::duration::{parse_clock, render, warn, LIMIT, SECOND};
use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Literal,
    StringColumn,
    Date,
    Datetime(u32),
    Time(u32),
}
impl Kind {
    pub(crate) fn column(kind: &DataType) -> Self {
        match kind {
            DataType::Date => Self::Date,
            DataType::Datetime(p) | DataType::Timestamp(p, _) => {
                Self::Datetime(p.unwrap_or(0).min(6) as u32)
            }
            DataType::Time(p, _) => Self::Time(p.unwrap_or(0).min(6) as u32),
            DataType::Varchar(_) | DataType::Char(_) | DataType::Text => Self::StringColumn,
            _ => Self::Literal,
        }
    }
    pub(crate) fn precision(self, raw: &str) -> u32 {
        match self {
            Self::StringColumn => 6,
            Self::Time(p) | Self::Datetime(p) => p,
            Self::Date => 0,
            Self::Literal => fraction_width(raw),
        }
    }
}

enum Input {
    Stamp(NaiveDateTime),
    Duration(i128),
}

fn parse(raw: &str, kind: Kind, legacy: bool, as_time: bool) -> Option<Input> {
    let text = raw.trim();
    let date_only = text.len() == 10 && text.as_bytes().get(4) == Some(&b'-');
    if date_only && legacy && kind != Kind::Date && date(text).is_ok() {
        warn(raw);
        return parse_clock(&text[..4]).map(Input::Duration);
    }
    if date_only || text.contains([' ', 'T']) || text.len() == 14 {
        if let Ok(dt) = datetime(text) {
            if as_time && !legacy {
                return Some(Input::Duration(
                    i128::from(dt.num_seconds_from_midnight()) * SECOND
                        + i128::from(dt.nanosecond() / 1000),
                ));
            }
            return Some(Input::Stamp(dt));
        }
    }
    if let Some(us) = parse_clock(text) {
        if us.abs() > LIMIT {
            warn(raw)
        }
        return Some(Input::Duration(us.clamp(-LIMIT, LIMIT)));
    }
    if legacy || as_time {
        warn(raw)
    } else {
        diagnostics::expression_warning(1292, format!("Incorrect datetime value: '{raw}'"));
    }
    None
}

fn overflow(name: &str, args: &[Cell; 2], ty: &str) {
    let literal = |v: &Cell| match v {
        Text(s) => format!("'{}'", s.replace(char::from(39), "''")),
        _ => functions::string(v),
    };
    diagnostics::expression_warning(
        6527,
        format!(
            "{ty} value is out of range in '{}({},{})'",
            name.to_ascii_lowercase(),
            literal(&args[0]),
            literal(&args[1])
        ),
    );
}

pub(crate) fn eval(name: &str, args: [Cell; 2], kinds: [Kind; 2]) -> Cell {
    if args.contains(&Null) {
        return Null;
    }
    let legacy = matches!(CALENDAR.get().1, Version::V84);
    let diff = name == "TIMEDIFF";
    let a = functions::string(&args[0]);
    let b = functions::string(&args[1]);
    let Some(left) = parse(&a, kinds[0], legacy, false) else {
        return Null;
    };
    let Some(right) = parse(&b, kinds[1], legacy, !diff) else {
        return Null;
    };
    let precision = kinds[0].precision(&a).max(kinds[1].precision(&b));
    let fixed = diff || matches!(kinds[0], Kind::Time(_) | Kind::Datetime(_) | Kind::Date);
    let scale = |fraction: bool| {
        if fixed {
            precision
        } else if fraction {
            6
        } else {
            0
        }
    };
    let sign = if name == "ADDTIME" { 1 } else { -1 };
    let us = match (left, right) {
        (Input::Stamp(start), Input::Stamp(end)) if diff => {
            if legacy && (kinds[0] == Kind::Date) != (kinds[1] == Kind::Date) {
                return Null;
            }
            i128::from((start - end).num_microseconds().unwrap())
        }
        (Input::Stamp(start), Input::Duration(delta)) if !diff => {
            let next = start.checked_add_signed(TimeDelta::microseconds((sign * delta) as i64));
            let Some(dt) = next.filter(|d| (0..=9999).contains(&d.year())) else {
                if legacy {
                    diagnostics::expression_warning(
                        1441,
                        "Datetime function: add_time field overflow".into(),
                    )
                } else {
                    overflow(name, &args, "DATETIME")
                }
                return Null;
            };
            let time = i128::from(dt.num_seconds_from_midnight()) * SECOND
                + i128::from(dt.nanosecond() / 1000);
            return Text(format!(
                "{} {}",
                dt.date(),
                render(false, time, scale(time % SECOND != 0))
            ));
        }
        (Input::Duration(x), Input::Duration(y)) => x + sign * y,
        _ => return Null,
    };
    if us.abs() > LIMIT {
        if legacy || diff {
            warn(&render(us < 0, us.abs(), precision))
        } else {
            overflow(name, &args, "TIME")
        }
    }
    let clipped = us.abs().min(LIMIT);
    Text(render(us < 0, clipped, scale(clipped % SECOND != 0)))
}
