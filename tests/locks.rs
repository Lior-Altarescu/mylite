use mylite::Database;
use serde_json::json;

#[test]
fn table_locks_and_analyze_validate_tables_and_permissions() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE t(id INT); CREATE USER 'reader'@'%' IDENTIFIED BY ''",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("LOCK TABLES t READ, t WRITE", &[]).unwrap()["affectedRows"],
        0
    );
    assert_eq!(db.execute("UNLOCK TABLES", &[]).unwrap()["affectedRows"], 0);

    let analyzed = db.execute("ANALYZE TABLE t", &[]).unwrap();
    assert_eq!(
        analyzed["rows"],
        json!([{"Table":"ddl_test.t","Op":"analyze","Msg_type":"status","Msg_text":"OK"}])
    );
    assert!(db
        .execute("LOCK TABLES missing READ", &[])
        .unwrap_err()
        .starts_with("1146"));
    assert!(db
        .execute("ANALYZE TABLE missing", &[])
        .unwrap_err()
        .starts_with("1146"));

    let mut reader = db.session().unwrap();
    reader.login("reader", &[], &[]).unwrap();
    assert!(reader
        .execute("LOCK TABLES t READ", &[])
        .unwrap_err()
        .starts_with("1142"));
    assert!(reader
        .execute("ANALYZE TABLE t", &[])
        .unwrap_err()
        .starts_with("1142"));
}

#[test]
fn table_lock_state_is_session_scoped_and_resettable() {
    let mut first = Database::new();
    first.execute("CREATE TABLE t(id INT)", &[]).unwrap();
    let mut second = first.session().unwrap();
    first.execute("LOCK TABLES t WRITE", &[]).unwrap();
    second.execute("UNLOCK TABLES", &[]).unwrap();
    first.reset();
    assert_eq!(
        first.execute("UNLOCK TABLES", &[]).unwrap()["affectedRows"],
        0
    );
}

#[test]
fn read_and_write_locks_conflict_across_sessions_and_release() {
    let mut writer = Database::new();
    writer.execute("CREATE TABLE t(id INT)", &[]).unwrap();
    let mut reader = writer.session().unwrap();
    writer.execute("LOCK TABLES t WRITE", &[]).unwrap();
    assert!(reader
        .execute("SELECT * FROM t", &[])
        .unwrap_err()
        .starts_with("1205"));
    writer.execute("UNLOCK TABLES", &[]).unwrap();
    assert_eq!(
        reader.execute("SELECT * FROM t", &[]).unwrap()["rows"],
        json!([])
    );

    writer.execute("LOCK TABLES t READ", &[]).unwrap();
    assert!(writer
        .execute("INSERT INTO t VALUES (1)", &[])
        .unwrap_err()
        .starts_with("1099"));
    assert!(reader
        .execute("INSERT INTO t VALUES (2)", &[])
        .unwrap_err()
        .starts_with("1205"));
    writer.reset();
    reader.execute("INSERT INTO t VALUES (2)", &[]).unwrap();
}

#[test]
fn locks_require_select_and_disappear_on_disconnect() {
    let mut db = Database::new();
    db.exec("CREATE TABLE t(id INT); CREATE USER 'locker'@'%' IDENTIFIED BY ''; GRANT LOCK TABLES ON *.* TO 'locker'@'%'",false).unwrap();
    let mut locker = db.session().unwrap();
    locker.login("locker", &[], &[]).unwrap();
    assert!(locker
        .execute("LOCK TABLES t WRITE", &[])
        .unwrap_err()
        .starts_with("1142"));
    db.execute("GRANT SELECT ON *.* TO 'locker'@'%'", &[])
        .unwrap();
    locker.execute("LOCK TABLES t WRITE", &[]).unwrap();
    assert!(locker
        .execute("ANALYZE TABLE t", &[])
        .unwrap_err()
        .starts_with("1142"));
    assert!(db
        .execute("SELECT * FROM t", &[])
        .unwrap_err()
        .starts_with("1205"));
    drop(locker);
    db.execute("INSERT INTO t VALUES (1)", &[]).unwrap();
}

#[test]
fn isolation_is_frozen_at_begin_for_range_locks() {
    let mut a = Database::new();
    a.execute("CREATE TABLE ranges(id INT PRIMARY KEY)", &[])
        .unwrap();
    let mut b = a.session().unwrap();
    let lock = "SELECT * FROM ranges WHERE id>1 FOR UPDATE";
    a.exec(
        "BEGIN; SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED",
        false,
    )
    .unwrap();
    a.execute(lock, &[]).unwrap();
    assert!(b
        .execute("INSERT INTO ranges VALUES(2)", &[])
        .unwrap_err()
        .starts_with("1205"));
    a.exec(
        "ROLLBACK; BEGIN; SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ",
        false,
    )
    .unwrap();
    a.execute(lock, &[]).unwrap();
    b.execute("INSERT INTO ranges VALUES(2)", &[]).unwrap();
    a.execute("ROLLBACK", &[]).unwrap();
    a.exec(
        "SET TRANSACTION ISOLATION LEVEL READ COMMITTED; BEGIN",
        false,
    )
    .unwrap();
    a.execute(lock, &[]).unwrap();
    b.execute("INSERT INTO ranges VALUES(3)", &[]).unwrap();
    a.exec("COMMIT; BEGIN", false).unwrap();
    a.execute(lock, &[]).unwrap();
    assert!(b
        .execute("INSERT INTO ranges VALUES(4)", &[])
        .unwrap_err()
        .starts_with("1205"));
}

