use mylite::Database;
use serde_json::json;

#[test]
fn programs_are_atomic_and_views_follow_the_transaction() {
    for version in ["9.7", "26.7", "26.10"] {
        let mut db = Database::for_version(version).unwrap();
        db.exec(
            "CREATE TABLE t(id INT PRIMARY KEY, v INT);
 CREATE VIEW contents AS SELECT * FROM t;
 CREATE TABLE history(v INT PRIMARY KEY);
 CREATE TRIGGER log_changes AFTER UPDATE ON t FOR EACH ROW INSERT INTO history VALUES(NEW.v);
 CREATE PROCEDURE bump(IN delta INT) UPDATE t SET v=v+delta;
 INSERT INTO t VALUES(1,1),(2,1)",
            false,
        )
        .unwrap();
        assert!(db.execute("CALL bump(1)", &[]).is_err());
        assert_eq!(
            db.execute("SELECT * FROM history", &[]).unwrap()["rows"],
            json!([])
        );
        assert_eq!(
            db.execute("SELECT DISTINCT v FROM contents", &[]).unwrap()["rows"],
            json!([{"v":1}])
        );
        db.exec("DELETE FROM t WHERE id=2; BEGIN; CALL bump(7)", false)
            .unwrap();
        assert_eq!(
            db.execute("SELECT * FROM contents", &[]).unwrap()["rows"],
            json!([{"id":1,"v":8}])
        );
        db.execute("ROLLBACK", &[]).unwrap();
        assert_eq!(
            db.execute("SELECT * FROM history", &[]).unwrap()["rows"],
            json!([])
        );
    }
}

#[test]
fn locks_release_on_reset_and_drop_and_disjoint_commits_merge() {
    let mut a = Database::new();
    a.exec(
        "CREATE TABLE t(id INT PRIMARY KEY); INSERT INTO t VALUES(1),(2)",
        false,
    )
    .unwrap();
    let mut b = a.session().unwrap();
    let lock = "SELECT * FROM t WHERE id=1 FOR UPDATE NOWAIT";
    a.exec("BEGIN;DELETE FROM t WHERE id=1", false).unwrap();
    assert!(b.execute(lock, &[]).unwrap_err().starts_with("3572"));
    a.reset();
    b.execute(lock, &[]).unwrap();
    a.exec("BEGIN;DELETE FROM t WHERE id=1", false).unwrap();
    b.execute("DELETE FROM t WHERE id=2", &[]).unwrap();
    a.execute("COMMIT", &[]).unwrap();
    assert_eq!(
        a.execute("SELECT * FROM t", &[]).unwrap()["rows"],
        json!([])
    );
    a.execute("INSERT INTO t VALUES(1)", &[]).unwrap();
    b.execute("BEGIN", &[]).unwrap();
    b.execute(lock, &[]).unwrap();
    drop(b);
    a.execute(lock, &[]).unwrap();
}
#[test]
fn spatial_filter_and_bound_pagination() {
    let mut db = Database::new();
    db.exec("CREATE TABLE t(id INT PRIMARY KEY,p POINT); INSERT INTO t VALUES(1,POINT(0,0)),(2,POINT(3,4)),(3,POINT(6,8))",false).unwrap();
    for (limit, args) in [
        ("LIMIT ?,?", [json!(1), json!(2)]),
        ("LIMIT ? OFFSET ?", [json!(2), json!(1)]),
    ] {
        let sql = format!(
            "SELECT ST_X(p) AS x FROM t WHERE ST_Distance(p,POINT(0,0))<=10 ORDER BY id {limit}"
        );
        assert_eq!(
            db.execute(&sql, &args).unwrap()["rows"],
            json!([{"x":3.0},{"x":6.0}])
        );
    }
}
