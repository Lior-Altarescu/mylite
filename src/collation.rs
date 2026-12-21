use super::*;
use std::cmp::Ordering;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
use Cell::*;

#[derive(Clone, Debug)]
pub(crate) struct Label {
    pub raw: String,
    pub collation: String,
    key: String,
}
impl Label {
    pub fn make(raw: String, collation: &str) -> Cell {
        let key = fold(&raw, collation, true);
        Collated(Self {
            raw,
            key,
            collation: collation.into(),
        })
    }
}
impl PartialEq for Label {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}
impl Eq for Label {}
impl Ord for Label {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key.cmp(&other.key)
    }
}
impl PartialOrd for Label {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
fn fold(s: &str, mode: &str, pad: bool) -> String {
    let s = if pad && !mode.contains("0900") && mode != "binary" {
        s.trim_end_matches(' ')
    } else {
        s
    };
    if !mode.ends_with("_ci") {
        return s.into();
    }
    let lower = s.to_lowercase();
    if mode.contains("_as_") {
        lower.nfc().collect()
    } else {
        lower
            .nfd()
            .filter(|&c| !is_combining_mark(c))
            .collect::<String>()
            .replace('ß', "ss")
            .replace('ς', "σ")
    }
}
impl Cell {
    pub(crate) fn raw(&self) -> Cell {
        if let Timestamp(t) = self {
            return Text(temporal::display_timestamp(t));
        }
        if let Collated(v) = self {
            Text(v.raw.clone())
        } else {
            self.clone()
        }
    }
    pub(crate) fn with_mode(&self, mode: &str) -> Cell {
        match self {
            Text(s) => Label::make(s.clone(), mode),
            Collated(v) => Label::make(v.raw.clone(), mode),
            _ => self.clone(),
        }
    }
}
pub(super) fn pair(a: Cell, b: Cell) -> (Cell, Cell) {
    match (&a, &b) {
        (Collated(v), Text(_)) => {
            let b = b.with_mode(&v.collation);
            (a, b)
        }
        (Text(_), Collated(v)) => (a.with_mode(&v.collation), b),
        _ => (a, b),
    }
}
pub(super) fn like(a: Cell, b: Cell, negate: bool) -> Result<Cell> {
    if a == Null || b == Null {
        return Ok(Null);
    }
    let mode = match &a {
        Collated(v) => &v.collation,
        _ => "utf8mb4_0900_ai_ci",
    };
    let (Text(s), Text(p)) = (a.raw(), b.raw()) else {
        return Err("LIKE requires text".into());
    };
    let chars: Vec<_> = fold(&s, mode, false).chars().collect();
    let mut dp = vec![false; chars.len() + 1];
    dp[0] = true;
    let pattern = fold(&p, mode, false);
    let mut iter = pattern.chars();
    while let Some(c) = iter.next() {
        if c == '%' {
            for i in 1..dp.len() {
                dp[i] |= dp[i - 1];
            }
            continue;
        }
        let literal = if c == '\\' {
            iter.next().unwrap_or(c)
        } else {
            c
        };
        for i in (1..dp.len()).rev() {
            dp[i] = dp[i - 1] && (c == '_' || chars[i - 1] == literal)
        }
        dp[0] = false;
    }
    Ok(Num((dp[chars.len()] ^ negate) as i64))
}
