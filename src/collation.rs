mod derivation;
mod literals;
mod single_byte;
pub(crate) fn single_byte(name: &str) -> bool {
    single_byte::charset(name).is_some()
}
use super::*;
pub(crate) use derivation::*;
pub(crate) use literals::{conversion_mode, convert, introduced_text};
use std::cmp::Ordering;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
use Cell::*;
pub(super) const DEFAULT: &str = "utf8mb4_0900_ai_ci";
thread_local! {
    static CONNECTION:std::cell::Cell<&'static str>=const {std::cell::Cell::new(DEFAULT)};
}
pub(super) fn begin_statement(mode: Option<&'static str>) {
    CONNECTION.set(mode.unwrap_or(DEFAULT));
}
pub(super) const SUPPORTED: &[&str] = &[
    DEFAULT,
    "utf8mb4_unicode_ci",
    "utf8mb4_bin",
    "utf8mb4_0900_bin",
    "utf8mb4_0900_as_ci",
    "utf8mb4_0900_as_cs",
    "utf8mb4_general_ci",
];
pub(super) fn resolve(name: &str) -> Result<&'static str> {
    SUPPORTED
        .iter()
        .copied()
        .find(|m| m.eq_ignore_ascii_case(name))
        .ok_or_else(|| format!("1273 HY000 Unknown collation: '{name}'"))
}

#[derive(Clone, Debug)]
pub(crate) struct Label {
    pub raw: String,
    pub encoded: Option<std::sync::Arc<[u8]>>,
    pub collation: String,
    key: String,
}
impl Label {
    fn refresh_key(&mut self) {
        if let Some(key) =
            single_byte::key(&self.raw, &self.collation, self.encoded.as_deref(), true)
        {
            self.key = key;
        }
    }
    pub fn make(raw: String, collation: &str) -> Cell {
        let key = fold(&raw, collation, true);
        Collated(Self {
            raw,
            encoded: None,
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
    if let Some(key) = single_byte::key(s, mode, None, pad) {
        return key;
    }
    let s = if pad && !mode.contains("0900") && mode != "binary" {
        s.trim_end_matches(' ')
    } else {
        s
    };
    if mode == "utf8mb3_tolower_ci" {
        return s.to_lowercase();
    }
    if mode.ends_with("_as_cs") {
        return s.nfc().collect();
    }
    if !mode.ends_with("_ci") {
        return s.into();
    }
    let lower = if mode == DEFAULT {
        s.nfkd()
            .map(|c| match c {
                'ァ'..='ヶ' => char::from_u32(c as u32 - 0x60).unwrap(),
                _ => c,
            })
            .collect::<String>()
            .to_lowercase()
    } else {
        s.to_lowercase()
    };
    if mode.contains("_as_") {
        lower.nfc().collect()
    } else {
        let base = lower
            .nfd()
            .filter(|&c| !is_combining_mark(c))
            .collect::<String>()
            .replace('ς', "σ");
        if mode == "utf8mb3_general_ci" {
            // Legacy general_ci compares single-character uppercase weights.
            // For example, ASCII letters sort before an underscore.
            return base.replace('ß', "s").to_uppercase();
        }
        if mode == "utf8mb4_general_ci" {
            return base.replace('ß', "s");
        }
        let base = base.replace('ß', "ss").replace('œ', "oe");
        if !mode.contains("0900") {
            return base;
        }
        base.replace('æ', "ae")
            .replace('ø', "o")
            .replace('ł', "l")
            .replace(['đ', 'ð'], "d")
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
            Collated(v) => {
                let mut result = Label::make(v.raw.clone(), mode);
                if let Collated(label) = &mut result {
                    label.encoded.clone_from(&v.encoded);
                    if v.encoded.is_some()
                        && mode.split('_').next() == v.collation.split('_').next()
                    {
                        label.refresh_key();
                    }
                }
                result
            }
            _ => self.clone(),
        }
    }
}
pub(super) fn pair(a: Cell, b: Cell) -> (Cell, Cell) {
    match (&a, &b) {
        (Bytes(_), Text(t)) => (a, Bytes(t.as_bytes().to_vec())),
        (Text(t), Bytes(_)) => (Bytes(t.as_bytes().to_vec()), b),
        (Text(_), Text(_)) => {
            let mode = CONNECTION.get();
            (a.with_mode(mode), b.with_mode(mode))
        }
        (Collated(v), Text(_)) => {
            let b = b.with_mode(&v.collation);
            (a, b)
        }
        (Text(_), Collated(v)) => (a.with_mode(&v.collation), b),
        _ => (a, b),
    }
}
pub(super) fn like(a: Cell, b: Cell, negate: bool, escape: Option<char>) -> Result<Cell> {
    if a == Null || b == Null {
        return Ok(Null);
    }
    let mode = match (&a, &b) {
        (Collated(v), _) | (_, Collated(v)) => &v.collation,
        _ => CONNECTION.get(),
    };
    let (Text(s), Text(p)) = (a.raw(), b.raw()) else {
        return Err("LIKE requires text".into());
    };
    // LIKE advances one original character per literal or underscore, even
    // when a collation expands a character to several comparison weights.
    let chars: Vec<_> = s
        .chars()
        .map(|c| fold(&c.to_string(), mode, false))
        .collect();
    let mut dp = vec![false; chars.len() + 1];
    dp[0] = true;
    let mut iter = p.chars();
    while let Some(c) = iter.next() {
        let escaped = Some(c) == escape;
        if c == '%' && !escaped {
            for i in 1..dp.len() {
                dp[i] |= dp[i - 1];
            }
            continue;
        }
        let literal = if escaped { iter.next().unwrap_or(c) } else { c };
        let weight = fold(&literal.to_string(), mode, false);
        for i in (1..dp.len()).rev() {
            dp[i] = dp[i - 1] && ((c == '_' && !escaped) || chars[i - 1] == weight)
        }
        dp[0] = false;
    }
    Ok(Num((dp[chars.len()] ^ negate) as i64))
}
