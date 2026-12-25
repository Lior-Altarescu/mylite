use mylite::Database;
use serde_json::json;

#[test]
fn autocommit_is_local_and_switching_it_on_publishes_pending_work() {
    let mut a = Database::new();
    a.exec(
        "CREATE TABLE queue(id INT PRIMARY KEY);INSERT INTO queue VALUES(1)",
        false,
    )
    .unwrap();
    let mut b = a.session().unwrap();
    a.exec("SET autocommit=0;INSERT INTO queue VALUES(2)", false)
        .unwrap();
    assert_eq!(
        b.execute("SELECT @@autocommit AS enabled", &[]).unwrap()["rows"][0]["enabled"],
        1
    );
    assert_eq!(
        b.execute("SELECT id FROM queue", &[]).unwrap()["rows"],
        json!([{"id":1}])
    );
    a.execute("SET autocommit=1", &[]).unwrap();
    assert_eq!(
        b.execute("SELECT id FROM queue ORDER BY id", &[]).unwrap()["rows"],
        json!([{"id":1},{"id":2}])
    );
    a.exec("SET autocommit=0;DELETE FROM queue", false).unwrap();
    a.reset();
    assert!(a.autocommit());
    assert_eq!(
        a.execute("SELECT COUNT(*) AS n FROM queue", &[]).unwrap()["rows"][0]["n"],
        2
    );
}

#[test]
fn locking_limit_and_skip_locked_select_different_jobs() {
    let mut a = Database::new();
    a.exec(
        "CREATE TABLE jobs(id INT PRIMARY KEY);INSERT INTO jobs VALUES(1),(2),(3)",
        false,
    )
    .unwrap();
    let mut b = a.session().unwrap();
    a.execute("BEGIN", &[]).unwrap();
    b.execute("BEGIN", &[]).unwrap();
    let q = "SELECT id FROM jobs ORDER BY id DESC LIMIT 1 FOR UPDATE SKIP LOCKED";
    assert_eq!(a.execute(q, &[]).unwrap()["rows"][0]["id"], 3);
    assert_eq!(b.execute(q, &[]).unwrap()["rows"][0]["id"], 2);
    assert!(a
        .execute("SELECT id FROM jobs WHERE id=2 FOR UPDATE NOWAIT", &[])
        .unwrap_err()
        .starts_with("3572"));
    b.execute("ROLLBACK", &[]).unwrap();
    a.execute("SELECT id FROM jobs WHERE id=2 FOR UPDATE NOWAIT", &[])
        .unwrap();
}

#[test]
fn outputs_are_session_local_and_calls_get_fresh_frames() {
    let mut a = Database::new();
    a.exec(
        "CREATE PROCEDURE adjust(INOUT amount INT, OUT prior_n INT)
 BEGIN DECLARE i INT DEFAULT 0;
 SET prior_n=amount;
 WHILE i<3 DO
 IF amount>0 THEN SET amount=amount+2; ELSE SET amount=1; END IF;
 SET i=i+1;
 END WHILE;
 END; SET @v=0;CALL adjust(@v,@prev)",
        false,
    )
    .unwrap();
    let read = "SELECT @v AS current_n,@prev AS last_n";
    assert_eq!(
        a.execute(read, &[]).unwrap()["rows"],
        json!([{"current_n":5,"last_n":0}])
    );
    a.execute("CALL adjust(@v,@prev)", &[]).unwrap();
    assert_eq!(
        a.execute(read, &[]).unwrap()["rows"],
        json!([{"current_n":11,"last_n":5}])
    );
    let mut b = a.session().unwrap();
    assert_eq!(
        b.execute(read, &[]).unwrap()["rows"],
        json!([{"current_n":null,"last_n":null}])
    );
}

#[test]
fn invalid_routines_are_rejected_and_infinite_loops_are_bounded() {
    let mut db = Database::new();
    assert!(db
        .execute("CREATE PROCEDURE bad() BEGIN IF 1 THEN SET x=1; END", &[])
        .is_err());
    db.execute(
        "CREATE PROCEDURE spin() BEGIN DECLARE x INT DEFAULT 0; WHILE 1 DO SET x=0; END WHILE; END",
        &[],
    )
    .unwrap();
    assert!(db
        .execute("CALL spin()", &[])
        .unwrap_err()
        .starts_with("1317 70100"));
    db.execute("SELECT 1", &[]).unwrap();
}

