use super::*;

pub(crate) const COLUMNS: &[&str] = &[
    "EVENT_CATALOG",
    "EVENT_SCHEMA",
    "EVENT_NAME",
    "DEFINER",
    "TIME_ZONE",
    "EVENT_BODY",
    "EVENT_DEFINITION",
    "EVENT_TYPE",
    "EXECUTE_AT",
    "INTERVAL_VALUE",
    "INTERVAL_FIELD",
    "SQL_MODE",
    "STARTS",
    "ENDS",
    "STATUS",
    "ON_COMPLETION",
    "CREATED",
    "LAST_ALTERED",
    "LAST_EXECUTED",
    "EVENT_COMMENT",
    "ORIGINATOR",
    "CHARACTER_SET_CLIENT",
    "COLLATION_CONNECTION",
    "DATABASE_COLLATION",
];
const SHOW: &[&str] = &[
    "Db",
    "Name",
    "Definer",
    "Time zone",
    "Type",
    "Execute at",
    "Interval value",
    "Interval field",
    "Starts",
    "Ends",
    "Status",
    "Originator",
    "character_set_client",
    "collation_connection",
    "Database Collation",
];
const CREATE: &[&str] = &[
    "Event",
    "sql_mode",
    "time_zone",
    "Create Event",
    "character_set_client",
    "collation_connection",
    "Database Collation",
];

impl Event {
    fn row(&self, db: &str, name: &str, collation: String) -> Row {
        let (kind, at, amount, unit, start, end) = match &self.schedule {
            Schedule::Once(at) => ("ONE TIME", Text(at.clone()), Null, Null, Null, Null),
            Schedule::Every {
                amount,
                unit,
                start,
                end,
            } => (
                "RECURRING",
                Null,
                Text(compound::display(*amount, unit)),
                Text(unit.clone()),
                start.clone().map_or(Null, Text),
                end.clone().map_or(Null, Text),
            ),
        };
        vec![
            Text("def".into()),
            Text(db.into()),
            Text(name.into()),
            Text(format!("{}@{}", self.owner.0, self.owner.1)),
            Text(self.zone.clone()),
            Text("SQL".into()),
            Text(self.body.definition.clone()),
            Text(kind.into()),
            at,
            amount,
            unit,
            Text(self.mode.clone()),
            start,
            end,
            Text(if self.enabled { "ENABLED" } else { "DISABLED" }.into()),
            Text(
                if self.preserve {
                    "PRESERVE"
                } else {
                    "NOT PRESERVE"
                }
                .into(),
            ),
            Text(self.created.clone()),
            Text(self.altered.clone()),
            self.last.clone().map_or(Null, Text),
            Text(self.comment.clone()),
            Num(self.originator),
            Text("utf8mb4".into()),
            Text(self.collation.into()),
            Text(collation),
        ]
    }
    pub(super) fn schedule_sql(&self) -> String {
        match &self.schedule {
            Schedule::Once(at) => format!("AT '{at}'"),
            Schedule::Every {
                amount,
                unit,
                start,
                end,
            } => {
                let mut s = format!("EVERY {} {unit}", compound::display(*amount, unit));
                if let Some(t) = start {
                    s.push_str(&format!(" STARTS '{t}'"));
                }
                if let Some(t) = end {
                    s.push_str(&format!(" ENDS '{t}'"));
                }
                s
            }
        }
    }
    fn ddl(&self, name: &str) -> String {
        let id = |s: &str| format!("`{}`", s.replace('`', "``"));
        let schedule = self.schedule_sql();
        let completion = if self.preserve {
            "PRESERVE"
        } else {
            "NOT PRESERVE"
        };
        let status = if self.enabled { "ENABLE" } else { "DISABLE" };
        let comment = if self.comment.is_empty() {
            String::new()
        } else {
            format!(" COMMENT '{}'", self.comment.replace('\'', "''"))
        };
        format!(
            "CREATE DEFINER={}@{} EVENT {} ON SCHEDULE {schedule} ON COMPLETION {completion} {status}{comment} DO {}",
            id(&self.owner.0),
            id(&self.owner.1),
            id(name),
            self.body.sql
        )
    }
}
fn output(columns: &[&str], rows: Vec<Row>, arrays: bool) -> Value {
    let rows: Vec<_> = rows
        .into_iter()
        .map(|row| {
            if arrays {
                Value::Array(row.iter().map(Cell::json).collect())
            } else {
                Value::Object(
                    columns
                        .iter()
                        .zip(row)
                        .map(|(key, c)| (key.to_string(), c.json()))
                        .collect(),
                )
            }
        })
        .collect();
    json!({"columns":columns,"rows":rows})
}
impl Database {
    pub(crate) fn event_rows(&self) -> Vec<Row> {
        self.events
            .iter()
            .filter_map(|(key, e)| {
                let (db, name) = schema::parts(key);
                self.server
                    .can_event(db)
                    .then(|| e.row(db, name, self.schema_defaults(db).1))
            })
            .collect()
    }
    pub(crate) fn show_events(&self, mut tail: &[Token], arrays: bool) -> Result<Value> {
        let create = consume(&mut tail, "CREATE");
        take(&mut tail)?;
        let (db, event) = if create {
            let (db, event) = name(&mut tail)?;
            (db, Some(event))
        } else if consume(&mut tail, "FROM") || consume(&mut tail, "IN") {
            (Some(ident(take(&mut tail)?)?), None)
        } else {
            (None, None)
        };
        let pattern = (!create && consume(&mut tail, "LIKE"))
            .then(|| literal(&mut tail))
            .transpose()?;
        require(tail.is_empty(), BAD)?;
        let db = db.as_deref().unwrap_or(self.schema());
        require(!db.is_empty(), "1046 3D000 No database selected")?;
        require(
            self.server.can_event(db),
            "1044 42000 Access denied for database",
        )?;
        if let Some(n) = event {
            let e = self
                .events
                .get(&schema::key(db, &n))
                .ok_or_else(|| unknown(&n))?;
            return Ok(output(
                CREATE,
                vec![vec![
                    Text(n.clone()),
                    Text(e.mode.clone()),
                    Text(e.zone.clone()),
                    Text(e.ddl(&n)),
                    Text("utf8mb4".into()),
                    Text(e.collation.into()),
                    Text(self.schema_defaults(db).1),
                ]],
                arrays,
            ));
        }
        let mut rows = vec![];
        for (key, e) in self.events.iter() {
            let (d, n) = schema::parts(key);
            if d != db {
                continue;
            }
            if let Some(p) = &pattern {
                if collation::like(Text(n.into()), Text(p.clone()), false, None)? == Num(0) {
                    continue;
                }
            }
            let row = e.row(d, n, self.schema_defaults(d).1);
            rows.push(
                [1, 2, 3, 4, 7, 8, 9, 10, 12, 13, 14, 20, 21, 22, 23]
                    .map(|i| row[i].clone())
                    .to_vec(),
            );
        }
        Ok(output(SHOW, rows, arrays))
    }
}
