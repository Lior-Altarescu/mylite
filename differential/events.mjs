const steps = (...sql) => sql.map(sql => ({sql}));
const once = "sweep ON SCHEDULE AT '2036-01-01 02:03:04' ON COMPLETION PRESERVE DISABLE COMMENT 'sweep job' DO DELETE FROM ev_log WHERE id=1";
const info = `SELECT EVENT_CATALOG,EVENT_SCHEMA,EVENT_NAME,TIME_ZONE,EVENT_BODY,EVENT_DEFINITION,
  EVENT_TYPE,EXECUTE_AT,INTERVAL_VALUE,INTERVAL_FIELD,STARTS,ENDS,STATUS,ON_COMPLETION,
  LAST_EXECUTED,EVENT_COMMENT,CHARACTER_SET_CLIENT,COLLATION_CONNECTION,DATABASE_COLLATION
  FROM information_schema.EVENTS WHERE EVENT_SCHEMA='ddl_test' ORDER BY EVENT_NAME`;
export const eventCases = [
  ["event scheduler off",steps("SET sql_mode=DEFAULT","SELECT @@global.event_scheduler AS scheduler","SHOW EVENTS")],
  ["one time event",steps("CREATE TABLE ev_log(id INT PRIMARY KEY)","INSERT INTO ev_log VALUES(1)",
    "CREATE EVENT "+once,info,"SHOW CREATE EVENT sweep","SHOW EVENTS","SELECT * FROM ev_log")],
  ["event already exists",steps("CREATE EVENT "+once)],
  ["event duplicate note",steps("CREATE EVENT IF NOT EXISTS "+once,"SHOW WARNINGS",info)],
  ["alter schedule and rename event",steps(
    "ALTER EVENT sweep ON SCHEDULE EVERY 2 HOUR STARTS '2036-01-01 02:03:04' ENDS '2036-01-02 02:03:04' RENAME TO sweep2 ENABLE",
    info,"SHOW CREATE EVENT sweep2","SHOW EVENTS FROM ddl_test LIKE 'swe%'","SHOW EVENTS LIKE 'other%'")],
  ["alter body and completion",steps(
    "ALTER EVENT sweep2 ON COMPLETION NOT PRESERVE DISABLE COMMENT 'new job' DO UPDATE ev_log SET id=id+1",info)],
  ["missing event after rename",steps("SHOW CREATE EVENT sweep")],
  ["missing alter event",steps("ALTER EVENT sweep ENABLE")],
  ["drop existing event",steps("DROP EVENT sweep2",info)],
  ["drop nonexistent event",steps("DROP EVENT sweep2")],
  ["missing event note",steps("DROP EVENT IF EXISTS sweep2","SHOW WARNINGS")],
  ["past event dropped on creation",steps(
    "CREATE EVENT old_job ON SCHEDULE AT '2020-01-01 00:00:00' DO DELETE FROM ev_log","SHOW WARNINGS",info)],
  ["invalid event interval",steps("CREATE EVENT bad_interval ON SCHEDULE EVERY 0 SECOND DO SELECT 1")],
  ["invalid event end",steps("CREATE EVENT bad_end ON SCHEDULE EVERY 1 DAY STARTS '2036-01-02' ENDS '2036-01-01' DO SELECT 1")],
  ["past preserved event automatically disabled",steps(
    "CREATE EVENT paused_job ON SCHEDULE AT '2020-01-01' ON COMPLETION PRESERVE DO SELECT 1",
    "SHOW WARNINGS","SHOW CREATE EVENT paused_job",info,"DROP EVENT paused_job")],
  ["event catalog decodes quotes and show create preserves them",steps(
    "CREATE EVENT quoted_job ON SCHEDULE AT '2036-01-01' DO SELECT 'can''t'",info,"SHOW CREATE EVENT quoted_job","DROP EVENT quoted_job")],
  ["event schema lifecycle",steps("CREATE DATABASE ev_schema",
    "CREATE EVENT ev_schema.sweep ON SCHEDULE AT '2036-01-01 02:03:04' DISABLE DO SELECT 1",
    "SELECT EVENT_SCHEMA,EVENT_NAME FROM information_schema.EVENTS WHERE EVENT_SCHEMA='ev_schema'",
    "DROP DATABASE ev_schema","SELECT COUNT(*) AS n FROM information_schema.EVENTS WHERE EVENT_SCHEMA='ev_schema'",
    "DROP TABLE ev_log")]
];
export const eventErrors = [
  ["event already exists",1537],["missing event after rename",1539],["missing alter event",1539],
  ["drop nonexistent event",1539],["invalid event interval",1542],["invalid event end",1543]
];

