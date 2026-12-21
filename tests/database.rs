use mylite::Database;
use serde_json::json;
#[test]
fn statement_ids_are_session_bound_and_never_reused_after_reset() {
    let mut db = Database::new();
    let id = db.prepare("SELECT '?' AS literal, ? AS v").unwrap();
    assert_eq!(db.parameter_count(id).unwrap(), 1);
    assert_eq!(
        db.execute_prepared(id, &[json!("x';DROP TABLE t")], false)
            .unwrap()["rows"][0]["v"],
        "x';DROP TABLE t"
    );
    assert!(db.fork().execute_prepared(id, &[json!(1)], false).is_err());
    assert!(db
        .execute_prepared(id, &[], false)
        .unwrap_err()
        .starts_with("1210"));
    db.reset();
    let new = db.prepare("SELECT 1 AS n").unwrap();
    assert_ne!(id, new);
    assert!(db
        .execute_prepared(id, &[json!(1)], false)
        .unwrap_err()
        .starts_with("1243"));
    db.release(new).unwrap();
}
#[test]
fn concurrent_inserts_and_savepoints_survive_rebase() {
    let mut a = Database::new();
    a.execute(
        "CREATE TABLE t(id INT AUTO_INCREMENT PRIMARY KEY,v INT UNIQUE)",
        &[],
    )
    .unwrap();
    let mut b = a.session().unwrap();
    a.exec(
        "BEGIN;INSERT INTO t(v) VALUES(10);SAVEPOINT s;INSERT INTO t(v) VALUES(20)",
        false,
    )
    .unwrap();
    b.exec("INSERT INTO t(v) VALUES(30)", false).unwrap();
    a.exec("ROLLBACK TO s;COMMIT", false).unwrap();
    assert_eq!(
        b.execute("SELECT * FROM t ORDER BY id", &[]).unwrap()["rows"],
        json!([{"id":1,"v":10},{"id":3,"v":30}])
    );
    assert_eq!(
        b.execute("SELECT id FROM t WHERE v=20", &[]).unwrap()["rows"],
        json!([])
    );
}
#[test]
fn compound_routine_and_before_trigger_follow_view_predicate() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE t(n INT);CREATE VIEW positive AS SELECT * FROM t WHERE n>0;
 CREATE TRIGGER bump BEFORE UPDATE ON t FOR EACH ROW SET NEW.n=NEW.n+1;
 CREATE PROCEDURE fill_t(IN x INT) BEGIN INSERT INTO t VALUES(x),(-1);UPDATE positive SET n=x+1;END;
 CALL fill_t(5)",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT n FROM t ORDER BY n", &[]).unwrap()["rows"],
        json!([{"n":-1},{"n":7}])
    );
}
#[test]
fn temporal_session_settings_do_not_leak() {
    let mut a = Database::new();
    a.exec("SET time_zone='+03:00';CREATE TABLE t(ts TIMESTAMP);INSERT INTO t VALUES('2025-01-01 02:00:00')",false).unwrap();
    let mut b = a.session().unwrap();
    assert_eq!(
        b.execute("SELECT ts FROM t", &[]).unwrap()["rows"][0]["ts"],
        "2024-12-31 23:00:00"
    );
    assert_eq!(
        a.execute("SELECT ts FROM t", &[]).unwrap()["rows"][0]["ts"],
        "2025-01-01 02:00:00"
    );
}
#[test]
fn derived_json_and_correlated_queries() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE t(id INT);INSERT INTO t VALUES(1),(2),(3)",
        false,
    )
    .unwrap();
    let result = db
        .execute(
            "SELECT a.id,(SELECT COUNT(*) FROM t b WHERE b.id<a.id) AS n FROM t a ORDER BY id",
            &[],
        )
        .unwrap();
    assert_eq!(result["rows"][2]["n"], 2);
    let result = db
        .execute(
            "SELECT v FROM JSON_TABLE('[1,2]','$[*]' COLUMNS(v INT PATH '$')) AS j ORDER BY v",
            &[],
        )
        .unwrap();
    assert_eq!(result["rows"], json!([{"v":1},{"v":2}]));
}
#[test]
fn like_and_truncate_do_not_affect_source() {
    let mut db = Database::new();
    db.exec("CREATE TABLE t(id INT AUTO_INCREMENT PRIMARY KEY);INSERT INTO t VALUES(NULL);CREATE TABLE u LIKE t;INSERT INTO u VALUES(NULL);TRUNCATE TABLE u",false).unwrap();
    assert_eq!(
        db.execute("INSERT INTO u VALUES(NULL)", &[]).unwrap()["insertId"],
        1
    );
    assert_eq!(
        db.execute("INSERT INTO t VALUES(NULL)", &[]).unwrap()["insertId"],
        2
    );
}