#[test]
fn elapsed_time_and_calendar_months_have_different_boundaries() {
    let mut db = Database::new();
    let rows=db.execute("SELECT TIMESTAMPADD(MONTH,1,'2024-01-31') AS next_day, TIMESTAMPDIFF(MONTH,'2024-01-31','2024-02-29') AS months_elapsed, TIMESTAMPDIFF(MICROSECOND,'2024-01-01 00:00:00.001001','2024-01-01') AS us",&[]).unwrap();
    assert_eq!(
        rows["rows"],
        json!([{"next_day":"2024-02-29","months_elapsed":0,"us":-1001}])
    );
}

#[test]
fn endless_trigger_stops_and_rolls_back_prior_rows() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE queue(id INT PRIMARY KEY);
         CREATE TABLE audit(id INT);
         CREATE TRIGGER copy_row AFTER INSERT ON queue FOR EACH ROW BEGIN
           INSERT INTO audit VALUES(NEW.id);
           spin: LOOP
             IF NEW.id=1 THEN LEAVE spin; END IF;
             ITERATE spin;
           END LOOP spin;
         END;",
        false,
    )
    .unwrap();
    let err = db
        .execute("INSERT INTO queue VALUES(1),(2)", &[])
        .unwrap_err();
    assert!(err.starts_with("1317 70100"), "{err}");
    for table in ["queue", "audit"] {
        assert_eq!(
            db.execute(&format!("SELECT * FROM {table}"), &[]).unwrap()["rows"],
            json!([])
        );
    }
    db.execute("INSERT INTO queue VALUES(1)", &[]).unwrap();
    assert_eq!(
        db.execute("SELECT * FROM audit", &[]).unwrap()["rows"],
        json!([{"id":1}])
    );
}

#[test]
fn block_exit_restores_parameters_and_skips_remaining_writes() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE history(v INT);
         CREATE PROCEDURE record_n(INOUT n INT)
         BEGIN
           record_block: BEGIN
             DECLARE n INT DEFAULT n+10;
             WHILE n>0 DO
               INSERT INTO history VALUES(n);
               LEAVE record_block;
             END WHILE;
             INSERT INTO history VALUES(0);
           END record_block;
           SET n=n+1;
         END;
         SET @n=1; CALL record_n(@n); CALL record_n(@n)",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT v FROM history ORDER BY v", &[]).unwrap()["rows"],
        json!([{"v":11},{"v":12}])
    );
    assert_eq!(
        db.execute("SELECT @n AS result", &[]).unwrap()["rows"],
        json!([{"result":3}])
    );
}

#[test]
fn iterate_discards_inner_cursor_and_handler_only() {
    let mut db = Database::new();
    db.exec(
        "CREATE PROCEDURE step_through(OUT total INT) BEGIN
           DECLARE n INT DEFAULT 0;
           DECLARE c CURSOR FOR SELECT 42;
           DECLARE CONTINUE HANDLER FOR 1644 SET total=total+1;
           OPEN c;
           iterations: WHILE n<3 DO
             BEGIN
               DECLARE c CURSOR FOR SELECT 7;
               DECLARE EXIT HANDLER FOR 1644 SET total=0;
               OPEN c;
               SET n=n+1;
               ITERATE iterations;
             END;
           END WHILE;
           FETCH c INTO total;
           SIGNAL SQLSTATE '45000';
         END;
         CALL step_through(@result)",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT @result AS n", &[]).unwrap()["rows"],
        json!([{"n":43}])
    );
}

#[test]
fn exit_handler_skips_to_end_of_declaring_scope() {
    let mut db = Database::new();
    db.exec(
        "CREATE PROCEDURE scope_test(OUT code INT) BEGIN
           BEGIN
             DECLARE EXIT HANDLER FOR SQLEXCEPTION GET DIAGNOSTICS CONDITION 1 code=MYSQL_ERRNO;
             BEGIN
               DECLARE CONTINUE HANDLER FOR 1062 SET code=0;
               SIGNAL SQLSTATE '45000';
             END;
             SET code=-1;
           END;
           SET code=code+1;
         END;
         CALL scope_test(@code)",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT @code AS n", &[]).unwrap()["rows"],
        json!([{"n":1645}])
    );
}

#[test]
fn named_signal_preserves_custom_error_after_resignal() {
    let mut db = Database::new();
    db.exec(
        "CREATE PROCEDURE reject_order() BEGIN
           DECLARE no_stock CONDITION FOR SQLSTATE '45009';
           DECLARE EXIT HANDLER FOR no_stock, 1062 RESIGNAL;
           SIGNAL no_stock SET MESSAGE_TEXT='out of stock', MYSQL_ERRNO=30009;
         END",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("CALL reject_order()", &[]).unwrap_err(),
        "30009 45009 out of stock"
    );
}