eventCases.push(
  ["scheduler session write rejected",steps("SET SESSION event_scheduler=ON")],
  ["scheduler session read rejected",steps("SELECT @@session.event_scheduler")],
  ["scheduler disabled value rejected",steps("SET GLOBAL event_scheduler=DISABLED")],
  ["scheduler global settings",steps("SET GLOBAL event_scheduler=1",
    "SELECT @@global.event_scheduler AS setting","SHOW VARIABLES LIKE 'event_scheduler'",
    "SET @@GLOBAL.event_scheduler=OFF","SHOW GLOBAL VARIABLES LIKE 'event_scheduler'")]
);

eventCases.push(
  ["compound event intervals across seven units", steps(
    "CREATE EVENT recur_day_second ON SCHEDULE EVERY '1 02:03:04' DAY_SECOND STARTS '2036-01-01' DISABLE DO SELECT 1",
    "CREATE EVENT recur_day_minute ON SCHEDULE EVERY '1 02:03' DAY_MINUTE STARTS '2036-01-01' DISABLE DO SELECT 1",
    "CREATE EVENT recur_day_hour ON SCHEDULE EVERY '1 02' DAY_HOUR STARTS '2036-01-01' DISABLE DO SELECT 1",
    "CREATE EVENT recur_hour_second ON SCHEDULE EVERY '2:03:04' HOUR_SECOND STARTS '2036-01-01' DISABLE DO SELECT 1",
    "CREATE EVENT recur_hour_minute ON SCHEDULE EVERY '2:03' HOUR_MINUTE STARTS '2036-01-01' DISABLE DO SELECT 1",
    "CREATE EVENT recur_minute_second ON SCHEDULE EVERY '3:04' MINUTE_SECOND STARTS '2036-01-01' DISABLE DO SELECT 1",
    "CREATE EVENT recur_year_month ON SCHEDULE EVERY '1-2' YEAR_MONTH STARTS '2036-01-01' DISABLE DO SELECT 1",
    info,
    ...["day_second", "day_minute", "day_hour", "hour_second", "hour_minute", "minute_second", "year_month"]
      .map(name => "SHOW CREATE EVENT recur_" + name),
    ...["day_second", "day_minute", "day_hour", "hour_second", "hour_minute", "minute_second", "year_month"]
      .map(name => "DROP EVENT recur_" + name))],
  ["zero recurring interval", steps("CREATE EVENT recur_zero ON SCHEDULE EVERY 0 SECOND STARTS '2036-01-01' DISABLE DO SELECT 1")],
  ["negative recurring interval", steps("CREATE EVENT recur_negative ON SCHEDULE EVERY -1 DAY STARTS '2036-01-01' DISABLE DO SELECT 1")],
  ["fractional subsecond recurring interval", steps("CREATE EVENT recur_fraction ON SCHEDULE EVERY 0.5 SECOND STARTS '2036-01-01' DISABLE DO SELECT 1")],
  ["decimal recurring hours round", steps(
    "CREATE EVENT recur_decimal ON SCHEDULE EVERY 1.5 HOUR STARTS '2036-01-01' DISABLE DO SELECT 1",
    "CREATE EVENT recur_seconds ON SCHEDULE EVERY 1.5 SECOND STARTS '2036-01-01' DISABLE DO SELECT 1",
    info, "SHOW CREATE EVENT recur_decimal", "DROP EVENT recur_decimal", "DROP EVENT recur_seconds")],
  ["quoted decimal recurrence warning", steps(
    "CREATE EVENT recur_quoted ON SCHEDULE EVERY '2.5' DAY STARTS '2036-01-01' DISABLE DO SELECT 1",
    "SHOW WARNINGS", info, "SHOW CREATE EVENT recur_quoted", "DROP EVENT recur_quoted")],
  ["unsupported microsecond recurrence", steps("CREATE EVENT recur_micro ON SCHEDULE EVERY 1 MICROSECOND DISABLE DO SELECT 1")],
  ["normalized recurrence short forms", steps(
    "CREATE EVENT recur_short ON SCHEDULE EVERY '1:90' HOUR_MINUTE STARTS '2036-01-01' DISABLE DO SELECT 1",
    "CREATE EVENT recur_short_two ON SCHEDULE EVERY '1-12' YEAR_MONTH STARTS '2036-01-01' DISABLE DO SELECT 1",
    "CREATE EVENT recur_short_three ON SCHEDULE EVERY '10:05' DAY_SECOND STARTS '2036-01-01' DISABLE DO SELECT 1",
    info,
    "SHOW CREATE EVENT recur_short", "SHOW CREATE EVENT recur_short_two", "SHOW CREATE EVENT recur_short_three",
    "DROP EVENT recur_short", "DROP EVENT recur_short_two", "DROP EVENT recur_short_three")]
);
eventErrors.push(
  ["unsupported microsecond recurrence", 1235],
  ["zero recurring interval", 1542],
  ["negative recurring interval", 1542],
  ["fractional subsecond recurring interval", 1542]
);

