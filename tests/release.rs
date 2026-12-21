use mylite::Database;
use serde_json::json;

#[test]
fn strict_mode_and_warnings_are_session_local() {
    let mut db = Database::new();
    db.execute(
        "CREATE TABLE s (id INT PRIMARY KEY, v VARCHAR(2) NOT NULL)",
        &[],
    )
    .unwrap();
    let mut second = db.session().unwrap();
    db.execute("SET SESSION sql_mode=''", &[]).unwrap();
    db.execute("INSERT INTO s VALUES (1,'猫ab')", &[]).unwrap();
    assert_eq!(db.warning_count(), 1);
    assert_eq!(
        db.execute("SHOW WARNINGS", &[]).unwrap()["rows"][0]["Code"],
        1265
    );
    assert_eq!(second.warning_count(), 0);
    assert!(second
        .execute("INSERT INTO s VALUES (2,'ok'),(3,'bad')", &[])
        .unwrap_err()
        .starts_with("1406 22001"));
    assert_eq!(
        db.execute("SELECT v FROM s", &[]).unwrap()["rows"],
        json!([{"v":"猫a"}])
    );
    assert_eq!(db.warning_count(), 0);
    db.reset();
    assert!(db
        .execute("UPDATE s SET v='bad'", &[])
        .unwrap_err()
        .starts_with("1406"));
}
#[test]
fn qualified_crud_binds_schema_and_table() {
    let mut db = Database::new();
    db.execute("CREATE TABLE t (id INT PRIMARY KEY, v INT)", &[])
        .unwrap();
    db.execute("INSERT INTO ddl_test.t VALUES (?,?)", &[json!(2), json!(3)])
        .unwrap();
    db.execute("UPDATE ddl_test.t SET v=4 WHERE ddl_test.t.id=2", &[])
        .unwrap();
    assert_eq!(
        db.execute("SELECT ddl_test.t.v AS n FROM ddl_test.t", &[])
            .unwrap()["rows"][0]["n"],
        4
    );
    assert!(db.execute("DELETE FROM other.t", &[]).is_err());
    db.execute("DELETE FROM ddl_test.t", &[]).unwrap();
    assert_eq!(
        db.execute("SELECT * FROM t", &[]).unwrap()["rows"],
        json!([])
    );
}
#[test]
fn math_handles_negative_scale_and_grouping() {
    let mut db = Database::new();
    let result = db
        .execute(
            "SELECT ROUND(-15,-1) AS rounded, FORMAT(12345.6,2) AS formatted, LOG(-2) AS invalid",
            &[],
        )
        .unwrap();
    assert_eq!(
        result["rows"],
        json!([{"rounded":-20,"formatted":"12,345.60","invalid":null}])
    );
}
