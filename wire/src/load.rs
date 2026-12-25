use super::*;
use sqlparser::{
    ast::{Assignment, AssignmentTarget},
    dialect::MySqlDialect,
    parser::Parser,
    tokenizer::{Token, Tokenizer},
};

pub const CLIENT_LOCAL_FILES: u32 = 128;
pub const DISABLED:&str="3948 42000 Loading local data is disabled; this must be enabled on both the client and server sides";
const SYNTAX: &str = "1064 42000 Unsupported LOAD DATA LOCAL INFILE syntax";
const LIMIT: usize = 16 * 1024 * 1024;

struct Tokens(std::collections::VecDeque<Token>);
impl Tokens {
    fn word(&mut self, keyword: &str) -> bool {
        if matches!(self.0.front(),Some(Token::Word(w)) if w.quote_style.is_none()&&w.value.eq_ignore_ascii_case(keyword))
        {
            self.0.pop_front();
            true
        } else {
            false
        }
    }
    fn expect(&mut self, keyword: &str) -> Result<()> {
        if self.word(keyword) {
            Ok(())
        } else {
            Err(SYNTAX.into())
        }
    }
    fn eat(&mut self, token: Token) -> bool {
        if self.0.front() == Some(&token) {
            self.0.pop_front();
            true
        } else {
            false
        }
    }
    fn ident(&mut self) -> Result<String> {
        let Some(Token::Word(w)) = self.0.pop_front() else {
            return Err(SYNTAX.into());
        };
        if w.value.is_empty()
            || !w
                .value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$'))
        {
            return Err(SYNTAX.into());
        }
        Ok(format!("`{}`", w.value))
    }
    fn literal(&mut self) -> Result<String> {
        match self.0.pop_front() {
            Some(Token::SingleQuotedString(s) | Token::DoubleQuotedString(s)) => Ok(s),
            _ => Err(SYNTAX.into()),
        }
    }
    fn byte(&mut self) -> Result<Option<u8>> {
        self.expect("BY")?;
        match self.literal()?.as_bytes() {
            [] => Ok(None),
            [b] => Ok(Some(*b)),
            _ => Err(SYNTAX.into()),
        }
    }
}
pub struct Plan {
    pub label: String,
    prefix: String,
    inputs: Vec<String>,
    assignments: Vec<Assignment>,
    field: u8,
    quote: Option<u8>,
    escape: Option<u8>,
    line_start: Vec<u8>,
    line: Vec<u8>,
    skip: usize,
    width: usize,
}
impl Plan {
    pub fn parse(sql: &str) -> Result<Self> {
        let tokens = Tokenizer::new(&MySqlDialect {}, sql)
            .tokenize()
            .map_err(|_| SYNTAX)?;
        let mut t = Tokens(
            tokens
                .into_iter()
                .filter(|x| !matches!(x, Token::Whitespace(_)))
                .collect(),
        );
        for word in ["LOAD", "DATA", "LOCAL", "INFILE"] {
            t.expect(word)?
        }
        let label = t.literal()?;
        // Only fixture labels are accepted. Neither endpoint in the test harness
        // needs to open a filesystem path.
        if label.is_empty()
            || label.len() > 255
            || label.starts_with('.')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        {
            return Err("2068 HY000 Expected a local fixture name without a path".into());
        }
        // MySQL accepts the conflict policy between the file name and INTO
        // TABLE. Keep the existing IGNORE behavior as the default for this
        // importer, while allowing REPLACE to use the engine's native replace
        // semantics (including deleted-row affected counts).
        let replace = t.word("REPLACE");
        if !replace {
            t.word("IGNORE");
        }
        t.expect("INTO")?;
        t.expect("TABLE")?;
        let verb = if replace { "REPLACE" } else { "INSERT IGNORE" };
        let mut prefix = format!("{verb} INTO {}", t.ident()?);
        if t.eat(Token::Period) {
            prefix.push('.');
            prefix += &t.ident()?
        }
        let mut plan = Self {
            label,
            prefix,
            inputs: Vec::new(),
            assignments: Vec::new(),
            field: b'\t',
            quote: None,
            escape: Some(b'\\'),
            line_start: Vec::new(),
            line: vec![b'\n'],
            skip: 0,
            width: 0,
        };
        if t.word("CHARACTER") {
            t.expect("SET")?;
            if !t.word("utf8mb4") && !t.word("binary") {
                return Err(SYNTAX.into());
            }
        }
        if t.word("FIELDS") || t.word("COLUMNS") {
            if t.word("TERMINATED") {
                plan.field = t.byte()?.ok_or(SYNTAX)?
            }
            let optional = t.word("OPTIONALLY");
            if t.word("ENCLOSED") {
                plan.quote = t.byte()?
            } else if optional {
                return Err(SYNTAX.into());
            }
            if t.word("ESCAPED") {
                plan.escape = t.byte()?
            }
        }
        if t.word("LINES") {
            let starting = t.word("STARTING");
            if starting {
                t.expect("BY")?;
                plan.line_start = t.literal()?.into_bytes();
            }
            if t.word("TERMINATED") {
                t.expect("BY")?;
                plan.line = t.literal()?.into_bytes();
            } else if !starting {
                return Err(SYNTAX.into());
            }
            if plan.line.is_empty() || plan.line.len() > 16 {
                return Err(SYNTAX.into());
            }
        }
        if t.word("IGNORE") {
            let Some(Token::Number(n, _)) = t.0.pop_front() else {
                return Err(SYNTAX.into());
            };
            plan.skip = n.parse().map_err(|_| SYNTAX)?;
            if !t.word("LINES") && !t.word("ROWS") {
                return Err(SYNTAX.into());
            }
        }
        if t.eat(Token::LParen) {
            loop {
                let name = match t.0.front() {
                    Some(Token::Word(w)) if w.quote_style.is_none() && w.value.starts_with('@') => {
                        let name = w.value.to_ascii_lowercase();
                        if name.len() < 2 || name[1..].contains('@') {
                            return Err(SYNTAX.into());
                        }
                        t.0.pop_front();
                        name
                    }
                    _ => t.ident()?.trim_matches('`').to_owned(),
                };
                plan.inputs.push(name);
                if !t.eat(Token::Comma) {
                    break;
                }
            }
            if !t.eat(Token::RParen) {
                return Err(SYNTAX.into());
            }
        }
        if t.0.back() == Some(&Token::SemiColon) {
            t.0.pop_back();
        }
        if t.word("SET") {
            let mut parser = Parser::new(&MySqlDialect {}).with_tokens(t.0.into());
            plan.assignments = parser
                .parse_comma_separated(Parser::parse_assignment)
                .map_err(|_| SYNTAX)?;
            if parser.peek_token().token != Token::EOF {
                return Err(SYNTAX.into());
            }
        } else if !t.0.is_empty() {
            return Err(SYNTAX.into());
        }
        // Only identifiers contribute to the generated INSERT. Expressions
        // stay as syntax trees and file data stays in bound parameters.
        if !plan.inputs.is_empty() {
            let mut columns = plan
                .inputs
                .iter()
                .filter(|n| !n.starts_with('@'))
                .cloned()
                .collect::<Vec<_>>();
            for assignment in &plan.assignments {
                let AssignmentTarget::ColumnName(name) = &assignment.target else {
                    return Err(SYNTAX.into());
                };
                let [id] = name.0.as_slice() else {
                    return Err(SYNTAX.into());
                };
                if !columns.iter().any(|c| c.eq_ignore_ascii_case(&id.value)) {
                    columns.push(id.value.clone());
                }
            }
            if columns.is_empty() {
                return Err(SYNTAX.into());
            }
            let quoted = columns
                .iter()
                .map(|n| format!("`{}`", n.replace('`', "``")))
                .collect::<Vec<_>>();
            plan.prefix += &format!(" ({})", quoted.join(","));
        }
        Ok(plan)
    }