for (const [name, expression] of [
  ["accepted one billion seconds", "1000000000 SECOND"],
  ["normalized dotted hour minute", "'1.2' HOUR_MINUTE"],
  ["normalized spaced day second", "'1  02:03:04' DAY_SECOND"],
  ["normalized textual separator", "'2abc5' HOUR_MINUTE"],
  ["maximum compound day hour", "'1000000000' DAY_HOUR"],
  ["accepted maximum tested week", "142857142 WEEK"],
  ["accepted large quarter", "333333333 QUARTER"],
  ["accepted one billion years", "1000000000 YEAR"],
  ["accepted large hour minute", "'600000:00' HOUR_MINUTE"],
  ["accepted large day hour", "'25000 00' DAY_HOUR"],
  ["accepted large day minute", "'1000000000' DAY_MINUTE"],
  ["accepted large year month", "'1000000000' YEAR_MONTH"],
]) {
  const event = "recur_limit_ok";
  eventCases.push([name, steps(
    `CREATE EVENT ${event} ON SCHEDULE EVERY ${expression} STARTS '2036-01-01' DISABLE DO SELECT 1`,
    info, `SHOW CREATE EVENT ${event}`, `DROP EVENT ${event}`)]);
}

for (const [name, expression, code] of [
  ["extra hour second component", "'1:2:3:4' HOUR_SECOND", 1525],
  ["extra day hour component", "'1:2:3' DAY_HOUR", 1525],
  ["missing compound digits", "'junk' HOUR_MINUTE", 1542],
  ["null amount", "NULL HOUR", 1525],
  ["invalid seconds", "'nonsense' SECOND", 1542],
  ["unsupported day microsecond", "'1 02:03:04' DAY_MICROSECOND", 1235],
  ["unsupported minute microsecond", "'1:02' MINUTE_MICROSECOND", 1235],
  ["week conversion overflow", "613566756 WEEK", 1525],
  ["quarter conversion overflow", "1431655765 QUARTER", 1525],
  ["day hour boundary overflow", "'1000000001' DAY_HOUR", 1542],
  ["year month boundary overflow", "'1000000001' YEAR_MONTH", 1542],
  ["seconds boundary overflow", "1000000001 SECOND", 1542],
  ["week boundary overflow", "142857143 WEEK", 1542],
  ["quarter boundary overflow", "333333334 QUARTER", 1542],
  ["year boundary overflow", "1000000001 YEAR", 1542],
  ["compound day second overflow", "'25000 00:00:00' DAY_SECOND", 1542],
  ["large day boundary overflow", "4294967296 DAY", 1542],
  ["large second boundary overflow", "4294967296 SECOND", 1542],
]) {
  const nameInSuite = "recurrence " + name;
  eventCases.push([nameInSuite, steps(
    `CREATE EVENT recur_limit_bad ON SCHEDULE EVERY ${expression} STARTS '2036-01-01' DISABLE DO SELECT 1`)]);
  eventErrors.push([nameInSuite, code]);
}
eventErrors.push(["scheduler session write rejected",1229],["scheduler session read rejected",1238],
  ["scheduler disabled value rejected",1231]);

