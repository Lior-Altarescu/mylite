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