    pub fn validate(&mut self, db: &mut Database) -> Result<()> {
        self.width = db
            .prepare_local_load(&self.prefix, &self.inputs, &self.assignments)?
            .width();
        if self.width == 0 {
            return Err(SYNTAX.into());
        }
        Ok(())
    }

    fn decode(&self, data: &[u8]) -> Result<(Vec<Value>, Vec<usize>)> {
        let mut input = data;
        let mut args = Vec::new();
        let mut widths = Vec::new();
        let mut row = 0;
        let mut budget = 65535usize;
        let marker = memchr::memmem::Finder::new(&self.line_start);
        while !input.is_empty() {
            // IGNORE consumes headers before the prefix search. A marker
            // anywhere in a line selects the data following it.
            if row >= self.skip && !self.line_start.is_empty() {
                let Some(offset) = marker.find(input) else {
                    break;
                };
                input = &input[offset + self.line_start.len()..];
                if input.is_empty() {
                    break;
                }
            }
            let mut fields = 0;
            let mut extra = false;
            loop {
                let quoted = input.first().is_some_and(|b| Some(*b) == self.quote);
                let mut enclosed = quoted;
                if quoted {
                    input = &input[1..]
                }
                let start = input;
                let mut value = Vec::new();
                while let Some((&b, rest)) = input.split_first() {
                    if !enclosed && (b == self.field || input.starts_with(&self.line)) {
                        break;
                    }
                    input = rest;
                    if enclosed && Some(b) == self.quote {
                        if input.first() == Some(&b) {
                            input = &input[1..];
                            value.push(b);
                            continue;
                        }
                        if input.is_empty()
                            || input[0] == self.field
                            || input.starts_with(&self.line)
                        {
                            enclosed = false;
                            break;
                        }
                    }
                    if Some(b) == self.escape && !input.is_empty() {
                        let escaped = input[0];
                        input = &input[1..];
                        value.push(match escaped {
                            b'0' => 0,
                            b'b' => 8,
                            b'n' => 10,
                            b'r' => 13,
                            b't' => 9,
                            b'Z' => 26,
                            _ => escaped,
                        });
                    } else {
                        value.push(b)
                    }
                }
                if enclosed {
                    return Err("1261 01000 Unterminated enclosed field".into());
                }
                fields += 1;
                if row >= self.skip && fields > self.width {
                    // A single trailing delimiter leaves no data to discard.
                    extra |= quoted || fields > self.width + 1 || input.len() != start.len();
                }
                if row >= self.skip && fields <= self.width {
                    let raw = &start[..start.len() - input.len()];
                    let null = (!quoted && self.quote.is_some() && raw == b"NULL")
                        || (!quoted
                            && raw.len() == 2
                            && Some(raw[0]) == self.escape
                            && raw[1] == b'N');
                    args.push(if null {
                        Value::Null
                    } else {
                        mylite::wire_string(&value)
                    });
                }
                if input.is_empty() {
                    break;
                }
                if input.starts_with(&self.line) {
                    input = &input[self.line.len()..];
                    break;
                }
                input = &input[1..];
            }
            if row >= self.skip {
                // Bound both the incoming field count and the expanded
                // placeholders so a short row cannot amplify a wide table.
                budget = budget
                    .checked_sub(fields.max(self.width))
                    .ok_or("1390 HY000 Too many import values")?;
                widths.push(if extra {
                    fields
                } else {
                    fields.min(self.width)
                });
                args.resize(widths.len() * self.width, Value::Null);
            }
            row += 1;
        }
        Ok((args, widths))
    }
    pub fn execute(&self, db: &mut Database, data: &[u8], more: bool) -> Result<Packets> {
        let mapping = db.prepare_local_load(&self.prefix, &self.inputs, &self.assignments)?;
        if self.width != mapping.width() {
            return Err("1412 HY000 Table definition has changed".into());
        }
        let (args, widths) = self.decode(data)?;
        let records = widths.len();
        let (affected, insert_id, warnings) = if records == 0 {
            db.replication_diagnostics(None);
            (0, 0, 0)
        } else {
            let result = mapping.execute(db, args, widths)?;
            (
                result["affectedRows"].as_u64().unwrap_or(0),
                result["insertId"].as_u64().unwrap_or(0),
                db.warning_count(),
            )
        };
        // REPLACE reports each inserted row plus each conflicting row removed.
        // MySQL's LOAD DATA info string exposes those removals separately.
        let replacing = self.prefix.starts_with("REPLACE INTO ");
        let deleted = if replacing {
            (affected as usize).saturating_sub(records)
        } else {
            0
        };
        let skipped = if replacing {
            0
        } else {
            (records as u64).saturating_sub(affected) as usize
        };
        let status = u16::from(db.in_transaction())
            | (u16::from(db.autocommit()) << 1)
            | if more { 8 } else { 0 };
        let mut packet = ok(affected, insert_id, status);
        let n = packet.len();
        packet[n - 2..].copy_from_slice(&warnings.to_le_bytes());
        packet.extend(
            format!(
                "Records: {records}  Deleted: {deleted}  Skipped: {skipped}  Warnings: {warnings}"
            )
            .as_bytes(),
        );
        Ok(vec![packet])
    }
}