const block = "ON SCHEDULE AT '2036-01-01 02:03:04' DISABLE DO";
eventCases.push(
  ["empty compound event",steps(`CREATE EVENT ev_block ${block} BEGIN END`,
    "SHOW CREATE EVENT ev_block",info)],
  ["alter compound event with nested block",steps(
    `ALTER EVENT ev_block DO BEGIN
      DECLARE n INT DEFAULT 0;
      WHILE n<2 DO
        BEGIN SET n=n+1; END;
      END WHILE;
      IF n=2 THEN SELECT 'inner;value'; END IF;
    END`,"SHOW CREATE EVENT ev_block",info,"DROP EVENT ev_block")],
  ["event missing terminating semicolon",steps(`CREATE EVENT ev_bad ${block} BEGIN SELECT 1 END`)],
  ["duplicate event local",steps(`CREATE EVENT ev_bad ${block} BEGIN DECLARE a INT; DECLARE a INT; END`)],
  ["event handler order",steps(`CREATE EVENT ev_bad ${block} BEGIN
    DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN END;
    DECLARE a INT;
  END`)]
);
eventErrors.push(["event missing terminating semicolon",1064],["duplicate event local",1331],
  ["event handler order",1337]);

const expiredRange = "EVERY 1 DAY STARTS '2019-01-01' ENDS '2020-01-01'";
eventCases.push(
  ["expired recurring schedule is discarded", steps(
    "CREATE EVENT expired_daily ON SCHEDULE " + expiredRange + " DO SELECT 1", "SHOW WARNINGS", info)],
  ["expired recurring schedule is preserved disabled", steps(
    "CREATE EVENT expired_daily ON SCHEDULE " + expiredRange + " ON COMPLETION PRESERVE DO SELECT 1",
    "SHOW WARNINGS", info, "DROP EVENT expired_daily")],
  ["disabled past event has no redundant note", steps(
    "CREATE EVENT expired_daily ON SCHEDULE AT '2020-01-01' ON COMPLETION PRESERVE DISABLE DO SELECT 1",
    "SHOW WARNINGS", info, "DROP EVENT expired_daily")],
  ["reschedule fixture", steps("CREATE EVENT move_timer ON SCHEDULE AT '2036-01-01' DO SELECT 1")],
  ["past reschedule rejected", steps("ALTER EVENT move_timer ON SCHEDULE AT '2020-01-01' RENAME TO lost_timer")],
  ["failed reschedule leaves original intact", steps(info, "SHOW CREATE EVENT move_timer")],
  ["past reschedule preserves event disabled", steps(
    "ALTER EVENT move_timer ON SCHEDULE AT '2020-01-01' ON COMPLETION PRESERVE", "SHOW WARNINGS", info)],
  ["enable without rescheduling", steps("ALTER EVENT move_timer ENABLE", "SHOW WARNINGS", info)],
  ["expired range rejects nonpreserving alter", steps(
    "ALTER EVENT move_timer ON SCHEDULE " + expiredRange + " ON COMPLETION NOT PRESERVE")],
  ["expired range alter inherits preserve", steps(
    "ALTER EVENT move_timer ON SCHEDULE " + expiredRange + " ENABLE", "SHOW WARNINGS", info,
    "DROP EVENT move_timer")]
);
eventErrors.push(["past reschedule rejected", 1589], ["expired range rejects nonpreserving alter", 1589]);

