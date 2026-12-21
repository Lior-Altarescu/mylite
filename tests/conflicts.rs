use mylite::Database;
use serde_json::json;

fn inventory() -> Database {
    let mut db = Database::new();
    db.execute(
        "CREATE TABLE t(id INT PRIMARY KEY, name VARCHAR(24) UNIQUE, n INT)",
        &[],
    )
    .unwrap();
    db.execute("INSERT INTO t VALUES (1,'one',10),(2,'two',20)", &[])
        .unwrap();
    db
}

#[test]
fn replacement_removes_both_conflicts_and_restores_indexes_on_rollback() {
    let mut db = inventory();
    db.execute("BEGIN", &[]).unwrap();
    assert_eq!(
        db.execute("REPLACE INTO t VALUES (1,'TWO',42)", &[])
            .unwrap()["affectedRows"],
        3
    );
    assert_eq!(
        db.execute("SELECT n FROM t WHERE name='two'", &[]).unwrap()["rows"],
        json!([{"n":42}])
    );
    db.execute("ROLLBACK", &[]).unwrap();
    assert_eq!(
        db.execute("SELECT n FROM t WHERE name='two'", &[]).unwrap()["rows"],
        json!([{"n":20}])
    );
}

#[test]
fn prepared_upsert_is_atomic_when_secondary_key_conflicts() {
    let mut db = inventory();
    let stmt=db.prepare("INSERT INTO t VALUES(3,'three',30),(1,'one',?) AS proposed ON DUPLICATE KEY UPDATE n=proposed.n,name=?").unwrap();
    let err = db
        .execute_prepared(stmt, &[json!(5), json!("two")], false)
        .unwrap_err();
    assert!(err.starts_with("1062 23000"));
    assert_eq!(
        db.execute("SELECT id FROM t WHERE id=3", &[]).unwrap()["rows"],
        json!([])
    );
    let result = db
        .execute_prepared(stmt, &[json!(5), json!("uno")], false)
        .unwrap();
    assert_eq!(result["affectedRows"], 3);
    assert_eq!(
        db.execute("SELECT n FROM t WHERE name='uno'", &[]).unwrap()["rows"],
        json!([{"n":5}])
    );
}

#[test]
fn copy_from_current_table_reads_one_snapshot() {
    let mut db = inventory();
    let r = db
        .execute("INSERT INTO t SELECT id+2,CONCAT(name,'x'),n FROM t", &[])
        .unwrap();
    assert_eq!(r["affectedRows"], 2);
    db.execute("INSERT IGNORE INTO t SELECT * FROM t", &[])
        .unwrap();
    assert_eq!(db.warning_count(), 4);
    assert_eq!(
        db.execute("SHOW WARNINGS LIMIT 2,1", &[]).unwrap()["rows"][0]["Code"],
        1062
    );
}

#[test]
fn session_modes_do_not_leak_between_queries() {
    let mut db = inventory();
    let mut peer = db.session().unwrap();
    peer.execute("SET NAMES utf8mb4 COLLATE utf8mb4_bin", &[])
        .unwrap();
    let sql = "SELECT 'é' LIKE 'E' AS matched";
    assert_eq!(peer.execute(sql, &[]).unwrap()["rows"][0]["matched"], 0);
    assert_eq!(db.execute(sql, &[]).unwrap()["rows"][0]["matched"], 1);
    assert_eq!(peer.execute(sql, &[]).unwrap()["rows"][0]["matched"], 0);
    peer.reset();
    assert_eq!(peer.execute(sql, &[]).unwrap()["rows"][0]["matched"], 1);
}
