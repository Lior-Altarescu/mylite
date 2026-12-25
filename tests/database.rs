use mylite::Database;
use serde_json::json;
#[test]
fn statement_ids_are_session_bound_and_never_reused_after_reset() {
    let mut db = Database::new();
    let id = db.prepare("SELECT '?' AS literal, ? AS v").unwrap();
    assert_eq!(db.parameter_count(id).unwrap(), 1);
    assert_eq!(
        db.execute_prepared(id, &[json!("x';DROP TABLE t")], false)
            .unwrap()["rows"][0]["v"],
        "x';DROP TABLE t"
    );
    assert!(db.fork().execute_prepared(id, &[json!(1)], false).is_err());
    assert!(db
        .execute_prepared(id, &[], false)
        .unwrap_err()
        .starts_with("1210"));
    db.reset();
    let new = db.prepare("SELECT 1 AS n").unwrap();
    assert_ne!(id, new);
    assert!(db
        .execute_prepared(id, &[json!(1)], false)
        .unwrap_err()
        .starts_with("1243"));
    db.release(new).unwrap();
}
#[test]
fn concurrent_inserts_and_savepoints_survive_rebase() {
    let mut a = Database::new();
    a.execute(
        "CREATE TABLE t(id INT AUTO_INCREMENT PRIMARY KEY,v INT UNIQUE)",
        &[],
    )
    .unwrap();
    let mut b = a.session().unwrap();
    a.exec(
        "BEGIN;INSERT INTO t(v) VALUES(10);SAVEPOINT s;INSERT INTO t(v) VALUES(20)",
        false,
    )
    .unwrap();
    b.exec("INSERT INTO t(v) VALUES(30)", false).unwrap();
    a.exec("ROLLBACK TO s;COMMIT", false).unwrap();
    assert_eq!(
        b.execute("SELECT * FROM t ORDER BY id", &[]).unwrap()["rows"],
        json!([{"id":1,"v":10},{"id":3,"v":30}])
    );
    assert_eq!(
        b.execute("SELECT id FROM t WHERE v=20", &[]).unwrap()["rows"],
        json!([])
    );
}
#[test]
fn compound_routine_and_before_trigger_follow_view_predicate() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE t(n INT);CREATE VIEW positive AS SELECT * FROM t WHERE n>0;
 CREATE TRIGGER bump BEFORE UPDATE ON t FOR EACH ROW SET NEW.n=NEW.n+1;
 CREATE PROCEDURE fill_t(IN x INT) BEGIN INSERT INTO t VALUES(x),(-1);UPDATE positive SET n=x+1;END;
 CALL fill_t(5)",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT n FROM t ORDER BY n", &[]).unwrap()["rows"],
        json!([{"n":-1},{"n":7}])
    );
}
#[test]
fn temporal_session_settings_do_not_leak() {
    let mut a = Database::new();
    a.exec("SET time_zone='+03:00';CREATE TABLE t(ts TIMESTAMP);INSERT INTO t VALUES('2025-01-01 02:00:00')",false).unwrap();
    let mut b = a.session().unwrap();
    assert_eq!(
        b.execute("SELECT ts FROM t", &[]).unwrap()["rows"][0]["ts"],
        "2024-12-31 23:00:00"
    );
    assert_eq!(
        a.execute("SELECT ts FROM t", &[]).unwrap()["rows"][0]["ts"],
        "2025-01-01 02:00:00"
    );
}
#[test]
fn derived_json_and_correlated_queries() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE t(id INT);INSERT INTO t VALUES(1),(2),(3)",
        false,
    )
    .unwrap();
    let result = db
        .execute(
            "SELECT a.id,(SELECT COUNT(*) FROM t b WHERE b.id<a.id) AS n FROM t a ORDER BY id",
            &[],
        )
        .unwrap();
    assert_eq!(result["rows"][2]["n"], 2);
    let result = db
        .execute(
            "SELECT v FROM JSON_TABLE('[1,2]','$[*]' COLUMNS(v INT PATH '$')) AS j ORDER BY v",
            &[],
        )
        .unwrap();
    assert_eq!(result["rows"], json!([{"v":1},{"v":2}]));
}
#[test]
fn like_and_truncate_do_not_affect_source() {
    let mut db = Database::new();
    db.exec("CREATE TABLE t(id INT AUTO_INCREMENT PRIMARY KEY);INSERT INTO t VALUES(NULL);CREATE TABLE u LIKE t;INSERT INTO u VALUES(NULL);TRUNCATE TABLE u",false).unwrap();
    assert_eq!(
        db.execute("INSERT INTO u VALUES(NULL)", &[]).unwrap()["insertId"],
        1
    );
    assert_eq!(
        db.execute("INSERT INTO t VALUES(NULL)", &[]).unwrap()["insertId"],
        2
    );
}

