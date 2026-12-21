use mylite::Database;
use serde_json::json;

#[test]
fn ctes_are_scoped_and_recursive_steps_bind_parameters() {
    let mut d = Database::new();
    d.exec("CREATE TABLE seq(n INT);INSERT INTO seq VALUES(9)", false)
        .unwrap();
    let q="WITH RECURSIVE seq(n) AS (SELECT ? UNION ALL SELECT n+1 FROM seq WHERE n<?) SELECT SUM(n) AS total FROM seq";
    assert_eq!(
        d.execute(q, &[json!(1), json!(4)]).unwrap()["rows"],
        json!([{"total":"10"}])
    );
    assert_eq!(
        d.execute("SELECT n FROM seq", &[]).unwrap()["rows"],
        json!([{"n":9}])
    );
}
#[test]
fn exact_numeric_storage_and_failed_multirow_insert() {
    let mut d = Database::new();
    d.execute(
        "CREATE TABLE t(id BIGINT UNSIGNED PRIMARY KEY,v DECIMAL(65,30),u MEDIUMINT UNSIGNED)",
        &[],
    )
    .unwrap();
    let q = "INSERT INTO t VALUES(?, ?, 16777215)";
    d.execute(
        q,
        &[
            json!("18446744073709551615"),
            json!("123456789012345678901234567890.01"),
        ],
    )
    .unwrap();
    assert!(d
        .execute("INSERT INTO t VALUES(1,0,1),(2,0,16777216)", &[])
        .unwrap_err()
        .starts_with("1264 22003"));
    assert_eq!(
        d.execute("SELECT id,v FROM t", &[]).unwrap()["rows"],
        json!([{"id":"18446744073709551615","v":"123456789012345678901234567890.010000000000000000000000000000"}])
    );
}
#[test]
fn temporal_validation_and_rounding() {
    let mut d = Database::new();
    d.exec(
        "CREATE TABLE t(dt DATETIME(3)); INSERT INTO t VALUES('2024-02-29 23:59:59.9996')",
        false,
    )
    .unwrap();
    assert!(d
        .execute("INSERT INTO t VALUES('2023-02-29')", &[])
        .unwrap_err()
        .starts_with("1292 22007"));
    assert_eq!(
        d.execute("SELECT dt FROM t", &[]).unwrap()["rows"],
        json!([{"dt":"2024-03-01 00:00:00.000"}])
    );
}
#[test]
fn collated_index_and_scan_agree_after_rollback() {
    let mut d = Database::new();
    d.exec("CREATE TABLE t(k VARCHAR(12) UNIQUE,v VARCHAR(12));INSERT INTO t VALUES('Café','Café');BEGIN;UPDATE t SET k='x',v='y';ROLLBACK",false).unwrap();
    for col in ["k", "v"] {
        assert_eq!(
            d.execute(&format!("SELECT k FROM t WHERE {col}=?"), &[json!("CAFE")])
                .unwrap()["rows"],
            json!([{"k":"Café"}])
        );
    }
    assert!(d
        .execute("INSERT INTO t VALUES('cafe','x')", &[])
        .unwrap_err()
        .starts_with("1062"));
}
#[test]
fn json_null_and_missing_paths_are_different() {
    let mut d = Database::new();
    d.exec(
        "CREATE TABLE t(j JSON);INSERT INTO t VALUES('{\"x\":null}')",
        false,
    )
    .unwrap();
    assert_eq!(
        d.execute(
            "SELECT JSON_TYPE(j->'$.x') AS x,JSON_TYPE(j->'$.y') AS y FROM t",
            &[]
        )
        .unwrap()["rows"],
        json!([{"x":"NULL","y":null}])
    );
}
#[test]
fn scalar_composition_preserves_unicode_and_nulls() {
    let mut d = Database::new();
    let q = "SELECT CONCAT_WS('-',LEFT(?,1),NULL,LOWER('ABC')) AS x,MOD(9,0) AS y";
    assert_eq!(
        d.execute(q, &[json!("🙂ok")]).unwrap()["rows"],
        json!([{"x":"🙂-abc","y":null}])
    );
}
