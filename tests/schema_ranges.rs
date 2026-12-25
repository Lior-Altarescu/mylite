use mylite::Database;
use serde_json::json;

#[test]
fn missing_keys_wait_until_owner_releases_range() {
    let mut a = Database::new();
    a.execute("CREATE TABLE jobs(id INT PRIMARY KEY)", &[])
        .unwrap();
    let mut b = a.session().unwrap();
    a.exec("BEGIN; SELECT id FROM jobs WHERE id>=10 FOR UPDATE", false)
        .unwrap();
    assert!(b
        .execute("INSERT INTO jobs VALUES(11)", &[])
        .unwrap_err()
        .starts_with("1205"));
    b.execute("INSERT INTO jobs VALUES(1)", &[]).unwrap();
    a.execute("ROLLBACK", &[]).unwrap();
    b.execute("INSERT INTO jobs VALUES(11)", &[]).unwrap();
    a.exec("SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED; BEGIN; SELECT id FROM jobs WHERE id=12 FOR UPDATE",false).unwrap();
    b.execute("INSERT INTO jobs VALUES(12)", &[]).unwrap();
}

#[test]
fn schemas_and_fractional_precision_are_session_local() {
    let mut a = Database::new();
    let mut b = a.session().unwrap();
    a.exec("CREATE DATABASE tenant; USE tenant; CREATE TABLE clocks(t TIME(1)); SET sql_mode='TIME_TRUNCATE_FRACTIONAL'; INSERT INTO clocks VALUES('00:00:01.19')",false).unwrap();
    b.execute("INSERT INTO tenant.clocks VALUES('00:00:01.19')", &[])
        .unwrap();
    assert!(b.execute("SELECT * FROM clocks", &[]).is_err());
    assert_eq!(
        a.execute("SELECT tenant.clocks.t FROM clocks ORDER BY t", &[])
            .unwrap()["rows"],
        json!([{"t":"00:00:01.1"},{"t":"00:00:01.2"}])
    );
}

#[test]
fn cursors_get_a_fresh_frame_and_rethrow_errors() {
    let mut a = Database::new();
    a.exec(
        "CREATE TABLE queue(n INT); INSERT INTO queue VALUES(3),(5)",
        false,
    )
    .unwrap();
    a.execute("CREATE PROCEDURE accumulate(OUT total INT) BEGIN DECLARE done INT DEFAULT 0; DECLARE x INT; DECLARE c CURSOR FOR SELECT n FROM queue; DECLARE CONTINUE HANDLER FOR NOT FOUND SET done=1; SET total=0; OPEN c; WHILE done=0 DO FETCH c INTO x; IF done=0 THEN SET total=total+x; END IF; END WHILE; CLOSE c; END",&[]).unwrap();
    for _ in 0..2 {
        a.execute("CALL accumulate(@s)", &[]).unwrap();
        assert_eq!(a.execute("SELECT @s AS s", &[]).unwrap()["rows"][0]["s"], 8);
    }
    a.execute("CREATE PROCEDURE fail_now() BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION RESIGNAL; SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='invalid'; END",&[]).unwrap();
    assert_eq!(
        a.execute("CALL fail_now()", &[]).unwrap_err(),
        "1644 45000 invalid"
    );
}

