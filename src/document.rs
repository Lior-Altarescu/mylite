use super::*;
use Cell::*;
const PATH: &str = "3143 42000 Invalid JSON path expression";
pub(super) fn accepts(n: &str, k: usize) -> bool {
    match n {
        "JSON_VALID" | "JSON_TYPE" | "JSON_UNQUOTE" | "JSON_QUOTE" | "JSON_DEPTH" => k == 1,
        "JSON_KEYS" | "JSON_LENGTH" => k == 1 || k == 2,
        "JSON_ARRAY" => true,
        "JSON_OBJECT" => k % 2 == 0,
        "JSON_MERGE_PATCH" | "JSON_EXTRACT" | "JSON_REMOVE" => k >= 2,
        "JSON_ARRAY_APPEND" | "JSON_SET" | "JSON_INSERT" | "JSON_REPLACE" => k >= 3 && k % 2 == 1,
        "JSON_CONTAINS" => k == 2 || k == 3,
        "JSON_CONTAINS_PATH" => k >= 3,
        "JSON_OVERLAPS" => k == 2,
        _ => false,
    }
}
pub(super) fn parse(c: &Cell) -> Result<Value> {
    match c.raw() {
        Text(t) | Document(t) => {
            serde_json::from_str(&t).map_err(|_| "3141 22032 Invalid JSON text".into())
        }
        _ => Err("3146 22032 expected JSON document".into()),
    }
}
fn item(c: &Cell) -> Value {
    match c {
        Num(n) => json!(n),
        Fixed(d) => serde_json::from_str(&d.to_string()).unwrap_or(Value::Null),
        _ => c.json(),
    }
}
// A window frame and an ordinary group have the same JSON aggregation
// rules. SQL NULL values are JSON null, but an empty input is SQL NULL.
#[derive(Default)]
pub(super) struct JsonGroup {
    array: Vec<Value>,
    object: serde_json::Map<String, Value>,
}

impl JsonGroup {
    pub fn push(&mut self, key: Option<&Cell>, value: &Cell) -> Result<()> {
        let value = match value {
            Sum(_) | Wide(_) | Average(_) | Unsigned(_) => {
                serde_json::from_str(&functions::string(value)).map_err(|_| "invalid JSON number")?
            }
            _ => item(value),
        };
        if let Some(key) = key {
            require(*key != Null, "3158 22032 JSON documents may not contain NULL member names")?;
            self.object.insert(functions::string(key), value);
        } else {
            self.array.push(value);
        }
        Ok(())
    }

    pub fn finish(self) -> Cell {
        if !self.object.is_empty() {
            doc(Value::Object(self.object))
        } else if !self.array.is_empty() {
            doc(Value::Array(self.array))
        } else {
            Null
        }
    }
}

