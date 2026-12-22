use super::*;
use crate::syntax::{closing, ident, word};
use sqlparser::tokenizer::Token;
use std::collections::BTreeSet;

struct Cursor<'a>(&'a [Token]);
impl<'a> Cursor<'a> {
    fn take(&mut self) -> Result<&'a Token> {
        let (v, rest) = self
            .0
            .split_first()
            .ok_or("1064 42000 incomplete partition clause")?;
        self.0 = rest;
        Ok(v)
    }
    fn eat(&mut self, k: &str) -> bool {
        if self.0.first().is_some_and(|t| word(t) == k) {
            self.0 = &self.0[1..];
            true
        } else {
            false
        }
    }
    fn consume(&mut self, t: Token) -> bool {
        if self.0.first() == Some(&t) {
            self.0 = &self.0[1..];
            true
        } else {
            false
        }
    }
    fn group(&mut self) -> Result<&'a [Token]> {
        require(
            self.0.first() == Some(&Token::LParen),
            "1064 42000 expected parentheses",
        )?;
        let end = closing(self.0, 0)?;
        let inside = &self.0[1..end];
        self.0 = &self.0[end + 1..];
        Ok(inside)
    }
    fn count(&mut self) -> Result<usize> {
        let n = self
            .take()?
            .to_string()
            .parse()
            .map_err(|_| "invalid partition count")?;
        require(
            (1..=8192).contains(&n),
            "1504 HY000 invalid partition count",
        )?;
        Ok(n)
    }
    fn value(&mut self) -> Result<Cell> {
        let negative = self.consume(Token::Minus);
        match self.take()? {
            Token::SingleQuotedString(s) if !negative => Ok(Text(s.clone())),
            Token::Number(n, _) => Ok(Num(
                n.parse::<i64>().map_err(|_| "invalid bound")? * if negative { -1 } else { 1 }
            )),
            v if word(v) == "NULL" && !negative => Ok(Null),
            _ => Err("invalid partition value".into()),
        }
    }
    fn values(&mut self) -> Result<Row> {
        let mut values = vec![self.value()?];
        while self.consume(Token::Comma) {
            values.push(self.value()?);
        }
        require(self.0.is_empty(), "trailing partition value")?;
        Ok(values)
    }
}
fn field(t: &Table, n: &Token) -> Result<usize> {
    let name = ident(n).map_err(|_| "1486 HY000 partition function needs a column")?;
    t.columns
        .iter()
        .position(|c| c.name.eq_ignore_ascii_case(&name))
        .ok_or_else(|| format!("1054 42S22 unknown partition field {name}"))
}
fn literal(v: &Cell) -> String {
    match v {
        Text(t) => format!("'{}'", t.replace('\'', "''")),
        Num(n) => n.to_string(),
        _ => "NULL".into(),
    }
}
#[cfg_attr(feature = "replication", derive(serde::Serialize, serde::Deserialize))]
enum Bound {
    Hash,
    Less(Row),
    Max,
    List(Vec<Row>),
}
impl Bound {
    fn description(&self) -> Cell {
        let display = |r: &Row| r.iter().map(literal).collect::<Vec<_>>().join(",");
        match self {
            Self::Hash => Null,
            Self::Max => Text("MAXVALUE".into()),
            Self::Less(r) => Text(display(r)),
            Self::List(list) => Text(
                list.iter()
                    .map(|r| {
                        if r.len() > 1 {
                            format!("({})", display(r))
                        } else {
                            display(r)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(","),
            ),
        }
    }
}
#[cfg_attr(feature = "replication", derive(serde::Serialize, serde::Deserialize))]
struct Part {
    name: String,
    bound: Bound,
    subs: Vec<String>,
}
#[cfg_attr(feature = "replication", derive(serde::Serialize, serde::Deserialize))]
pub(super) struct Scheme {
    fields: Vec<usize>,
    method: String,
    year: bool,
    key_widths: Vec<usize>,
    sub: Option<usize>,
    parts: Vec<Part>,
}
impl Scheme {
    pub fn parse(t: &Table, tokens: &[Token]) -> Result<Self> {
        require(!t.ddl().temporary, "1562 HY000 temporary partitioned table")?;
        let mut p = Cursor(tokens);
        let linear = p.eat("LINEAR");
        let method = word(p.take()?);
        let hash = matches!(method.as_str(), "HASH" | "KEY");
        require(
            hash || (!linear && matches!(method.as_str(), "RANGE" | "LIST")),
            "unknown partition method",
        )?;
        let columns = !hash && p.eat("COLUMNS");
        if method == "KEY" && p.eat("ALGORITHM") {
            p.consume(Token::Eq);
            require(p.take()?.to_string() == "2", "unsupported KEY algorithm")?;
        }
        let mut args = Cursor(p.group()?);
        let year = method == "RANGE" && !columns && args.eat("YEAR");
        let fields = if method == "KEY" && args.0.is_empty() {
            t.indexes
                .get("primary")
                .or_else(|| {
                    t.indexes
                        .values()
                        .find(|idx| idx.unique && idx.fields.iter().all(|&i| t.columns[i].required))
                })
                .ok_or("1488 HY000 no partition key found")?
                .fields
                .clone()
        } else if year {
            let [v] = args.group()? else {
                return Err("YEAR needs a column".into());
            };
            require(args.0.is_empty(), "unsupported year expression")?;
            vec![field(t, v)?]
        } else {
            let mut fields = vec![field(t, args.take()?)?];
            while args.consume(Token::Comma) {
                fields.push(field(t, args.take()?)?);
            }
            require(
                args.0.is_empty() && (fields.len() == 1 || columns || method == "KEY"),
                "unsupported partition expression",
            )?;
            fields
        };
        if !columns && !year && method != "KEY" {
            require(
                matches!(
                    t.columns[fields[0]].kind,
                    DataType::Int(_)
                        | DataType::Integer(_)
                        | DataType::UnsignedInt(_)
                        | DataType::BigInt(_)
                        | DataType::UnsignedBigInt(_)
                        | DataType::TinyInt(_)
                ),
                "1659 HY000 invalid partition type",
            )?;
        }
        let count = if p.eat("PARTITIONS") {
            Some(p.count()?)
        } else {
            None
        };
        let mut sub = None;
        let mut subcount = 0;
        if p.eat("SUBPARTITION") {
            require(
                !hash && p.eat("BY") && p.eat("HASH"),
                "unsupported subpartitioning",
            )?;
            let [n] = p.group()? else {
                return Err("invalid subpartition key".into());
            };
            sub = Some(field(t, n)?);
            subcount = if p.eat("SUBPARTITIONS") {
                p.count()?
            } else {
                1
            };
        }
        for idx in t.indexes.values().filter(|i| i.unique) {
            require(
                fields
                    .iter()
                    .chain(sub.iter())
                    .all(|i| idx.fields.contains(i)),
                "1503 HY000 unique key lacks partition columns",
            )?;
        }
        let mut parts: Vec<Part> = vec![];
        if hash {
            require(
                p.0.is_empty(),
                "1497 HY000 explicit hash partition engines unsupported",
            )?;
            for i in 0..count.unwrap_or(1) {
                parts.push(Part {
                    name: format!("p{i}"),
                    bound: Bound::Hash,
                    subs: vec![],
                });
            }
        } else {
            let mut list = Cursor(p.group()?);
            let mut names = BTreeSet::new();
            let mut seen = BTreeSet::new();
            loop {
                require(list.eat("PARTITION"), "expected PARTITION")?;
                let name = ident(list.take()?)?;
                require(names.insert(name.clone()), "1517 HY000 duplicate partition")?;
                require(list.eat("VALUES"), "missing VALUES")?;
                let bound = if method == "RANGE" {
                    require(list.eat("LESS") && list.eat("THAN"), "expected LESS THAN")?;
                    require(
                        !matches!(parts.last().map(|p| &p.bound), Some(Bound::Max)),
                        "1493 HY000 MAXVALUE must be last",
                    )?;
                    if list.eat("MAXVALUE") {
                        Bound::Max
                    } else {
                        let mut group = Cursor(list.group()?);
                        if group.eat("MAXVALUE") {
                            require(group.0.is_empty(), "invalid MAXVALUE")?;
                            Bound::Max
                        } else {
                            let r = group.values()?;
                            require(r.len() == fields.len(), "range key length")?;
                            if let Some(Bound::Less(prev)) = parts.last().map(|p| &p.bound) {
                                require(prev < &r, "1493 HY000 range bounds must increase")?;
                            }
                            Bound::Less(r)
                        }
                    }
                } else {
                    require(list.eat("IN"), "expected IN")?;
                    let mut group = Cursor(list.group()?);
                    let mut values = vec![];
                    loop {
                        let r = if group.0.first() == Some(&Token::LParen) {
                            Cursor(group.group()?).values()?
                        } else {
                            vec![group.value()?]
                        };
                        require(r.len() == fields.len(), "list key length")?;
                        require(
                            seen.insert(r.clone()),
                            "1495 HY000 duplicate partition value",
                        )?;
                        values.push(r);
                        if !group.consume(Token::Comma) {
                            break;
                        }
                    }
                    require(group.0.is_empty(), "invalid list values")?;
                    values.sort_by_key(|r| r.first() != Some(&Null));
                    Bound::List(values)
                };
                while list.eat("COMMENT") || list.eat("ENGINE") {
                    list.consume(Token::Eq);
                    list.take()?;
                }
                let mut subs = vec![];
                if sub.is_some() {
                    if list.0.first() == Some(&Token::LParen) {
                        let mut items = Cursor(list.group()?);
                        loop {
                            require(items.eat("SUBPARTITION"), "expected SUBPARTITION")?;
                            let n = ident(items.take()?)?;
                            require(names.insert(n.clone()), "1517 HY000 duplicate partition")?;
                            subs.push(n);
                            if !items.consume(Token::Comma) {
                                break;
                            }
                        }
                        require(
                            items.0.is_empty() && subs.len() == subcount,
                            "subpartition count mismatch",
                        )?;
                    } else {
                        subs = (0..subcount).map(|i| format!("{name}sp{i}")).collect();
                    }
                }
                parts.push(Part { name, bound, subs });
                require(parts.len() * subcount.max(1) <= 8192, "too many partitions")?;
                if !list.consume(Token::Comma) {
                    break;
                }
            }
            require(
                list.0.is_empty() && p.0.is_empty() && count.is_none_or(|c| c == parts.len()),
                "1064 42000 partition count mismatch",
            )?;
        }
        let method = format!(
            "{}{}{}",
            if linear { "LINEAR " } else { "" },
            method,
            if columns { " COLUMNS" } else { "" }
        );
        let key_widths = if method.ends_with("KEY") {
            fields
                .iter()
                .map(|&i| match t.columns[i].kind {
                    DataType::Int(_)
                    | DataType::Integer(_)
                    | DataType::UnsignedInt(_)
                    | DataType::UnsignedInteger(_) => Ok(4),
                    DataType::BigInt(_) | DataType::UnsignedBigInt(_) => Ok(8),
                    DataType::TinyInt(_) => Ok(1),
                    _ => Err("KEY partitioning supports integer keys only".to_string()),
                })
                .collect::<Result<Vec<_>>>()?
        } else {
            vec![]
        };
        Ok(Self {
            key_widths,
            fields,
            method,
            year,
            sub,
            parts,
        })
    }
    pub fn route(&self, row: &Row) -> Result<(usize, usize)> {
        let mut key: Row = self.fields.iter().map(|&i| row[i].raw()).collect();
        if self.year {
            if let Text(date) = &key[0] {
                key[0] = Num(date
                    .get(..4)
                    .and_then(|s| s.parse().ok())
                    .ok_or("invalid date")?);
            }
        }
        let number = |c: &Cell| match c {
            Num(n) => Ok(n.unsigned_abs()),
            Null => Ok(0),
            _ => Err("integer key required"),
        };
        let index = if matches!(self.parts[0].bound, Bound::Hash) {
            let hash = if self.method.ends_with("KEY") {
                // KEY ALGORITHM=2 mixes the little-endian bytes of integer fields.
                let (mut nr, mut step) = (1u64, 4u64);
                for (v, &width) in key.iter().zip(&self.key_widths) {
                    match v {
                        Num(n) => {
                            for &byte in &n.to_le_bytes()[..width] {
                                nr ^= ((nr & 63) + step)
                                    .wrapping_mul(byte as u64)
                                    .wrapping_add(nr << 8);
                                step += 3;
                            }
                        }
                        Null => nr ^= (nr << 1) | 1,
                        _ => return Err("integer key required".into()),
                    }
                }
                nr as u32 as u64
            } else {
                number(&key[0])?
            };
            let n = self.parts.len() as u64;
            if self.method.starts_with("LINEAR") {
                let mask = n.next_power_of_two() - 1;
                let pos = hash & mask;
                if pos >= n {
                    pos & (mask >> 1)
                } else {
                    pos
                }
            } else {
                hash % n
            }
        } else {
            self.parts
                .iter()
                .position(|p| match &p.bound {
                    Bound::Less(r) => key < *r,
                    Bound::Max => true,
                    Bound::List(rows) => rows.contains(&key),
                    Bound::Hash => false,
                })
                .ok_or("1526 HY000 no partition for value")? as u64
        } as usize;
        let sub = if let Some(i) = self.sub {
            (number(&row[i])? % self.parts[index].subs.len() as u64) as usize
        } else {
            0
        };
        Ok((index, sub))
    }
}
impl Table {
    pub(crate) fn partition_slice(&self, parts: &[Ident]) -> Result<Table> {
        let scheme = self.scheme.as_ref().ok_or("not partitioned")?;
        let mut allowed = BTreeSet::new();
        for id in parts {
            let mut found = false;
            for (i, p) in scheme.parts.iter().enumerate() {
                for j in 0..p.subs.len().max(1) {
                    if id.value.eq_ignore_ascii_case(&p.name)
                        || p.subs
                            .get(j)
                            .is_some_and(|s| id.value.eq_ignore_ascii_case(s))
                    {
                        allowed.insert((i, j));
                        found = true;
                    }
                }
            }
            require(found, "unknown partition")?;
        }
        let mut result = self.clone();
        result.rows = Tree::new();
        result.indexes.clear();
        for (&id, row) in self.rows.iter() {
            if allowed.contains(&scheme.route(row)?) {
                result.rows.insert_mut(id, row.clone());
            }
        }
        Ok(result)
    }
    pub(super) fn partition_rows(&self, schema: &str, name: &str, rows: &mut Vec<Row>) {
        let Some(s) = &self.scheme else {
            rows.push(vec![
                Text(schema.into()),
                Text(name.into()),
                Null,
                Null,
                Null,
                Null,
                Null,
                Null,
                Null,
            ]);
            return;
        };
        for (i, p) in s.parts.iter().enumerate() {
            for j in 0..p.subs.len().max(1) {
                let (sub, method, order) = if let Some(n) = p.subs.get(j) {
                    (Text(n.clone()), Text("HASH".into()), Num(j as i64 + 1))
                } else {
                    (Null, Null, Null)
                };
                rows.push(vec![
                    Text(schema.into()),
                    Text(name.into()),
                    Text(p.name.clone()),
                    sub,
                    Text(s.method.clone()),
                    method,
                    p.bound.description(),
                    Num(i as i64 + 1),
                    order,
                ]);
            }
        }
    }
}
