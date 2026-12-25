use super::*;
use chrono::NaiveDateTime;

impl Event {
    pub(crate) fn same_definition(&self, previous: &Event) -> bool {
        std::rc::Rc::ptr_eq(&self.body.executable, &previous.body.executable)
    }
}
impl Database {
    pub fn event_scheduler_enabled(&self) -> bool {
        matches!(self.server.variable("event_scheduler"),Some(Text(v)) if v=="ON")
    }
    // The wire loop is single threaded. Claim the occurrence before invoking
    // the body so a missing definer or failed write cannot cause a retry loop.
    pub fn run_due_event(&mut self) -> Option<Database> {
        if !self.event_scheduler_enabled()
            || self.server.variable("super_read_only") == Some(Num(1))
        {
            return None;
        }
        temporal::begin_statement(None, None, 0, self.version);
        self.run_event_at(temporal::clock())
    }
    fn run_event_at(&mut self, utc: NaiveDateTime) -> Option<Database> {
        let (schema, event) = self.claim_event(utc)?;
        let mut worker = self.session().ok()?;
        let result = (|| -> Result<()> {
            worker.server = worker.server.definer_context(&event.owner)?;
            require(
                worker.server.can_event(&schema),
                "1044 42000 Event privilege required",
            )?;
            worker.use_schema(&schema)?;
            worker.zone = Some(event.zone);
            worker.connection_collation = Some(event.collation);
            worker.relaxed = !event.mode.contains("STRICT_");
            worker.mode = Some(event.mode);
            match event.body.executable.as_ref() {
                Executable::Block(program) => program.run_event(&mut worker),
                Executable::Sql(stmt) => {
                    if matches!(stmt, Statement::Call(_)) {
                        // Preserve procedure commit boundaries even without
                        // a client to consume its result sets.
                        worker.enable_wire_columns();
                        worker.set_multi_results(true);
                    }
                    worker
                        .command(Command::Sql(stmt.clone(), Default::default()), &[], false)
                        .map(|_| ())
                }
            }
        })();
        if let Err(e) = result {
            // Keep body SQL and row values out of the server log.
            let code = e
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(1105);
            eprintln!("Event execution failed with error {code}");
        }
        Some(worker)
    }
}