eventCases.push(
  ["literal event offsets and calendar arithmetic", steps(
    "CREATE EVENT offset_plus ON SCHEDULE AT '2036-01-01 00:00:00' + INTERVAL 2 DAY + INTERVAL 3 HOUR DISABLE DO SELECT 1",
    "CREATE EVENT offset_minus ON SCHEDULE AT '2036-01-10 12:00:00' - INTERVAL 2 DAY - INTERVAL 3 HOUR DISABLE DO SELECT 1",
    "CREATE EVENT offset_month ON SCHEDULE AT '2036-01-31 08:00:00' + INTERVAL 1 MONTH DISABLE DO SELECT 1",
    "CREATE EVENT offset_chain ON SCHEDULE AT '2036-03-31 08:00:00' - INTERVAL 1 MONTH + INTERVAL 2 DAY DISABLE DO SELECT 1",
    info,
    "SHOW CREATE EVENT offset_plus",
    "SHOW CREATE EVENT offset_minus",
    "SHOW CREATE EVENT offset_month",
    "SHOW CREATE EVENT offset_chain",
    "DROP EVENT offset_plus",
    "DROP EVENT offset_minus",
    "DROP EVENT offset_month",
    "DROP EVENT offset_chain")],
  ["event starts and ends arithmetic", steps(
    "CREATE EVENT offset_range ON SCHEDULE EVERY 2 DAY STARTS '2036-01-31 08:00:00' + INTERVAL 1 MONTH ENDS '2036-03-31 08:00:00' - INTERVAL 1 DAY DISABLE DO SELECT 1",
    info,
    "SHOW CREATE EVENT offset_range",
    "DROP EVENT offset_range")]
);

for (const [label, expression] of [
  ["decimal hour", "'2036-01-01' + INTERVAL 1.5 HOUR"],
  ["negative decimal seconds", "'2036-01-01' - INTERVAL 1.5 SECOND"],
  ["quoted decimal hour", "'2036-01-01' + INTERVAL '1.5' HOUR"],
  ["decimal month", "'2036-01-01' + INTERVAL 1.5 MONTH"],
  ["day and second", "'2036-01-01' + INTERVAL '1 02:30:04' DAY_SECOND"],
  ["day and minute", "'2036-01-01' + INTERVAL '1 02:30' DAY_MINUTE"],
  ["day and hour", "'2036-01-01' + INTERVAL '2 03' DAY_HOUR"],
  ["hour and minute", "'2036-01-01' + INTERVAL '2:30' HOUR_MINUTE"],
  ["hour and second", "'2036-01-01' + INTERVAL '2:30:04' HOUR_SECOND"],
  ["minute and second", "'2036-01-01' + INTERVAL '30:04' MINUTE_SECOND"],
  ["year and month", "'2036-01-01' + INTERVAL '1-2' YEAR_MONTH"],
  ["nested functions", "DATE_SUB(DATE_ADD('2036-01-31', INTERVAL 1 MONTH), INTERVAL 1 DAY)"],
  ["signed literal", "('2036-01-31' + INTERVAL -2 DAY) + INTERVAL '3' HOUR"],
]) {
  eventCases.push(["event offset " + label, steps(
    "CREATE EVENT event_math ON SCHEDULE AT " + expression + " DISABLE DO SELECT 1",
    "SHOW WARNINGS", info, "SHOW CREATE EVENT event_math", "DROP EVENT event_math")]);
}
for (const [label, expression, code] of [
  ["null", "NULL", 1525],
  ["overflow", "'2036-01-01' + INTERVAL 9999 YEAR", 1525],
  ["out of range", "'3002-01-01'", 1525],
  ["invalid precision", "NOW(7)", 1426],
]) {
  const name = "invalid event time " + label;
  eventCases.push([name, steps("CREATE EVENT event_invalid ON SCHEDULE AT " + expression + " DISABLE DO SELECT 1")]);
  eventErrors.push([name, code]);
}