#[test]
fn schema_database_aliases_alter_defaults_and_show_create() {
    let mut db = Database::new();
    db.exec(
        "CREATE SCHEMA `quoted schema` DEFAULT CHARACTER SET utf8mb4 DEFAULT COLLATE utf8mb4_unicode_ci;
         ALTER DATABASE `quoted schema` DEFAULT COLLATE utf8mb4_bin;
         CREATE TABLE `quoted schema`.items(id INT)",
        false,
    )
    .unwrap();
    let shown = db
        .execute("SHOW CREATE SCHEMA `quoted schema`", &[])
        .unwrap();
    assert_eq!(shown["rows"][0]["Database"], "quoted schema");
    assert_eq!(
        shown["rows"][0]["Create Database"],
        "CREATE DATABASE `quoted schema` /*!40100 DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_bin */"
    );
    assert_eq!(
        db.execute(
            "SELECT DEFAULT_CHARACTER_SET_NAME, DEFAULT_COLLATION_NAME FROM information_schema.SCHEMATA WHERE SCHEMA_NAME='quoted schema'",
            &[],
        )
        .unwrap()["rows"],
        json!([{"DEFAULT_CHARACTER_SET_NAME":"utf8mb4","DEFAULT_COLLATION_NAME":"utf8mb4_bin"}])
    );
    let database_form = db
        .execute("SHOW CREATE DATABASE `quoted schema`", &[])
        .unwrap();
    assert_eq!(database_form, shown);
    assert_eq!(
        db.execute(
            "SELECT TABLE_COLLATION FROM information_schema.TABLES WHERE TABLE_SCHEMA='quoted schema' AND TABLE_NAME='items'",
            &[],
        )
        .unwrap()["rows"][0]["TABLE_COLLATION"],
        "utf8mb4_bin"
    );
    assert!(db
        .execute("ALTER SCHEMA missing DEFAULT CHARACTER SET utf8mb4", &[])
        .is_err());
    assert!(db
        .execute(
            "ALTER DATABASE `quoted schema` DEFAULT CHARACTER SET nope",
            &[]
        )
        .is_err());
    assert_eq!(
        db.execute("SHOW CREATE DATABASE `quoted schema`", &[])
            .unwrap(),
        shown,
        "failed ALTER must leave schema metadata unchanged"
    );
    assert!(db
        .execute("CREATE SCHEMA bad DEFAULT CHARACTER SET nope", &[])
        .is_err());
    assert_eq!(
        db.execute("SHOW DATABASES", &[]).unwrap()["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["Database"] == "bad"),
        false,
        "failed CREATE must not publish a schema"
    );
    let mut session = db.session().unwrap();
    session
        .execute(
            "ALTER SCHEMA `quoted schema` DEFAULT COLLATE utf8mb4_0900_ai_ci",
            &[],
        )
        .unwrap();
    assert_eq!(
        db.execute("SHOW CREATE DATABASE `quoted schema`", &[]).unwrap()["rows"][0]["Create Database"],
        "CREATE DATABASE `quoted schema` /*!40100 DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci */"
    );
    db.execute("DROP DATABASE `quoted schema`", &[]).unwrap();
    assert!(db
        .execute("SHOW CREATE SCHEMA `quoted schema`", &[])
        .is_err());
}

#[test]
fn schema_defaults_survive_replication_image_install() {
    let mut source = Database::new();
    source
        .exec(
            "CREATE DATABASE replicated DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci",
            false,
        )
        .unwrap();
    let mut replica = Database::new();
    let mut connection = replica.session().unwrap();
    connection.apply_commit(&source).unwrap();
    assert_eq!(
        connection
            .execute("SHOW CREATE DATABASE replicated", &[])
            .unwrap()["rows"][0]["Create Database"],
        "CREATE DATABASE `replicated` /*!40100 DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci */"
    );
}

#[test]
fn schema_collation_and_explicit_table_charset_are_independent() {
    let mut db = Database::new();
    db.exec(
        "CREATE SCHEMA s COLLATE latin1_swedish_ci;
        CREATE SCHEMA IF NOT EXISTS s CHARSET utf8mb4;
        CREATE TABLE s.a(id INT);
        CREATE TABLE s.b(id INT) DEFAULT CHARSET=utf8mb4",
        false,
    )
    .unwrap();
    assert_eq!(db.execute("SELECT TABLE_COLLATION AS c FROM information_schema.TABLES WHERE TABLE_SCHEMA='s' ORDER BY TABLE_NAME",&[]).unwrap()["rows"],
        json!([{"c":"latin1_swedish_ci"},{"c":"utf8mb4_0900_ai_ci"}]));
    for sql in [
        "ALTER SCHEMA s DEFAULT",
        "CREATE DATABASE x DEFAULT",
        "SHOW CREATE SCHEMA s extra",
        "ALTER SCHEMA s CHARSET ascii COLLATE utf8mb4_bin",
    ] {
        assert!(db.execute(sql, &[]).is_err(), "{sql}");
    }
}

#[test]
fn nested_view_checks_keep_base_column_positions_and_atomic_updates() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE quantities(id INT PRIMARY KEY, internal INT DEFAULT 42, n INT);
         CREATE VIEW positive AS SELECT n AS qty,id FROM quantities WHERE n>0;
         CREATE VIEW bounded AS SELECT id AS k,qty FROM positive WHERE qty<10 WITH CHECK OPTION;
         INSERT INTO bounded VALUES(1,3),(2,8)",
        false,
    )
    .unwrap();
    let edit = db
        .prepare("UPDATE bounded SET qty=qty+? WHERE k>0")
        .unwrap();
    assert!(db
        .execute_prepared(edit, &[json!(3)], false)
        .unwrap_err()
        .starts_with("1369"));
    db.execute_prepared(edit, &[json!(1)], false).unwrap();
    assert!(db
        .execute("UPDATE bounded SET qty=internal", &[])
        .unwrap_err()
        .starts_with("1054"));
    assert_eq!(
        db.execute("SELECT * FROM quantities ORDER BY id", &[])
            .unwrap()["rows"],
        json!([{"id":1,"internal":42,"n":4},{"id":2,"internal":42,"n":9}])
    );
}

