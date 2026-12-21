use mylite::Database;
use serde_json::json;

#[test]
fn advisory_locks_belong_to_connections() {
    let mut a = Database::new();
    let mut b = a.session().unwrap();
    let lock = "SELECT GET_LOCK('job',0) AS acquired";
    let acquired =
        |db: &mut Database| db.execute(lock, &[]).unwrap()["rows"][0]["acquired"].clone();
    assert_eq!(acquired(&mut a), 1);
    a.exec("BEGIN; ROLLBACK", false).unwrap();
    assert_eq!(acquired(&mut b), 0);
    assert_eq!(acquired(&mut a.fork()), 1);
    a.reset();
    assert_eq!(acquired(&mut b), 1);
    drop(b);
    assert_eq!(acquired(&mut a), 1);
}

#[test]
fn qualified_procedure_restores_callers_schema() {
    let mut db = Database::new();
    db.exec(
        "CREATE DATABASE other; USE other; CREATE TABLE t(n INT); INSERT INTO t VALUES(1)",
        false,
    )
    .unwrap();
    db.execute("CREATE PROCEDURE bump() UPDATE t SET n=n+1", &[])
        .unwrap();
    db.exec(
        "USE ddl_test; CREATE TABLE t(n INT); CALL other.bump()",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT * FROM other.t", &[]).unwrap()["rows"],
        json!([{"n":2}])
    );
    assert_eq!(
        db.execute("SELECT * FROM t", &[]).unwrap()["rows"],
        json!([])
    );
}

#[test]
fn shared_readers_upgrade_after_release() {
    let mut a = Database::new();
    a.exec("CREATE TABLE t(n INT);INSERT INTO t VALUES(1)", false)
        .unwrap();
    let mut b = a.session().unwrap();
    for db in [&mut a, &mut b] {
        db.exec("BEGIN; SELECT n FROM t FOR SHARE", false).unwrap();
    }
    let upgrade = "SELECT n FROM t FOR UPDATE NOWAIT";
    assert!(a.execute(upgrade, &[]).unwrap_err().starts_with("3572"));
    b.execute("COMMIT", &[]).unwrap();
    a.execute(upgrade, &[]).unwrap();
}
