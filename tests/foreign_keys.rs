use mylite::Database;
use serde_json::json;

#[test]
fn failed_changes_preserve_supporting_indexes_and_enforcement() {
    let mut db = Database::new();
    db.exec("CREATE TABLE parent_fk(id INT PRIMARY KEY);
             CREATE TABLE child_fk(pid INT, n INT, CONSTRAINT owner_fk FOREIGN KEY(pid) REFERENCES parent_fk(id));
             INSERT INTO parent_fk VALUES(1);
             INSERT INTO child_fk VALUES(1,2)", false).unwrap();
    for (sql, code) in [
        (
            "ALTER TABLE child_fk DROP INDEX owner_fk, ADD KEY wrong(n,pid)",
            "1553",
        ),
        ("ALTER TABLE parent_fk MODIFY id BIGINT", "3780"),
        ("DROP TABLE parent_fk", "3730"),
        ("TRUNCATE TABLE parent_fk", "1701"),
        ("INSERT INTO child_fk VALUES(3,4)", "1452"),
    ] {
        assert!(db.execute(sql, &[]).unwrap_err().starts_with(code), "{sql}");
    }
    let indexes = "SELECT INDEX_NAME FROM information_schema.STATISTICS WHERE TABLE_NAME='child_fk' AND SEQ_IN_INDEX=1";
    assert_eq!(
        db.execute(indexes, &[]).unwrap()["rows"],
        json!([{"INDEX_NAME":"owner_fk"}])
    );
    db.exec("ALTER TABLE child_fk ADD INDEX wider(pid,n); ALTER TABLE child_fk DROP FOREIGN KEY owner_fk",false).unwrap();
    assert_eq!(
        db.execute(indexes, &[]).unwrap()["rows"],
        json!([{"INDEX_NAME":"wider"}])
    );
}

#[test]
fn generated_key_with_prefix_index_replays() {
    let mut db = Database::new();
    db.exec("CREATE TABLE root_fk(id INT PRIMARY KEY);
             CREATE TABLE leaf_fk(label VARCHAR(40),pid INT, KEY label_idx(label(5)), FOREIGN KEY(pid) REFERENCES root_fk(id))",false).unwrap();
    let ddl = db.execute("SHOW CREATE TABLE leaf_fk", &[]).unwrap();
    db.execute("DROP TABLE leaf_fk", &[]).unwrap();
    db.execute(ddl["rows"][0]["Create Table"].as_str().unwrap(), &[])
        .unwrap();
    assert_eq!(
        db.execute("SHOW INDEX FROM leaf_fk", &[]).unwrap()["rows"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(db
        .execute("INSERT INTO leaf_fk VALUES('abc',2)", &[])
        .unwrap_err()
        .starts_with("1452"));
}

#[test]
fn suspended_checks_do_not_mask_new_violations() {
    let mut db = Database::for_version("8.4").unwrap();
    db.exec("SET @old_fk=@@foreign_key_checks;
             SET foreign_key_checks=OFF;
             CREATE TABLE orphan(id INT PRIMARY KEY,p INT,n INT,FOREIGN KEY(p) REFERENCES late(id) ON DELETE CASCADE);
             INSERT INTO orphan VALUES(1,5,0);
             SET foreign_key_checks=@old_fk;
             UPDATE orphan SET n=2;
             CREATE TABLE late(id INT PRIMARY KEY)",false).unwrap();
    for sql in [
        "INSERT INTO orphan VALUES(2,5,0)",
        "UPDATE orphan SET p=7 WHERE id=1",
    ] {
        assert!(db.execute(sql, &[]).unwrap_err().starts_with("1452"));
    }
    db.exec(
        "START TRANSACTION; SET foreign_key_checks=0; INSERT INTO orphan VALUES(2,7,3); ROLLBACK;
             INSERT INTO late VALUES(5); DELETE FROM late",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT * FROM orphan", &[]).unwrap()["rows"],
        json!([{"id":1,"p":5,"n":2}])
    );
    db.exec(
        "SET foreign_key_checks=ON; INSERT INTO late VALUES(5); DELETE FROM late",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT * FROM orphan", &[]).unwrap()["rows"],
        json!([])
    );
}

#[test]
fn reset_and_connect_inherit_global_check_policy() {
    let mut db = Database::new();
    let read = |db: &mut Database| {
        db.execute("SELECT @@foreign_key_checks AS v", &[]).unwrap()["rows"][0]["v"].clone()
    };
    db.execute("SET GLOBAL foreign_key_checks=OFF", &[])
        .unwrap();
    let mut peer = db.session().unwrap();
    assert_eq!(read(&mut db), 1);
    assert_eq!(read(&mut peer), 0);
    db.execute("SET GLOBAL foreign_key_checks=ON", &[]).unwrap();
    assert_eq!(read(&mut peer), 0);
    peer.reset();
    assert_eq!(read(&mut peer), 1);
}

#[test]
fn import_session_assignments_use_a_single_snapshot() {
    let mut db = Database::new();
    let state = "SELECT @@foreign_key_checks AS f, @@unique_checks AS u, @old_fk AS saved";
    db.execute(
        "SET @old_fk=@@SESSION.foreign_key_checks, FOREIGN_KEY_CHECKS=0, UNIQUE_CHECKS=0",
        &[],
    )
    .unwrap();
    let before = db.execute(state, &[]).unwrap();
    assert_eq!(before["rows"], json!([{"f":0,"u":0,"saved":1}]));
    assert!(db
        .execute("SET @old_fk=0,foreign_key_checks=1,unique_checks=9", &[])
        .unwrap_err()
        .starts_with("1231"));
    assert_eq!(db.execute(state, &[]).unwrap(), before);
    db.execute(
        "SET @old_fk=0, FOREIGN_KEY_CHECKS=@old_fk, UNIQUE_CHECKS=@old_fk",
        &[],
    )
    .unwrap();
    assert_eq!(
        db.execute(state, &[]).unwrap()["rows"],
        json!([{"f":1,"u":1,"saved":0}])
    );
    db.exec("SET UNIQUE_CHECKS=0; CREATE TABLE import_ids(id INT PRIMARY KEY,code INT UNIQUE); INSERT INTO import_ids VALUES(1,2)",false).unwrap();
    assert!(db
        .execute("INSERT INTO import_ids VALUES(2,2)", &[])
        .unwrap_err()
        .starts_with("1062"));
}

#[test]
fn import_parameter_types_are_local_to_the_prepared_handle() {
    let mut db = Database::new();
    let sql = "SET foreign_key_checks=?, unique_checks=?";
    let a = db.prepare(sql).unwrap();
    let b = db.prepare(sql).unwrap();
    db.execute_prepared(a, &[json!(false), json!("ON")], false)
        .unwrap();
    db.execute_prepared(a, &[json!("ON"), json!("ON")], false)
        .unwrap();
    assert_eq!(db.warning_count(), 1);
    db.execute_prepared(a, &[json!("ON"), json!(false)], false)
        .unwrap();
    assert_eq!(db.warning_count(), 0);
    assert_eq!(
        db.execute(
            "SELECT @@foreign_key_checks AS f, @@unique_checks AS u",
            &[]
        )
        .unwrap()["rows"],
        json!([{"f":1,"u":0}])
    );
    for v in [json!(1.0), json!("ON")] {
        assert!(db
            .execute_prepared(a, &[v, json!(true)], false)
            .unwrap_err()
            .starts_with("1232"));
    }
    db.execute_prepared(b, &[json!("OFF"), json!("ON")], false)
        .unwrap();
    assert_eq!(
        db.execute(
            "SELECT @@foreign_key_checks AS f, @@unique_checks AS u",
            &[]
        )
        .unwrap()["rows"],
        json!([{"f":0,"u":1}])
    );
}