#[test]
fn numeric_condition_alias_handles_a_real_duplicate_key() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE repeated(id INT PRIMARY KEY);
         INSERT INTO repeated VALUES(1);
         CREATE PROCEDURE retry_insert(OUT result INT) BEGIN
           DECLARE duplicate_id CONDITION FOR 1062;
           DECLARE CONTINUE HANDLER FOR duplicate_id, 1048 GET DIAGNOSTICS CONDITION 1 result=MYSQL_ERRNO;
           INSERT INTO repeated VALUES(1);
         END;
         CALL retry_insert(@result)", false,
    ).unwrap();
    assert_eq!(
        db.execute("SELECT @result AS n", &[]).unwrap()["rows"],
        json!([{"n":1062}])
    );
}

#[test]
fn explicit_no_data_error_remains_an_error() {
    let mut db = Database::new();
    db.exec(
        "CREATE PROCEDURE empty_cursor() BEGIN
           DECLARE n INT;
           DECLARE c CURSOR FOR SELECT 1;
           OPEN c;
           FETCH c INTO n;
           FETCH c INTO n;
         END;
         CREATE PROCEDURE no_data() BEGIN
           SIGNAL SQLSTATE '02000' SET MYSQL_ERRNO=1329;
         END",
        false,
    )
    .unwrap();
    db.execute("CALL empty_cursor()", &[]).unwrap();
    assert_eq!(
        db.execute("CALL no_data()", &[]).unwrap_err(),
        "1329 02000 Unhandled user-defined not found condition"
    );
}

#[test]
fn warning_resignal_can_reach_outer_handler() {
    let mut db = Database::new();
    db.exec(
        "CREATE PROCEDURE collect_warning(OUT n INT) BEGIN
           DECLARE CONTINUE HANDLER FOR SQLWARNING GET DIAGNOSTICS CONDITION 1 n=MYSQL_ERRNO;
           BEGIN
             DECLARE EXIT HANDLER FOR SQLSTATE '01002' RESIGNAL;
             SIGNAL SQLSTATE '01002' SET MYSQL_ERRNO=30012;
             SET n=0;
           END;
           SET n=n+1;
         END;
         CALL collect_warning(@n)",
        false,
    )
    .unwrap();
    assert_eq!(db.warning_count(), 0);
    assert_eq!(
        db.execute("SELECT @n AS n", &[]).unwrap()["rows"],
        json!([{"n":30013}])
    );
}

#[test]
fn call_keeps_parameter_and_final_body_warnings() {
    let mut db = Database::new();
    db.exec(
        "SET sql_mode='';
         CREATE PROCEDURE report_warning(IN v TINYINT) BEGIN
           SIGNAL SQLSTATE '01000' SET MESSAGE_TEXT='discarded';
           SIGNAL SQLSTATE '01001' SET MESSAGE_TEXT='last', MYSQL_ERRNO=30012;
         END;
         CALL report_warning(256)",
        false,
    )
    .unwrap();
    let warnings = db.execute("SHOW WARNINGS", &[]).unwrap();
    assert_eq!(warnings["rows"].as_array().unwrap().len(), 2);
    assert_eq!(warnings["rows"][0]["Code"], 1264);
    assert_eq!(
        warnings["rows"][1],
        json!({"Code":30012,"Level":"Warning","Message":"last"})
    );
}

#[test]
fn handler_preserves_interrupted_cursor_and_stacked_number() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE queue_values(n INT PRIMARY KEY);
         INSERT INTO queue_values VALUES(1),(2);
         CREATE PROCEDURE handle_read(OUT total INT) BEGIN
           DECLARE CONTINUE HANDLER FOR SQLSTATE '45000' BEGIN
             DECLARE n INT DEFAULT 0;
             GET STACKED DIAGNOSTICS CONDITION 1 n=MYSQL_ERRNO;
             SET total=total+n;
           END;
           BEGIN
             DECLARE v INT;
             DECLARE c CURSOR FOR SELECT n FROM queue_values ORDER BY n;
             OPEN c;
             FETCH c INTO v;
             SET total=v;
             SIGNAL SQLSTATE '45000';
             FETCH c INTO v;
             SET total=total+v;
             CLOSE c;
           END;
         END;
         CALL handle_read(@n)",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT @n AS n", &[]).unwrap()["rows"],
        json!([{"n":1647}])
    );
}

