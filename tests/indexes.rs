use mylite::Database;
use serde_json::json;

fn fixture() -> Database {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE t(id INT PRIMARY KEY,a INT,b INT,UNIQUE KEY x(a) INVISIBLE, KEY y(b));
        INSERT INTO t VALUES(1,2,3)",
        false,
    )
    .unwrap();
    db
}

#[test]
fn swaps_preserve_uniqueness_and_visibility() {
    let mut db = fixture();
    db.execute("ALTER TABLE t RENAME INDEX x TO Y, RENAME KEY y TO X", &[])
        .unwrap();
    let rows = db.execute("SHOW INDEX FROM t", &[]).unwrap();
    assert_eq!(rows["rows"][1]["Key_name"], "Y");
    assert_eq!(rows["rows"][1]["Visible"], "NO");
    assert_eq!(rows["rows"][2]["Key_name"], "X");
    assert_eq!(rows["rows"][2]["Visible"], "YES");
    assert!(db
        .execute("INSERT INTO t VALUES(2,2,4)", &[])
        .unwrap_err()
        .starts_with("1062"));
    assert_eq!(
        db.execute("SELECT id FROM t WHERE a=2", &[]).unwrap()["rows"],
        json!([{"id":1}])
    );
    let ddl = db.execute("SHOW CREATE TABLE t", &[]).unwrap();
    let sql = ddl["rows"][0]["Create Table"].as_str().unwrap();
    let mut restored = Database::new();
    restored.execute(sql, &[]).unwrap();
    let indexes = restored.execute("SHOW INDEX FROM t", &[]).unwrap();
    assert_eq!(indexes["rows"][1]["Visible"], "NO");
    assert_eq!(indexes["rows"][1]["Key_name"], "Y");
}

#[test]
fn invalid_index_edits_leave_table_intact() {
    let mut db = fixture();
    let before = db.execute("SHOW INDEX FROM t", &[]).unwrap();
    for (op, code) in [
        ("RENAME INDEX x TO z, RENAME INDEX z TO w", "1176"),
        ("RENAME INDEX x TO z, RENAME INDEX y TO Z", "1061"),
        ("DROP INDEX y, RENAME INDEX x TO `PRIMARY`", "1280"),
        (
            "ALTER INDEX x VISIBLE, ALTER INDEX `PRIMARY` INVISIBLE",
            "3522",
        ),
        ("DROP INDEX x, DROP INDEX z", "1091"),
    ] {
        assert!(db
            .execute(&format!("ALTER TABLE t {op}"), &[])
            .unwrap_err()
            .starts_with(code));
        assert_eq!(db.execute("SHOW INDEX FROM t", &[]).unwrap(), before);
        assert_eq!(
            db.execute("SELECT b FROM t WHERE a=2", &[]).unwrap()["rows"],
            json!([{"b":3}])
        );
    }
}

#[test]
fn index_options_survive_copy_and_rebuild() {
    let mut db = fixture();
    db.exec(
        "CREATE TABLE copy_t LIKE t; ALTER TABLE copy_t ADD COLUMN extra INT;
        ALTER TABLE copy_t DROP INDEX y,RENAME INDEX x TO y",
        false,
    )
    .unwrap();
    let indexes = db.execute("SHOW INDEX FROM copy_t", &[]).unwrap();
    assert_eq!(indexes["rows"][1]["Visible"], "NO");
    assert_eq!(indexes["rows"][1]["Key_name"], "y");
    db.execute("ALTER TABLE copy_t DROP COLUMN a", &[]).unwrap();
    assert_eq!(
        db.execute("SHOW INDEX FROM copy_t", &[]).unwrap()["rows"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn statistics_collisions_follow_clause_order() {
    for (clauses, count) in [
        ("RENAME KEY x TO y,RENAME KEY y TO x", 2),
        ("RENAME KEY x TO y,RENAME KEY y TO z", 1),
        ("RENAME KEY y TO z,RENAME KEY x TO y", 0),
        ("RENAME KEY x TO y,RENAME KEY y TO x, ALGORITHM=COPY", 0),
    ] {
        let mut db = fixture();
        db.execute(&format!("ALTER TABLE t {clauses}"), &[])
            .unwrap();
        let warnings = db.execute("SHOW WARNINGS", &[]).unwrap();
        let rows = warnings["rows"].as_array().unwrap();
        assert_eq!(rows.len(), count, "{clauses}");
        assert!(rows.iter().all(|r| r["Code"] == 1025));
    }
}

#[test]
fn copy_resets_statistics_after_a_collision() {
    let mut db = fixture();
    for sql in [
        "ALTER TABLE t RENAME KEY x TO y, RENAME KEY y TO z",
        "ALTER TABLE t RENAME KEY z TO x",
    ] {
        assert_eq!(db.execute(sql, &[]).unwrap()["affectedRows"], 0);
        assert_eq!(
            db.execute("SHOW WARNINGS", &[]).unwrap()["rows"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    let copy = db
        .execute(
            "ALTER TABLE t RENAME KEY x TO y, RENAME KEY y TO x, ALGORITHM=COPY",
            &[],
        )
        .unwrap();
    assert_eq!(copy["affectedRows"], 1);
    assert_eq!(db.execute("SHOW WARNINGS", &[]).unwrap()["rows"], json!([]));
}