// LOCAL sends a series of independent physical frames and a zero-length end marker.
pub fn receive(stream: &mut impl Read, seq: &mut u8, compressed: bool) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    loop {
        let mut header = [0; 4];
        stream.read_exact(&mut header)?;
        // The compressed transport checks the outer sequence. Its inner IDs may reset.
        if !compressed && header[3] != seq.wrapping_add(1) {
            return Err(io::Error::other("invalid LOCAL sequence"));
        }
        *seq = header[3];
        let size = u32::from_le_bytes([header[0], header[1], header[2], 0]) as usize;
        if size == 0 {
            return Ok(data);
        }
        if size > LIMIT - data.len() {
            return Err(io::Error::other("LOCAL upload exceeds 16 MiB"));
        }
        let start = data.len();
        data.resize(start + size, 0);
        stream.read_exact(&mut data[start..])?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_has_a_separate_terminator_and_wrapping_sequence() {
        let mut input = &[1, 0, 0, 255, 3, 2, 0, 0, 0, 0, 255, 0, 0, 0, 1, 9][..];
        let mut seq = 254;
        assert_eq!(receive(&mut input, &mut seq, false).unwrap(), [3, 0, 255]);
        assert_eq!(input, &[9]);
        assert_eq!(seq, 1);
        assert!(receive(&mut &[0, 0, 0, 9][..], &mut seq, false).is_err());
    }

    #[test]
    fn csv_quoting_line_endings_and_nulls() {
        let mut plan=Plan::parse(r#"LOAD DATA LOCAL INFILE 'a.csv' INTO TABLE t FIELDS TERMINATED BY ',' ENCLOSED BY '"' LINES TERMINATED BY '\r\n' IGNORE 1 LINES"#).unwrap();
        plan.width = 2;
        let (fields, widths) = plan
            .decode(b"first,second\r\nNULL,\"NULL\"\r\n\"a\r\nb\",\"ok\"\"!\"")
            .unwrap();
        assert_eq!(widths, [2, 2]);
        assert_eq!(
            fields,
            vec![Value::Null, json!("NULL"), json!("a\r\nb"), json!("ok\"!")]
        );
    }

    #[test]
    fn line_markers_follow_headers_and_skip_unmatched_lines() {
        let mut plan = Plan::parse("LOAD DATA LOCAL INFILE 'm.tsv' INTO TABLE t LINES STARTING BY 'row:' TERMINATED BY '\r\n' IGNORE 1 LINES").unwrap();
        plan.width = 2;
        let (values, widths) = plan
            .decode(b"row:header\r\nignored\r\n##row:1\tfirst\r\nrow:2\tlast")
            .unwrap();
        assert_eq!(widths, [2, 2]);
        assert_eq!(
            values,
            vec![json!("1"), json!("first"), json!("2"), json!("last")]
        );
    }

    #[test]
    fn uneven_rows_limit_incoming_and_padded_fields() {
        let mut plan = Plan::parse("LOAD DATA LOCAL INFILE 'items.tsv' INTO TABLE t").unwrap();
        plan.width = 2;
        let (values, widths) = plan.decode(b"1\n2\tz\t\n3\ty\textra\n").unwrap();
        assert_eq!(widths, [1, 2, 3]);
        assert_eq!(
            values,
            vec![
                json!("1"),
                Value::Null,
                json!("2"),
                json!("z"),
                json!("3"),
                json!("y")
            ]
        );
        assert!(plan
            .decode(&vec![b'\t'; 65535])
            .unwrap_err()
            .starts_with("1390"));
        plan.width = 512;
        assert!(plan
            .decode(&vec![b'\n'; 128])
            .unwrap_err()
            .starts_with("1390"));
    }

    #[test]
    fn only_local_fixture_names_are_accepted() {
        for sql in [
            "LOAD DATA INFILE 'a.tsv' INTO TABLE t",
            "LOAD DATA LOCAL INFILE '../a.tsv' INTO TABLE t",
            "LOAD DATA LOCAL INFILE 'a.tsv' INTO TABLE t SET x=1; DELETE FROM t",
            "LOAD DATA LOCAL INFILE 'a.tsv' INTO TABLE t; SELECT 1",
        ] {
            assert!(Plan::parse(sql).is_err());
        }
    }
}