#[test]
fn outer_exit_abandons_interrupted_handler() {
    let mut db = Database::new();
    db.exec(
        "CREATE PROCEDURE abandon_handler(OUT total INT) BEGIN
           SET total=0;
           BEGIN
             DECLARE EXIT HANDLER FOR SQLSTATE '45002' BEGIN SET total=total+1; END;
             BEGIN
               DECLARE CONTINUE HANDLER FOR SQLSTATE '45001' BEGIN
                 SIGNAL SQLSTATE '45002';
                 SET total=999;
               END;
               SIGNAL SQLSTATE '45001';
               SET total=999;
             END;
           END;
           SET total=total+2;
         END;
         CALL abandon_handler(@n)",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT @n AS n", &[]).unwrap()["rows"],
        json!([{"n":3}])
    );
}

#[test]
fn diagnostics_restore_outer_condition_after_nested_handler() {
    let mut db = Database::new();
    db.exec(
        "CREATE PROCEDURE nested_diagnostics(OUT st TEXT,OUT msg TEXT,OUT nested_n INT)
         BEGIN
           DECLARE EXIT HANDLER FOR SQLSTATE '45001' BEGIN
             DECLARE CONTINUE HANDLER FOR SQLSTATE '45002'
               GET STACKED DIAGNOSTICS CONDITION 1 nested_n=MYSQL_ERRNO;
             SIGNAL SQLSTATE '45002' SET MYSQL_ERRNO=30002;
             GET STACKED DIAGNOSTICS CONDITION 1 st=RETURNED_SQLSTATE,msg=MESSAGE_TEXT;
           END;
           SIGNAL SQLSTATE '45001' SET MESSAGE_TEXT='outer error';
         END;
         CALL nested_diagnostics(@st,@msg,@n)",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT @st AS st,@msg AS msg,@n AS n", &[])
            .unwrap()["rows"],
        json!([{"st":"45001","msg":"outer error","n":30002}])
    );
}

#[test]
fn diagnostics_invalid_condition_is_reported_without_aborting_call() {
    let mut db = Database::new();
    db.exec(
        "CREATE PROCEDURE no_condition(OUT n INT) BEGIN
           SET n=12;
           GET DIAGNOSTICS CONDITION 0 n=MYSQL_ERRNO;
         END;
         CALL no_condition(@n)",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SHOW ERRORS", &[]).unwrap()["rows"],
        json!([{"Level":"Error","Code":1758,"Message":"Invalid condition number"}])
    );
    assert_eq!(
        db.execute("SELECT @n AS n", &[]).unwrap()["rows"],
        json!([{"n":12}])
    );
}

#[test]
fn session_condition_is_preserved_until_the_next_statement() {
    let mut db = Database::new();
    let mut other = Database::new();
    assert!(db
        .execute(
            "SIGNAL SQLSTATE '45032' SET MYSQL_ERRNO=30123, MESSAGE_TEXT='late'",
            &[]
        )
        .unwrap_err()
        .starts_with("30123 45032"));
    db.exec("GET DIAGNOSTICS @n=NUMBER,@rc=ROW_COUNT;
             GET CURRENT DIAGNOSTICS CONDITION @n @code=MYSQL_ERRNO,@s=RETURNED_SQLSTATE,@msg=MESSAGE_TEXT",false).unwrap();
    assert_eq!(
        db.execute("SELECT @code AS err,@s AS st,@msg AS msg,@rc AS rc", &[])
            .unwrap()["rows"],
        json!([{"err":30123,"st":"45032","msg":"late","rc":-1}])
    );
    other.exec("GET DIAGNOSTICS @n=NUMBER", false).unwrap();
    assert_eq!(
        other.execute("SELECT @code AS err,@n AS n", &[]).unwrap()["rows"],
        json!([{"err":null,"n":0}])
    );
}

#[test]
fn signal_metadata_survives_resignal_and_is_replaced_on_next_error() {
    let mut db = Database::new();
    db.exec(
        "CREATE PROCEDURE relay_condition() BEGIN
               DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN RESIGNAL; END;
               SIGNAL SQLSTATE '45000' SET TABLE_NAME='stock', CLASS_ORIGIN='app';
             END",
        false,
    )
    .unwrap();
    for (sql, table, origin) in [
        ("CALL relay_condition()", "stock", "app"),
        ("SIGNAL SQLSTATE '45000'", "", ""),
    ] {
        assert!(db.execute(sql, &[]).unwrap_err().starts_with("1644 45000"));
        db.execute(
            "GET DIAGNOSTICS CONDITION 1 @t=TABLE_NAME,@o=CLASS_ORIGIN",
            &[],
        )
        .unwrap();
        assert_eq!(
            db.execute("SELECT @t AS t,@o AS o", &[]).unwrap()["rows"],
            json!([{"t":table,"o":origin}])
        );
    }
}

#[test]
fn trigger_handler_recovers_one_row_without_leaking_to_the_next() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE input_rows(id INT PRIMARY KEY,qty INT);
             CREATE TABLE audit_rows(id INT PRIMARY KEY,qty INT);
             INSERT INTO audit_rows VALUES(1,0);
             CREATE TRIGGER log_rows AFTER INSERT ON input_rows FOR EACH ROW BEGIN
               DECLARE code INT;
               DECLARE CONTINUE HANDLER FOR 1062 BEGIN
                 GET STACKED DIAGNOSTICS CONDITION 1 code=MYSQL_ERRNO;
                 UPDATE audit_rows SET qty=code WHERE id=NEW.id;
               END;
               INSERT INTO audit_rows VALUES(NEW.id,NEW.qty);
             END;
             INSERT INTO input_rows VALUES(1,3),(2,4)",
        false,
    )
    .unwrap();
    assert_eq!(db.warning_count(), 0);
    assert_eq!(
        db.execute("SELECT * FROM audit_rows ORDER BY id", &[])
            .unwrap()["rows"],
        json!([{"id":1,"qty":1062},{"id":2,"qty":4}])
    );
}