enum Step {
    AnyIndex,
    AnyKey,
    Key(String),
    Index(usize),
}
fn path(c: &Cell) -> Result<Vec<Step>> {
    let Text(t) = c.raw() else {
        return Err(PATH.into());
    };
    let mut p = t.strip_prefix('$').ok_or(PATH)?;
    let mut steps = vec![];
    while !p.is_empty() {
        if let Some(rest) = p.strip_prefix("[*]") {
            steps.push(Step::AnyIndex);
            p = rest;
            continue;
        }
        if let Some(rest) = p.strip_prefix(".*") {
            steps.push(Step::AnyKey);
            p = rest;
            continue;
        }
        if let Some(rest) = p.strip_prefix('.') {
            if rest.starts_with('"') {
                let mut strings = serde_json::Deserializer::from_str(rest).into_iter::<String>();
                let key = strings.next().ok_or(PATH)?.map_err(|_| PATH)?;
                steps.push(Step::Key(key));
                p = &rest[strings.byte_offset()..];
            } else {
                let (key, next) = rest.split_at(rest.find(['.', '[']).unwrap_or(rest.len()));
                require(!key.is_empty() && !key.contains('*'), PATH)?;
                steps.push(Step::Key(key.to_string()));
                p = next;
            }
        } else if let Some(rest) = p.strip_prefix('[') {
            let (i, next) = rest.split_once(']').ok_or(PATH)?;
            steps.push(Step::Index(i.parse().map_err(|_| PATH)?));
            p = next;
        } else {
            return Err(PATH.into());
        }
    }
    Ok(steps)
}
fn at<'a>(mut value: &'a mut Value, steps: &[Step]) -> Option<&'a mut Value> {
    for step in steps {
        value = match step {
            Step::AnyIndex | Step::AnyKey => return None,
            Step::Key(k) => value.get_mut(k)?,
            Step::Index(i) => value.get_mut(*i)?,
        };
    }
    Some(value)
}
fn doc(v: Value) -> Cell {
    Document(v.to_string())
}
fn depth(v: &Value) -> usize {
    1 + match v {
        Value::Array(a) => a.iter().map(depth).max().unwrap_or(0),
        Value::Object(o) => o.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}
fn contains(v: &Value, c: &Value) -> bool {
    match (v, c) {
        (Value::Object(m), Value::Object(q)) => q
            .iter()
            .all(|(k, x)| m.get(k).is_some_and(|y| contains(y, x))),
        (Value::Array(_), Value::Array(q)) => q.iter().all(|x| contains(v, x)),
        (Value::Array(a), _) => a.iter().any(|x| contains(x, c)),
        _ => v == c,
    }
}
pub(super) fn eval(name: &str, a: &[Cell]) -> Result<Cell> {
    if name == "JSON_ARRAY" {
        return Ok(doc(Value::Array(a.iter().map(item).collect())));
    }
    if name == "JSON_OBJECT" {
        let mut m = serde_json::Map::new();
        for pair in a.chunks_exact(2) {
            let Text(k) = pair[0].raw() else {
                return Err("3158 22032 expected JSON key".into());
            };
            m.insert(k, item(&pair[1]));
        }
        return Ok(doc(Value::Object(m)));
    }
    if a[0] == Null {
        return Ok(Null);
    }
    match name {
        "JSON_VALID" => return Ok(Num(parse(&a[0]).is_ok() as i64)),
        "JSON_QUOTE" => return Ok(Text(item(&a[0]).to_string())),
        "JSON_UNQUOTE" => {
            return Ok(match parse(&a[0]) {
                Ok(Value::String(s)) => Text(s),
                Ok(v) => Text(v.to_string()),
                Err(_) => a[0].raw(),
            })
        }
        _ => {}
    }
    let mut v = parse(&a[0])?;
    if name == "JSON_MERGE_PATCH" {
        for patch in &a[1..] {
            if *patch == Null {
                return Ok(Null);
            }
            merge_patch(&mut v, parse(patch)?)
        }
        return Ok(doc(v));
    }
    if name == "JSON_ARRAY_APPEND" {
        for pair in a[1..].chunks_exact(2) {
            if pair[0] == Null {
                return Ok(Null);
            }
            if let Some(x) = at(&mut v, &path(&pair[0])?) {
                let add = item(&pair[1]);
                if let Value::Array(vals) = x {
                    vals.push(add)
                } else {
                    *x = json!([x.take(), add])
                }
            }
        }
        return Ok(doc(v));
    }
    if matches!(
        name,
        "JSON_SET" | "JSON_REPLACE" | "JSON_INSERT" | "JSON_REMOVE"
    ) {
        let remove = name == "JSON_REMOVE";
        for pair in a[1..].chunks(if remove { 1 } else { 2 }) {
            if pair[0] == Null {
                return Ok(Null);
            }
            let steps = path(&pair[0])?;
            let Some((last, parents)) = steps.split_last() else {
                require(!remove, "3153 42000 Cannot remove root")?;
                if name != "JSON_INSERT" {
                    v = item(&pair[1])
                }
                continue;
            };
            let Some(parent) = at(&mut v, parents) else {
                continue;
            };
            match (parent, last) {
                (Value::Object(m), Step::Key(k)) => {
                    if remove {
                        m.remove(k);
                    } else if (name != "JSON_REPLACE" || m.contains_key(k))
                        && (name != "JSON_INSERT" || !m.contains_key(k))
                    {
                        m.insert(k.clone(), item(&pair[1]));
                    }
                }
                (Value::Array(arr), Step::Index(i)) => {
                    if *i < arr.len() {
                        if remove {
                            arr.remove(*i);
                        } else if name != "JSON_INSERT" {
                            arr[*i] = item(&pair[1]);
                        }
                    } else if !remove && name != "JSON_REPLACE" {
                        arr.push(item(&pair[1]));
                    }
                }
                _ => {}
            }
        }
        return Ok(doc(v));
    }
    if a.contains(&Null) {
        return Ok(Null);
    }
    if name == "JSON_CONTAINS_PATH" {
        let Text(mode) = a[1].raw() else {
            return Err("3149 42000 Expected one or all".into());
        };
        let all = match mode.to_ascii_lowercase().as_str() {
            "one" => false,
            "all" => true,
            _ => return Err("3149 42000 Expected one or all".into()),
        };
        for arg in &a[2..] {
            let exists = !extract(&v, &path(arg)?).is_empty();
            if exists != all {
                return Ok(Num(exists as i64));
            }
        }
        return Ok(Num(all as i64));
    }
    if name == "JSON_OVERLAPS" {
        let other = parse(&a[1])?;
        let shared = match (&v, &other) {
            (Value::Array(left), Value::Array(right)) => {
                left.iter().any(|x| right.contains(x))
            }
            (Value::Array(items), scalar) | (scalar, Value::Array(items)) => items.contains(scalar),
            (Value::Object(left), Value::Object(right)) => {
                left.iter().any(|(k, x)| right.get(k) == Some(x))
            }
            _ => v == other,
        };
        return Ok(Num(shared as i64));
    }
    if name == "JSON_EXTRACT" {
        let mut out = vec![];
        let mut multi = a.len() != 2;
        for c in &a[1..] {
            let steps = path(c)?;
            multi |= steps
                .iter()
                .any(|s| matches!(s, Step::AnyIndex | Step::AnyKey));
            out.extend(extract(&v, &steps).into_iter().cloned());
        }
        return Ok(if out.is_empty() {
            Null
        } else if !multi {
            doc(out.remove(0))
        } else {
            doc(Value::Array(out))
        });
    }
    if let Some(c) = a.get(if name == "JSON_CONTAINS" { 2 } else { 1 }) {
        let Some(x) = at(&mut v, &path(c)?) else {
            return Ok(Null);
        };
        v = x.clone();
    }
    Ok(match name {
        "JSON_CONTAINS" => Num(contains(&v, &parse(&a[1])?) as i64),
        "JSON_KEYS" => {
            if let Some(m) = v.as_object() {
                let mut keys: Vec<_> = m.keys().collect();
                keys.sort_by_key(|k| k.len());
                doc(json!(keys))
            } else {
                Null
            }
        }
        "JSON_LENGTH" => Num(match v {
            Value::Object(m) => m.len(),
            Value::Array(a) => a.len(),
            _ => 1,
        } as i64),
        "JSON_DEPTH" => Num(depth(&v) as i64),
        "JSON_TYPE" => Text(
            match v {
                Value::Object(_) => "OBJECT",
                Value::Array(_) => "ARRAY",
                Value::Bool(_) => "BOOLEAN",
                Value::Null => "NULL",
                Value::String(_) => "STRING",
                Value::Number(n) if n.is_f64() => "DOUBLE",
                _ => "INTEGER",
            }
            .into(),
        ),
        _ => return Err("unsupported JSON function".into()),
    })
}

fn extract<'a>(root: &'a Value, steps: &[Step]) -> Vec<&'a Value> {
    let mut values = vec![root];
    for step in steps {
        let mut next = vec![];
        for value in values {
            match step {
                Step::AnyIndex => {
                    if let Some(items) = value.as_array() {
                        next.extend(items)
                    } else {
                        next.push(value)
                    }
                }
                Step::AnyKey => {
                    if let Some(obj) = value.as_object() {
                        let mut keys = obj.keys().collect::<Vec<_>>();
                        keys.sort_by_key(|k| k.len());
                        for key in keys {
                            next.push(&obj[key]);
                        }
                    }
                }
                Step::Index(i) => next.extend(value.get(*i)),
                Step::Key(k) => next.extend(value.get(k)),
            }
        }
        values = next;
    }
    values
}
fn literal_path(l: &Literal) -> Result<Vec<Step>> {
    let Literal::SingleQuotedString(p) = l else {
        return Err(PATH.into());
    };
    path(&Text(p.clone()))
}
pub(super) fn json_table(source: Cell, root: &Literal, cols: &[JsonTableColumn]) -> Result<Table> {
    let doc = parse(&source)?;
    let mut names = vec![];
    for c in cols {
        names.push(match c {
            JsonTableColumn::Named(n) => n.name.value.as_str(),
            JsonTableColumn::ForOrdinality(n) => n.value.as_str(),
            _ => return Err("nested JSON_TABLE columns unsupported".into()),
        });
    }
    let mut rows = vec![];
    for (i, entry) in extract(&doc, &literal_path(root)?).into_iter().enumerate() {
        let mut row = vec![];
        for col in cols {
            let JsonTableColumn::Named(n) = col else {
                row.push(Num(i as i64 + 1));
                continue;
            };
            require(
                n.on_empty.is_none() && n.on_error.is_none(),
                "unsupported JSON_TABLE handling",
            )?;
            let vals = extract(entry, &literal_path(&n.path)?);
            row.push(if n.exists {
                Num((!vals.is_empty()) as i64)
            } else if let Some(value) = vals.first().filter(|v| !v.is_null()) {
                let text = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_string);
                match &n.r#type {
                    t if numbers::bounds(t).is_some() => {
                        let (min, max) = numbers::bounds(t).unwrap();
                        Text(text).integer(min, max).unwrap_or(Null)
                    }
                    DataType::Char(_) | DataType::Varchar(_) | DataType::Text => Text(text),
                    DataType::JSON => Document(value.to_string()),
                    _ => return Err("unsupported JSON_TABLE column".into()),
                }
            } else {
                Null
            });
        }
        rows.push(row);
    }
    Ok(Table::virtual_table(&names, rows))
}
fn merge_patch(v: &mut Value, patch: Value) {
    if let Value::Object(m) = patch {
        if !v.is_object() {
            *v = json!({})
        }
        for (k, p) in m {
            if p.is_null() {
                v.as_object_mut().unwrap().remove(&k);
            } else {
                merge_patch(&mut v[k], p)
            }
        }
    } else {
        *v = patch
    }
}