#[test]
fn one_shot_read_only_respects_boundaries_and_reset() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE t(id INT); set transaction read only; SELECT 1",
        false,
    )
    .unwrap();
    let insert = "INSERT INTO t VALUES(1)";
    let denied = |db: &mut Database| {
        assert!(db
            .execute(insert, &[])
            .unwrap_err()
            .starts_with("1792 25006"))
    };
    denied(&mut db);
    db.execute("SELECT * FROM t", &[]).unwrap();
    db.execute(insert, &[]).unwrap();
    db.exec(
        "START TRANSACTION READ ONLY; SET SESSION TRANSACTION READ WRITE",
        false,
    )
    .unwrap();
    denied(&mut db);
    db.execute("ROLLBACK AND CHAIN", &[]).unwrap();
    denied(&mut db);
    db.execute("ROLLBACK", &[]).unwrap();
    db.execute(insert, &[]).unwrap();
    db.exec(
        "SET SESSION TRANSACTION READ ONLY; SET TRANSACTION ISOLATION LEVEL READ COMMITTED",
        false,
    )
    .unwrap();
    db.reset();
    db.execute(insert, &[]).unwrap();
    assert_eq!(
        db.execute(
            "SELECT @@transaction_read_only AS ro,@@transaction_isolation AS iso",
            &[]
        )
        .unwrap()["rows"],
        json!([{"ro":0,"iso":"REPEATABLE-READ"}])
    );
}

#[test]
fn dirty_reads_combine_writers_without_publishing_their_rows() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE rows_t(i INT PRIMARY KEY, n INT); INSERT INTO rows_t VALUES(1,1),(2,2),(3,3)",
        false,
    )
    .unwrap();
    let mut a = db.session().unwrap();
    let mut b = db.session().unwrap();
    let mut reader = db.session().unwrap();
    let view = |c: &mut Database| {
        c.execute("SELECT n FROM rows_t ORDER BY i", &[]).unwrap()["rows"].clone()
    };
    a.exec("BEGIN; UPDATE rows_t SET n=10 WHERE i=1", false)
        .unwrap();
    b.exec("BEGIN; UPDATE rows_t SET n=20 WHERE i=2", false)
        .unwrap();
    reader.exec("SET TRANSACTION ISOLATION LEVEL READ UNCOMMITTED; BEGIN; UPDATE rows_t SET n=30 WHERE i=3",false).unwrap();
    assert_eq!(view(&mut reader), json!([{"n":10},{"n":20},{"n":30}]));
    assert_eq!(view(&mut db), json!([{"n":1},{"n":2},{"n":3}]));
    drop(a);
    assert_eq!(view(&mut reader), json!([{"n":1},{"n":20},{"n":30}]));
    reader.execute("COMMIT", &[]).unwrap();
    assert_eq!(view(&mut db), json!([{"n":1},{"n":2},{"n":30}]));
    b.execute("ROLLBACK", &[]).unwrap();
    assert_eq!(view(&mut reader), view(&mut db));
}

#[test]
fn serializable_range_locks_survive_session_default_changes() {
    let mut a = Database::new();
    a.execute("CREATE TABLE tasks(i INT PRIMARY KEY)", &[])
        .unwrap();
    let mut b = a.session().unwrap();
    a.exec("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE; BEGIN; SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED",false).unwrap();
    a.execute(
        "SELECT VARIABLE_NAME FROM performance_schema.session_variables",
        &[],
    )
    .unwrap();
    a.execute("SELECT i FROM tasks WHERE i>=10", &[]).unwrap();
    assert!(b
        .execute("INSERT INTO tasks VALUES(11)", &[])
        .unwrap_err()
        .starts_with("1205"));
    a.execute("COMMIT", &[]).unwrap();
    b.execute("INSERT INTO tasks VALUES(11)", &[]).unwrap();
    a.exec("BEGIN; SELECT * FROM tasks", false).unwrap();
    b.execute("UPDATE tasks SET i=12 WHERE i=11", &[]).unwrap();
    assert_eq!(
        a.execute("SELECT i FROM tasks", &[]).unwrap()["rows"],
        json!([{"i":12}])
    );
}