#[test]
fn handled_trigger_insert_keeps_only_the_successful_prefix() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE incoming(id INT);
             CREATE TABLE history(id INT PRIMARY KEY);
             INSERT INTO history VALUES(1);
             CREATE TRIGGER capture AFTER INSERT ON incoming FOR EACH ROW BEGIN
               DECLARE CONTINUE HANDLER FOR 1062 INSERT INTO history VALUES(99);
               INSERT INTO history VALUES(NEW.id+10),(NEW.id),(NEW.id+20);
             END;
             INSERT INTO incoming VALUES(1)",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT id FROM history ORDER BY id", &[])
            .unwrap()["rows"],
        json!([{"id":1},{"id":11},{"id":99}])
    );
}

#[test]
fn event_catalog_is_shared_and_show_preserves_pending_writes() {
    let mut db = Database::new();
    db.execute("CREATE TABLE jobs(id INT)", &[]).unwrap();
    let mut other = db.session().unwrap();
    db.exec(
        "BEGIN; INSERT INTO jobs VALUES(1);
             CREATE EVENT purge ON SCHEDULE AT '2036-01-01' DISABLE DO DELETE FROM jobs",
        false,
    )
    .unwrap();
    assert_eq!(
        other.execute("SELECT * FROM jobs", &[]).unwrap()["rows"],
        json!([{"id":1}])
    );
    assert_eq!(
        other.execute("SHOW EVENTS", &[]).unwrap()["rows"][0]["Status"],
        "DISABLED"
    );
    other
        .exec("BEGIN;INSERT INTO jobs VALUES(2);SHOW EVENTS;COMMIT", false)
        .unwrap();
    assert_eq!(
        db.execute("SELECT COUNT(*) AS n FROM jobs", &[]).unwrap()["rows"][0]["n"],
        2
    );
    other.execute("DROP EVENT purge", &[]).unwrap();
    assert_eq!(db.execute("SHOW EVENTS", &[]).unwrap()["rows"], json!([]));
}

#[test]
fn compound_event_replacement_preserves_statement_boundaries() {
    let mut db = Database::new();
    let script = "CREATE EVENT cleanup ON SCHEDULE AT '2036-01-01' DISABLE DO BEGIN END;
        ALTER EVENT cleanup DO BEGIN
          DECLARE n INT DEFAULT 0;
          BEGIN SET n=n+1; END;
          IF n=1 THEN SELECT 'one;two'; END IF;
        END;
        SHOW CREATE EVENT cleanup";
    assert_eq!(mylite::split_batch(script).len(), 3);
    let result = db.exec(script, false).unwrap();
    assert_eq!(result.len(), 3);
    let ddl = &result[2]["rows"][0]["Create Event"];
    assert!(ddl.as_str().unwrap().contains("SELECT 'one;two'; END IF;"));
    assert!(db
        .execute(
            "ALTER EVENT cleanup DO BEGIN DECLARE n INT; DECLARE n TEXT; END",
            &[]
        )
        .unwrap_err()
        .starts_with("1331 "));
    assert_eq!(
        db.execute("SHOW CREATE EVENT cleanup", &[]).unwrap()["rows"][0]["Create Event"],
        *ddl
    );
}
