use mylite::Database;
#[test]
fn accounts_and_processes() {
    let mut root = Database::for_version("8.4").unwrap();
    assert!(Database::for_version("8.0").is_err());
    root.configure_server("root", "", 3306, 1);
    root.exec("CREATE USER 'reader'@'%' IDENTIFIED BY ''; GRANT SELECT, INSERT ON ddl_test.* TO 'reader'@'%'; CREATE TABLE t(id INT PRIMARY KEY)",false).unwrap();
    let mut c = root.session().unwrap();
    c.login("reader", &[], &[]).unwrap();
    c.execute("INSERT INTO t VALUES (1)", &[]).unwrap();
    c.execute("SELECT * FROM t", &[]).unwrap();
    c.execute("START TRANSACTION", &[]).unwrap();
    assert_eq!(
        root.execute(
            "SELECT trx_mysql_thread_id FROM information_schema.INNODB_TRX",
            &[]
        )
        .unwrap()["rows"][0]["trx_mysql_thread_id"],
        c.session_identifier()
    );
    c.execute("ROLLBACK", &[]).unwrap();
    root.execute("SET GLOBAL read_only=ON", &[]).unwrap();
    assert!(c
        .execute("INSERT INTO t VALUES(2)", &[])
        .unwrap_err()
        .starts_with("1290"));
    root.execute("SET @@global.read_only=0", &[]).unwrap();
    let id = c.prepare("SELECT * FROM t").unwrap();
    root.execute("REVOKE SELECT ON ddl_test.* FROM 'reader'@'%'", &[])
        .unwrap();
    assert!(c.execute_prepared(id, &[], false).is_err());
    assert!(c.execute("SELECT * FROM mysql.user", &[]).is_err());
    for sql in [
        "SHOW GRANTS FOR 'reader'@'%'",
        "SELECT User,Host FROM mysql.user",
        "SELECT * FROM performance_schema.threads",
        "SHOW GLOBAL STATUS LIKE 'Threads_connected'",
        "SELECT @@GLOBAL.read_only",
        "SHOW GLOBAL VARIABLES LIKE 'read_only'",
    ] {
        assert!(
            !root.execute(sql, &[]).unwrap()["rows"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{sql}"
        );
    }
}

#[test]
fn text_widths_are_bytes() {
    let mut db = Database::new();
    db.execute(
        "CREATE TABLE widths(t TINYTEXT, m MEDIUMTEXT, l LONGTEXT)",
        &[],
    )
    .unwrap();
    let max = "猫".repeat(85);
    let long = "x".repeat(70000);
    db.execute(
        "INSERT INTO widths VALUES(?,?,?)",
        &[
            serde_json::json!(max),
            serde_json::json!(long),
            serde_json::json!(long),
        ],
    )
    .unwrap();
    assert!(db
        .execute(
            "INSERT INTO widths(t) VALUES (?)",
            &[serde_json::json!(max + "a")]
        )
        .unwrap_err()
        .starts_with("1406"));
    assert_eq!(
        db.execute("SELECT m FROM widths", &[]).unwrap()["rows"][0]["m"],
        long
    );
}

#[test]
fn session_roles_and_admin_option() {
    let mut db = Database::for_version("8.4").unwrap();
    db.configure_server("root", "", 3306, 1);
    db.exec("CREATE ROLE 'auditor','editor'; CREATE USER 'manager'; CREATE USER 'member'; GRANT 'auditor' TO 'manager' WITH ADMIN OPTION; GRANT 'editor' TO 'manager'; SET DEFAULT ROLE 'auditor' TO 'manager';",false).unwrap();
    let mut manager = db.session().unwrap();
    manager.login("manager", &[], &[]).unwrap();
    let roles = |db: &mut Database| {
        db.execute("SELECT CURRENT_ROLE() AS r", &[]).unwrap()["rows"][0]["r"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(roles(&mut manager), "`auditor`@`%`");
    manager.execute("GRANT 'auditor' TO 'member'", &[]).unwrap();
    assert!(manager.execute("GRANT 'editor' TO 'member'", &[]).is_err());
    manager
        .execute("SET ROLE ALL EXCEPT 'auditor'", &[])
        .unwrap();
    assert_eq!(roles(&mut manager), "`editor`@`%`");
    manager.reset();
    assert_eq!(roles(&mut manager), "`auditor`@`%`");
    assert!(manager
        .execute("SELECT * FROM mysql.role_edges", &[])
        .is_err());
    db.execute("DROP ROLE 'auditor'", &[]).unwrap();
    manager.reset();
    assert_eq!(roles(&mut manager), "NONE");
}