#[test]
fn table_and_log_publication_wait_for_the_same_snapshot() {
    use std::{cell::Cell, fs, rc::Rc};
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).unwrap();
    let path = std::env::temp_dir().join(format!("mylite-atomic-{:x}", u128::from_ne_bytes(nonce)));
    fs::create_dir(&path).unwrap();
    let dir = path.to_str().unwrap();
    let mut db = Database::new();
    assert!(!db.open_table_store(dir).unwrap());
    db.execute("CREATE TABLE t(id INT PRIMARY KEY)", &[])
        .unwrap();
    db.save_initial_tables().unwrap();
    let mut writer = db.session().unwrap();
    let before = fs::read(path.join("mylitedb-tables-v1.json")).unwrap();
    let revision = db.committed_revision();
    db.install_log_encoder(Box::new(
        |_, _, _, _, _| Err("test encoding failure".into()),
    ))
    .unwrap();
    assert_eq!(
        writer.execute("INSERT INTO t VALUES(1)", &[]).unwrap_err(),
        "test encoding failure"
    );
    assert_eq!(db.committed_revision(), revision);
    assert_eq!(
        fs::read(path.join("mylitedb-tables-v1.json")).unwrap(),
        before
    );

    let published = Rc::new(Cell::new(false));
    let flag = published.clone();
    db.install_log_encoder(Box::new(move |_, ids, _, seq, _| {
        assert_eq!(seq, 1);
        let completed = flag.clone();
        Ok(mylite::PreparedLog {
            archive: json!({"executed":ids.text(),"marker":"committed"}),
            publish: Box::new(move || completed.set(true)),
        })
    }))
    .unwrap();
    #[cfg(unix)]
    {
        let away = path.with_extension("unavailable");
        fs::rename(&path, &away).unwrap();
        let failed = writer.execute("INSERT INTO t VALUES(2)", &[]);
        fs::rename(&away, &path).unwrap();
        assert!(failed.unwrap_err().contains("Failed to save"));
        assert!(!published.get());
        assert_eq!(db.committed_revision(), revision);
        assert!(db.saved_binlog().is_null());
        assert_eq!(
            fs::read(path.join("mylitedb-tables-v1.json")).unwrap(),
            before
        );
    }
    writer.execute("INSERT INTO t VALUES(3)", &[]).unwrap();
    assert!(published.get());
    drop(writer);
    drop(db);
    let mut opened = Database::new();
    assert!(opened.open_table_store(dir).unwrap());
    assert_eq!(opened.saved_binlog()["marker"], "committed");
    assert_eq!(
        opened.execute("SELECT * FROM t", &[]).unwrap()["rows"],
        json!([{"id":3}])
    );
    drop(opened);
    fs::remove_dir_all(path).unwrap();
}
