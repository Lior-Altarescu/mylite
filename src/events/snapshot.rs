use super::*;

const INVALID: &str = "Invalid event snapshot";

impl Database {
    pub(crate) fn event_snapshot(&self) -> Vec<Value> {
        self.events
            .iter()
            .map(|(key, e)| {
                json!({
                    "key":key,"schedule":e.schedule_sql(),"sql":e.body.sql,
                    "enabled":e.enabled,"preserve":e.preserve,"comment":e.comment,
                    "owner":e.owner,"created":e.created,"altered":e.altered,
                    "zone":e.zone,"mode":e.mode,"originator":e.originator,
                    "collation":e.collation,"last":e.last
                })
            })
            .collect()
    }

    pub(crate) fn restore_events(&mut self, items: &Value) -> Result<()> {
        for item in items.as_array().ok_or(INVALID)? {
            let text = |name: &str| item[name].as_str().ok_or(INVALID);
            let key = text("key")?;
            let (db, name) = schema::parts(key);
            require(
                (db == schema::DEFAULT || self.schemas.contains(db))
                    && !name.is_empty()
                    && !name.contains('\0')
                    && schema::key(db, name) == key
                    && !self.events.contains_key(key),
                INVALID,
            )?;
            // Parse, never execute. Replaying CREATE would discard overdue
            // one-time events and reset creation timestamps and ownership.
            let sql = format!(
                "CREATE EVENT saved_event ON SCHEDULE {} DO {}",
                text("schedule")?,
                text("sql")?
            );
            let mut commands = syntax::parse(&sql)?;
            require(commands.len() == 1, INVALID)?;
            let Some(Command::Program(program::Definition::Event(change), _)) = commands.pop()
            else {
                return Err(INVALID.into());
            };
            let created = text("created")?;
            let altered = text("altered")?;
            let last: Option<String> =
                serde_json::from_value(item.get("last").ok_or(INVALID)?.clone())
                    .map_err(|_| INVALID)?;
            for timestamp in [Some(created), Some(altered), last.as_deref()]
                .into_iter()
                .flatten()
            {
                temporal::datetime(timestamp)?;
            }
            let zone = text("zone")?;
            require(temporal::Zone::find(zone).is_some(), INVALID)?;
            let event = Event {
                schedule: change.schedule.ok_or(INVALID)?.resolve(created)?,
                body: change.body.ok_or(INVALID)?,
                enabled: item["enabled"].as_bool().ok_or(INVALID)?,
                preserve: item["preserve"].as_bool().ok_or(INVALID)?,
                comment: text("comment")?.into(),
                owner: serde_json::from_value(item["owner"].clone()).map_err(|_| INVALID)?,
                created: created.into(),
                altered: altered.into(),
                zone: zone.into(),
                mode: text("mode")?.into(),
                originator: item["originator"].as_i64().ok_or(INVALID)?,
                collation: collation::resolve(text("collation")?)?,
                last,
            };
            require(
                event.schedule_sql() == text("schedule")? && event.body.sql == text("sql")?,
                INVALID,
            )?;
            self.events.insert_mut(key.into(), event);
        }
        Ok(())
    }
}
