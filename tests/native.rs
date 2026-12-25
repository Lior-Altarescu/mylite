use mylite::Database;
use serde_json::json;

#[test]
fn mysql_84_compatibility_profile_reports_consistently() {
    let mut db = Database::for_version("8.4").unwrap();
    assert_eq!(
        db.execute("SELECT VERSION() AS v", &[]).unwrap()["rows"][0]["v"],
        "8.4.10"
    );
    assert_eq!(
        db.execute("SELECT @@version AS v", &[]).unwrap()["rows"][0]["v"],
        "8.4.10"
    );
    assert!(Database::for_version("5.7").is_err());
}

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

#[test]
fn trigger_order_is_per_row_and_position_is_scoped_to_timing_and_event() {
    let mut db = Database::for_version("8.4").unwrap();
    db.exec(
        "CREATE TABLE t(v INT);
         CREATE TABLE audit(id INT PRIMARY KEY AUTO_INCREMENT, v INT);
         CREATE TRIGGER z BEFORE INSERT ON t FOR EACH ROW SET NEW.v=NEW.v*10;
         CREATE TRIGGER a BEFORE INSERT ON t FOR EACH ROW SET NEW.v=NEW.v+1;
         CREATE TRIGGER m BEFORE INSERT ON t FOR EACH ROW PRECEDES z SET NEW.v=NEW.v+2;
         CREATE TRIGGER y AFTER INSERT ON t FOR EACH ROW INSERT INTO audit(v) VALUES(NEW.v);
         CREATE TRIGGER b AFTER INSERT ON t FOR EACH ROW FOLLOWS y INSERT INTO audit(v) VALUES(NEW.v+50);
         INSERT INTO t VALUES(1),(2)",
        false,
    ).unwrap();
    assert_eq!(
        db.execute("SELECT v FROM audit ORDER BY id", &[]).unwrap()["rows"],
        json!([{"v":31},{"v":81},{"v":41},{"v":91}])
    );
    assert!(db
        .execute(
            "CREATE TRIGGER bad BEFORE INSERT ON t FOR EACH ROW PRECEDES y SET NEW.v=0",
            &[]
        )
        .unwrap_err()
        .starts_with("3011"));
    db.execute("DROP TRIGGER z", &[]).unwrap();
    assert_eq!(
        db.execute(
            "SELECT ACTION_ORDER AS n FROM information_schema.TRIGGERS WHERE TRIGGER_NAME='a'",
            &[]
        )
        .unwrap()["rows"],
        json!([{"n":2}])
    );
}

#[test]
fn compound_trigger_steps_bind_old_and_new_and_roll_back_together() {
    let mut db = Database::for_version("8.4").unwrap();
    db.exec(
        "CREATE TABLE base_data(id INT PRIMARY KEY, v INT);
         CREATE TABLE trail(id INT, v INT, note VARCHAR(10));
         CREATE TABLE totals(id INT PRIMARY KEY, v INT);
         INSERT INTO base_data VALUES(1,2),(2,3);
         INSERT INTO totals VALUES(2,9);
         CREATE TRIGGER adjust BEFORE UPDATE ON base_data FOR EACH ROW BEGIN
           SET NEW.v=NEW.v+OLD.v;
           SET NEW.v=NEW.v*2;
         END;
         CREATE TRIGGER audit AFTER UPDATE ON base_data FOR EACH ROW BEGIN
           INSERT INTO trail VALUES(NEW.id,OLD.v,'old;end');
           INSERT INTO totals VALUES(NEW.id,NEW.v);
           INSERT INTO trail VALUES(NEW.id,NEW.v,'new;end');
         END;
         START TRANSACTION",
        false,
    )
    .unwrap();
    assert!(db
        .execute("UPDATE base_data SET v=5", &[])
        .unwrap_err()
        .contains("1062"));
    assert_eq!(
        db.execute("SELECT * FROM trail", &[]).unwrap()["rows"],
        json!([])
    );
    assert_eq!(
        db.execute("SELECT * FROM totals", &[]).unwrap()["rows"],
        json!([{"id":2,"v":9}])
    );
    db.execute("UPDATE base_data SET v=5 WHERE id=1", &[])
        .unwrap();
    assert_eq!(
        db.execute("SELECT v,note FROM trail ORDER BY v", &[])
            .unwrap()["rows"],
        json!([{"v":2,"note":"old;end"},{"v":14,"note":"new;end"}])
    );
    db.execute("ROLLBACK", &[]).unwrap();
    assert_eq!(
        db.execute("SELECT * FROM trail", &[]).unwrap()["rows"],
        json!([])
    );
}
