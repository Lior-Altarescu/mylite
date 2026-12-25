use mylite::Database;
use serde_json::json;

fn fixture() -> Database {
    let mut db = Database::new();
    db.exec("CREATE TABLE t(id INT PRIMARY KEY,n INT,CONSTRAINT pos CHECK(n>0) NOT ENFORCED,CONSTRAINT upper_n CHECK(n<10));
             INSERT INTO t VALUES(1,-1),(2,NULL)",false).unwrap();
    db
}

#[test]
fn enforcement_validates_all_rows_atomically() {
    let mut db = fixture();
    let ddl = "SHOW CREATE TABLE t";
    let before = db.execute(ddl, &[]).unwrap();
    for (edit, code) in [
        ("DROP CHECK upper_n, ALTER CHECK pos ENFORCED", "3819"),
        ("DROP CHECK missing,DROP CHECK upper_n", "3821"),
        ("DROP CONSTRAINT upper_n,DROP FOREIGN KEY missing", "1091"),
        ("ADD CONSTRAINT pos CHECK(n<>10)", "3822"),
        ("ADD CHECK(n>1)", "3819"),
    ] {
        assert!(db
            .execute(&format!("ALTER TABLE t {edit}"), &[])
            .unwrap_err()
            .starts_with(code));
        assert_eq!(db.execute(ddl, &[]).unwrap(), before);
    }
    db.execute("UPDATE t SET n=-2 WHERE id=1", &[]).unwrap();
    assert!(db
        .execute("UPDATE t SET n=10 WHERE id=1", &[])
        .unwrap_err()
        .starts_with("3819"));
    db.execute("UPDATE t SET n=2 WHERE id=1", &[]).unwrap();
    let enable = "ALTER TABLE t ALTER CONSTRAINT pos ENFORCED";
    assert_eq!(db.execute(enable, &[]).unwrap()["affectedRows"], 2);
    assert_eq!(db.execute(enable, &[]).unwrap()["affectedRows"], 0);
    assert!(db
        .execute("UPDATE t SET n=0", &[])
        .unwrap_err()
        .starts_with("3819"));
    db.execute("ALTER TABLE t DROP CHECK pos,DROP CONSTRAINT upper_n", &[])
        .unwrap();
    db.execute("UPDATE t SET n=100", &[]).unwrap();
}

#[test]
fn replay_and_like_preserve_enforcement() {
    let mut db = fixture();
    let ddl = db.execute("SHOW CREATE TABLE t", &[]).unwrap();
    let mut restored = Database::new();
    restored
        .execute(ddl["rows"][0]["Create Table"].as_str().unwrap(), &[])
        .unwrap();
    restored.execute("INSERT INTO t VALUES(1,-1)", &[]).unwrap();
    assert!(restored.execute("INSERT INTO t VALUES(2,10)", &[]).is_err());
    db.execute("CREATE TABLE cloned LIKE t", &[]).unwrap();
    assert_eq!(db.execute("SELECT CONSTRAINT_NAME,ENFORCED FROM information_schema.TABLE_CONSTRAINTS WHERE TABLE_NAME='cloned' AND CONSTRAINT_TYPE='CHECK' ORDER BY 1",&[]).unwrap()["rows"],json!([
        {"CONSTRAINT_NAME":"cloned_chk_1","ENFORCED":"NO"},
        {"CONSTRAINT_NAME":"cloned_chk_2","ENFORCED":"YES"}
    ]));
}

#[test]
fn interleaved_checks_keep_their_column_dependencies() {
    let mut db = Database::new();
    db.execute("CREATE TABLE t(a INT,CHECK(a>0) NOT ENFORCED,b INT CHECK(b>0),CONSTRAINT mix CHECK(a+b>0) NOT ENFORCED)",&[]).unwrap();
    db.execute("INSERT INTO t VALUES(-3,1)", &[]).unwrap();
    assert!(db
        .execute("INSERT INTO t VALUES(1,-1)", &[])
        .unwrap_err()
        .contains("t_chk_2"));
    for sql in ["DROP COLUMN a", "RENAME COLUMN b TO other"] {
        assert!(db
            .execute(&format!("ALTER TABLE t {sql}"), &[])
            .unwrap_err()
            .starts_with("3959"));
    }
    db.execute("ALTER TABLE t DROP COLUMN a, DROP CHECK mix", &[])
        .unwrap();
    assert_eq!(
        db.execute("SELECT * FROM t", &[]).unwrap()["rows"],
        json!([{"b":1}])
    );
}
