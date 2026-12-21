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