#[test]
fn signal_preserves_completed_writes_but_does_not_assign_outputs() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE saved(n INT PRIMARY KEY);
         CREATE PROCEDURE save_then_signal(IN n1 INT, OUT returned INT)
         BEGIN
           INSERT INTO saved VALUES(n1);
           SET returned=n1;
           SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='after insert';
         END;
         SET @output=42",
        false,
    )
    .unwrap();
    let mut peer = db.session().unwrap();
    let read = "SELECT n FROM saved ORDER BY n";
    for n in [1, 2] {
        if n == 2 {
            db.execute("START TRANSACTION", &[]).unwrap();
        }
        let error = db
            .execute(&format!("CALL save_then_signal({n},@output)"), &[])
            .unwrap_err();
        assert_eq!(error, "1644 45000 after insert");
        assert_eq!(
            db.execute("SELECT @output AS v", &[]).unwrap()["rows"][0]["v"],
            42
        );
        assert_eq!(
            db.execute(read, &[]).unwrap()["rows"]
                .as_array()
                .unwrap()
                .len(),
            n
        );
        assert_eq!(
            peer.execute(read, &[]).unwrap()["rows"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    db.execute("ROLLBACK", &[]).unwrap();
    assert_eq!(
        db.execute(read, &[]).unwrap()["rows"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn routine_integer_targets_enforce_declared_widths() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE wide_input(v INT);
         INSERT INTO wide_input VALUES(256);
         CREATE PROCEDURE read_narrow(OUT result TINYINT UNSIGNED)
           SELECT v INTO result FROM wide_input;
         CREATE PROCEDURE fetch_narrow(OUT result TINYINT UNSIGNED) BEGIN
           DECLARE c CURSOR FOR SELECT v FROM wide_input;
           OPEN c;
           FETCH c INTO result;
           CLOSE c;
         END;
         CREATE PROCEDURE catch_narrow(OUT result INT) BEGIN
           DECLARE n TINYINT;
           DECLARE CONTINUE HANDLER FOR 1264 SET result=17;
           SET n=128;
         END;
         SET @saved=42",
        false,
    )
    .unwrap();
    for sql in ["CALL read_narrow(@saved)", "CALL fetch_narrow(@saved)"] {
        assert!(db.execute(sql, &[]).unwrap_err().starts_with("1264 22003"));
        assert_eq!(
            db.execute("SELECT @saved AS v", &[]).unwrap()["rows"][0]["v"],
            42
        );
    }
    db.execute("CALL catch_narrow(@saved)", &[]).unwrap();
    assert_eq!(
        db.execute("SELECT @saved AS v", &[]).unwrap()["rows"][0]["v"],
        17
    );
}

#[test]
fn stored_mode_preserves_caller_on_truncation_and_signal() {
    let mut db = Database::new();
    db.exec(
        "SET sql_mode='';
         CREATE PROCEDURE convert_name(n VARCHAR(8), OUT result VARCHAR(2))
           BEGIN DECLARE tmp VARCHAR(4) DEFAULT n; SET result=tmp; END;
         CREATE PROCEDURE fail_mode() SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='fail';
         SET sql_mode='STRICT_TRANS_TABLES'",
        false,
    )
    .unwrap();
    db.execute("CALL convert_name('😺é字',@result)", &[])
        .unwrap();
    assert_eq!(
        db.execute("SHOW WARNINGS", &[]).unwrap()["rows"][0]["Code"],
        1265
    );
    assert_eq!(
        db.execute("SELECT @result AS v", &[]).unwrap()["rows"][0]["v"],
        "😺é"
    );
    assert!(db
        .execute("CALL convert_name('123456789',@result)", &[])
        .unwrap_err()
        .starts_with("1406 22001"));
    assert!(db
        .execute("CALL fail_mode()", &[])
        .unwrap_err()
        .starts_with("1644 45000"));
    assert_eq!(
        db.execute("SELECT @@session.sql_mode AS m", &[]).unwrap()["rows"][0]["m"],
        "STRICT_TRANS_TABLES"
    );
}

#[test]
fn decimal_routine_rounding_and_overflow_are_separate_steps() {
    let mut db = Database::new();
    db.exec(
        "CREATE PROCEDURE cost(n DECIMAL(6,3), OUT result DECIMAL(4,2))
           BEGIN DECLARE v NUMERIC(6,3) DEFAULT n; SET result=v; END;
         CALL cost(1.2345,@price)",
        false,
    )
    .unwrap();
    let notes = db.execute("SHOW WARNINGS", &[]).unwrap();
    let rows = notes["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .all(|row| row["Code"] == 1265 && row["Level"] == "Note"));
    assert!(db
        .execute("CALL cost(99.995,@price)", &[])
        .unwrap_err()
        .starts_with("1264 22003"));
    assert_eq!(
        db.execute("SELECT @price AS v", &[]).unwrap()["rows"][0]["v"],
        "1.24"
    );
}

#[test]
fn stored_time_precision_does_not_leak_to_the_caller() {
    let mut db = Database::new();
    db.exec(
        "SET sql_mode='STRICT_TRANS_TABLES,TIME_TRUNCATE_FRACTIONAL';
         CREATE FUNCTION cut_time(v TIME(6)) RETURNS TIME(3) DETERMINISTIC RETURN v;
         CREATE TABLE recorded_times(v DATETIME(6));
         CREATE TRIGGER clip_time BEFORE INSERT ON recorded_times FOR EACH ROW BEGIN
           DECLARE d DATETIME(3) DEFAULT NEW.v;
           SET NEW.v=d;
         END;
         SET sql_mode='STRICT_TRANS_TABLES';
         CREATE FUNCTION round_time(v TIME(6)) RETURNS TIME(3) DETERMINISTIC RETURN v;
         INSERT INTO recorded_times VALUES('2024-02-29 23:59:59.999999')",
        false,
    )
    .unwrap();
    let rows = db
        .execute(
            "SELECT cut_time('-27:22:11.1235') AS a, round_time('-27:22:11.1235') AS b",
            &[],
        )
        .unwrap();
    assert_eq!(rows["rows"][0]["a"], "-27:22:11.123");
    assert_eq!(rows["rows"][0]["b"], "-27:22:11.124");
    assert_eq!(
        db.execute("SELECT v FROM recorded_times", &[]).unwrap()["rows"][0]["v"],
        "2024-02-29 23:59:59.999000"
    );
}