pub(crate) fn claim(
    events: &mut Tree<String, Event>,
    utc: NaiveDateTime,
) -> (bool, Option<(String, Event)>) {
    let mut changed = false;
    for (key, event) in events.clone().iter() {
        if !event.enabled {
            continue;
        }
        let Some(zone) = temporal::Zone::find(&event.zone) else {
            continue;
        };
        let now = zone.local(utc);
        let Ok((due, finished)) = event.schedule.due(now, event.last.as_deref()) else {
            continue;
        };
        if !due && !finished {
            continue;
        }
        changed = true;
        let mut updated = event.clone();
        if due {
            updated.last = Some(now.format("%Y-%m-%d %H:%M:%S").to_string());
        }
        if finished && !event.preserve {
            events.remove_mut(key);
        } else {
            updated.enabled = !finished;
            events.insert_mut(key.clone(), updated);
        }
        if due {
            return (true, Some((schema::parts(key).0.into(), event.clone())));
        }
    }
    (changed, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(db: &mut Database, now: &str) -> bool {
        db.run_event_at(temporal::datetime(now).unwrap()).is_some()
    }
    #[test]
    fn monthly_runs_keep_the_original_anchor_and_do_not_repeat() {
        let mut db = Database::new();
        db.session().unwrap();
        db.exec(
            "CREATE TABLE monthly(n INT);
          CREATE EVENT cycle ON SCHEDULE EVERY 1 MONTH STARTS '2036-01-31 10:00:00'
          ENDS '2036-03-31 10:00:00' ON COMPLETION PRESERVE DO INSERT INTO monthly VALUES(1)",
            false,
        )
        .unwrap();
        assert!(!at(&mut db, "2036-01-31 09:59:59"));
        assert!(at(&mut db, "2036-01-31 10:00:00"));
        assert!(!at(&mut db, "2036-02-29 09:59:59"));
        assert!(at(&mut db, "2036-02-29 10:00:00"));
        assert!(!at(&mut db, "2036-03-29 10:00:00"));
        assert!(at(&mut db, "2036-03-31 10:00:00"));
        assert!(!at(&mut db, "2036-03-31 10:00:00"));
        assert_eq!(
            db.execute("SELECT COUNT(*) AS n FROM monthly", &[])
                .unwrap()["rows"][0]["n"],
            3
        );
        assert_eq!(
            db.execute("SHOW EVENTS", &[]).unwrap()["rows"][0]["Status"],
            "DISABLED"
        );
    }

    #[test]
    fn execution_uses_event_zone_and_closes_expired_schedules() {
        let mut db = Database::new();
        db.session().unwrap();
        db.exec("CREATE TABLE marks(n INT); SET time_zone='+02:00';
          CREATE EVENT marker ON SCHEDULE AT '2036-01-01 02:00:00' DO INSERT INTO marks VALUES(2);
          CREATE EVENT ended ON SCHEDULE EVERY 1 HOUR STARTS '2035-12-30' ENDS '2035-12-31' DO INSERT INTO marks VALUES(3);
          SET time_zone='+00:00'",false).unwrap();
        assert!(!at(&mut db, "2035-12-31 23:59:59"));
        assert!(at(&mut db, "2036-01-01 00:00:00"));
        assert!(!at(&mut db, "2036-01-01 00:00:01"));
        assert_eq!(
            db.execute("SELECT n FROM marks", &[]).unwrap()["rows"],
            json!([{"n":2}])
        );
        assert_eq!(db.execute("SHOW EVENTS", &[]).unwrap()["rows"], json!([]));
    }

    #[test]
    fn recurring_event_with_removed_definer_recovers_after_account_recreation() {
        let mut db = Database::new();
        db.session().unwrap();
        db.exec(
            "CREATE TABLE event_marks(n INT);
             CREATE USER 'event_owner'@'localhost';
             GRANT EVENT, INSERT ON ddl_test.* TO 'event_owner'@'localhost';
             CREATE DEFINER='event_owner'@'localhost' EVENT recurring
             ON SCHEDULE EVERY 1 HOUR STARTS '2036-01-01 10:00:00'
             ON COMPLETION PRESERVE DO INSERT INTO event_marks VALUES(1)",
            false,
        )
        .unwrap();

        assert!(at(&mut db, "2036-01-01 10:00:00"));
        assert_eq!(
            db.execute("SELECT COUNT(*) AS n FROM event_marks", &[])
                .unwrap()["rows"][0]["n"],
            1
        );
        db.exec("DROP USER 'event_owner'@'localhost'", false)
            .unwrap();
        assert!(at(&mut db, "2036-01-01 11:00:00"));
        assert_eq!(
            db.execute("SELECT COUNT(*) AS n FROM event_marks", &[])
                .unwrap()["rows"][0]["n"],
            1
        );

        db.exec(
            "CREATE USER 'event_owner'@'localhost';
             GRANT EVENT, INSERT ON ddl_test.* TO 'event_owner'@'localhost'",
            false,
        )
        .unwrap();
        assert!(at(&mut db, "2036-01-01 12:00:00"));
        assert_eq!(
            db.execute("SELECT COUNT(*) AS n FROM event_marks", &[])
                .unwrap()["rows"][0]["n"],
            2
        );
    }

    #[test]
    fn recurring_compound_intervals_follow_their_synthetic_anchors() {
        let mut db = Database::new();
        db.session().unwrap();
        db.exec(
            "CREATE TABLE compound_marks(name VARCHAR(20));
             CREATE EVENT ninety_min ON SCHEDULE EVERY '1:30' HOUR_MINUTE
             STARTS '2036-01-01 10:00:00' ENDS '2036-01-01 13:00:00' ON COMPLETION PRESERVE
             DO INSERT INTO compound_marks VALUES('ninety_min');
             CREATE EVENT yearspan ON SCHEDULE EVERY '1-2' YEAR_MONTH
             STARTS '2036-01-01 10:00:00' ON COMPLETION PRESERVE
             DO INSERT INTO compound_marks VALUES('yearspan')",
            false,
        )
        .unwrap();

        assert!(!at(&mut db, "2036-01-01 09:59:59"));
        assert!(at(&mut db, "2036-01-01 10:00:00"));
        assert!(at(&mut db, "2036-01-01 10:00:00")); // Both events start together.
        assert!(!at(&mut db, "2036-01-01 10:00:00"));
        assert!(!at(&mut db, "2036-01-01 11:29:59"));
        assert!(at(&mut db, "2036-01-01 11:30:00"));
        assert!(!at(&mut db, "2036-01-01 11:30:00"));
        assert!(!at(&mut db, "2036-01-01 12:59:59"));
        assert!(at(&mut db, "2036-01-01 13:00:00"));
        assert!(!at(&mut db, "2036-01-01 13:00:00"));
        assert!(!at(&mut db, "2037-03-01 09:59:59"));
        assert!(at(&mut db, "2037-03-01 10:00:00"));
        assert!(!at(&mut db, "2037-03-01 10:00:00"));
        assert_eq!(
            db.execute("SELECT name FROM compound_marks ORDER BY name", &[],)
                .unwrap()["rows"],
            json!([{"name":"ninety_min"},{"name":"ninety_min"},{"name":"ninety_min"},{"name":"yearspan"},{"name":"yearspan"}])
        );
    }

    #[test]
    fn yearly_interval_from_leap_day_uses_calendar_month_slots() {
        let mut db = Database::new();
        db.session().unwrap();
        db.exec(
            "CREATE TABLE leap_marks(n INT);
             CREATE EVENT leap_yearly ON SCHEDULE EVERY '1-0' YEAR_MONTH
             STARTS '2036-02-29 12:00:00' ON COMPLETION PRESERVE
             DO INSERT INTO leap_marks VALUES(1)",
            false,
        )
        .unwrap();

        assert!(!at(&mut db, "2036-02-28 12:00:00"));
        assert!(at(&mut db, "2036-02-29 12:00:00"));
        assert!(!at(&mut db, "2036-02-29 12:00:00"));
        assert!(!at(&mut db, "2037-02-27 12:00:00"));
        assert!(at(&mut db, "2037-02-28 12:00:00"));
        assert!(!at(&mut db, "2037-02-28 12:00:00"));
        assert!(!at(&mut db, "2038-02-27 12:00:00"));
        assert!(at(&mut db, "2038-02-28 12:00:00"));
        assert!(!at(&mut db, "2038-02-28 12:00:00"));
        assert_eq!(
            db.execute("SELECT COUNT(*) AS n FROM leap_marks", &[])
                .unwrap()["rows"][0]["n"],
            3
        );
    }

    #[test]
    fn large_valid_day_interval_does_not_overflow_or_repeat() {
        let mut db = Database::new();
        db.session().unwrap();
        db.exec(
            "CREATE TABLE long_interval_marks(n INT);
             CREATE EVENT long_interval ON SCHEDULE EVERY 100000 DAY
             STARTS '2036-01-01 00:00:00' ON COMPLETION PRESERVE
             DO INSERT INTO long_interval_marks VALUES(1)",
            false,
        )
        .unwrap();

        assert!(!at(&mut db, "2035-12-31 23:59:59"));
        assert!(at(&mut db, "2036-01-01 00:00:00"));
        assert!(!at(&mut db, "2036-01-01 00:00:00"));
        assert!(!at(&mut db, "2040-01-01 00:00:00"));
        assert!(!at(&mut db, "2100-01-01 00:00:00"));
        assert_eq!(
            db.execute("SELECT COUNT(*) AS n FROM long_interval_marks", &[])
                .unwrap()["rows"][0]["n"],
            1
        );
    }
}
