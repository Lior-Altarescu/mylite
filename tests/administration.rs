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

#[test]
fn trigger_ownership_uses_current_catalog_and_authorization() {
    let mut root = Database::for_version("8.4").unwrap();
    root.configure_server("root", "", 3306, 1);
    root.exec(
        "CREATE TABLE t(v INT);
         CREATE TABLE other(v INT);
         CREATE USER 'owner'@'localhost';
         GRANT TRIGGER, SELECT, UPDATE ON ddl_test.t TO 'owner'@'localhost'",
        false,
    )
    .unwrap();
    let mut owner = root.session().unwrap();
    owner.login("owner", &[], &[]).unwrap();
    owner
        .execute(
            "CREATE TRIGGER adjust BEFORE INSERT ON t FOR EACH ROW SET NEW.v=NEW.v+1",
            &[],
        )
        .unwrap();
    root.execute("INSERT INTO t VALUES(1)", &[]).unwrap();
    assert_eq!(
        root.execute("SELECT v FROM t", &[]).unwrap()["rows"][0]["v"],
        2
    );
    root.execute("DROP TRIGGER adjust", &[]).unwrap();
    root.execute(
        "CREATE TRIGGER adjust BEFORE INSERT ON other FOR EACH ROW SET NEW.v=NEW.v+1",
        &[],
    )
    .unwrap();
    // Reusing the same trigger name must not transfer DROP access to another table.
    assert!(owner
        .execute("DROP TRIGGER adjust", &[])
        .unwrap_err()
        .starts_with("1142"));
    assert_eq!(
        owner
            .execute("SELECT TRIGGER_NAME FROM information_schema.TRIGGERS", &[])
            .unwrap()["rows"],
        serde_json::json!([])
    );
    root.execute("INSERT INTO other VALUES(3)", &[]).unwrap();
    assert_eq!(
        root.execute("SELECT v FROM other", &[]).unwrap()["rows"][0]["v"],
        4
    );
}

#[test]
fn trigger_checks_access_only_for_rows_and_branches_that_execute() {
    let mut root = Database::for_version("8.4").unwrap();
    root.exec(
        "CREATE TABLE input_rows(v INT);
         CREATE TABLE allowed_log(v INT);
         CREATE TABLE restricted_log(v INT);
         CREATE USER 'writer'@'localhost';
         GRANT SELECT, TRIGGER ON ddl_test.input_rows TO 'writer'@'localhost';
         GRANT INSERT ON ddl_test.allowed_log TO 'writer'@'localhost';
         CREATE DEFINER='writer'@'localhost' TRIGGER check_branch AFTER INSERT ON input_rows FOR EACH ROW BEGIN
           DECLARE n INT DEFAULT NEW.v;
           IF n>0 THEN INSERT INTO allowed_log VALUES(n);
           ELSE INSERT INTO restricted_log VALUES(n);
           END IF;
         END;
         INSERT INTO input_rows VALUES(1)",
        false,
    ).unwrap();
    assert!(root
        .execute("INSERT INTO input_rows VALUES(2),(-1)", &[])
        .unwrap_err()
        .starts_with("1142"));
    for table in ["input_rows", "allowed_log"] {
        assert_eq!(
            root.execute(&format!("SELECT v FROM {table}"), &[])
                .unwrap()["rows"],
            serde_json::json!([{"v":1}])
        );
    }
    root.exec(
        "CREATE DEFINER='writer'@'localhost' TRIGGER delete_check BEFORE DELETE ON input_rows FOR EACH ROW
           SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='no deletes';
         DROP USER 'writer'@'localhost';
         DELETE FROM input_rows WHERE v=0",
        false,
    ).unwrap();
    assert!(root
        .execute("DELETE FROM input_rows", &[])
        .unwrap_err()
        .starts_with("1449"));
}

#[test]
fn procedure_role_and_effective_identity() {
    let mut root = Database::for_version("8.4").unwrap();
    root.configure_server("root", "", 3306, 1);
    root.exec(
        "CREATE ROLE 'writer';
         CREATE USER 'actor'@'localhost';
         CREATE TABLE saved_values(v INT);
         CREATE PROCEDURE add_value(n INT) INSERT INTO saved_values VALUES(n);
         CREATE PROCEDURE who_am_i() SELECT CURRENT_USER() AS actor, USER() AS login_name;
         GRANT EXECUTE ON PROCEDURE ddl_test.add_value TO 'writer';
         GRANT EXECUTE ON PROCEDURE ddl_test.who_am_i TO 'writer';
         GRANT 'writer' TO 'actor'@'localhost';
         SET DEFAULT ROLE 'writer' TO 'actor'@'localhost'",
        false,
    )
    .unwrap();
    let mut user = root.session().unwrap();
    user.login("actor", &[], &[]).unwrap();
    let call = user.prepare("CALL add_value(1)").unwrap();
    user.execute_prepared(call, &[], false).unwrap();
    let result = user.execute("CALL who_am_i()", &[]).unwrap();
    assert_eq!(result["rows"][0]["actor"], "root@localhost");
    assert_eq!(result["rows"][0]["login_name"], "actor@localhost");
    assert_eq!(
        user.execute("SELECT CURRENT_USER() AS actor", &[]).unwrap()["rows"][0]["actor"],
        "actor@localhost"
    );
    assert!(user
        .execute("INSERT INTO saved_values VALUES(2)", &[])
        .unwrap_err()
        .starts_with("1142"));
    user.execute("SET ROLE NONE", &[]).unwrap();
    assert!(user
        .execute_prepared(call, &[], false)
        .unwrap_err()
        .starts_with("1370"));
    user.execute("SET ROLE DEFAULT", &[]).unwrap();
    user.execute_prepared(call, &[], false).unwrap();
    root.execute(
        "REVOKE EXECUTE ON PROCEDURE ddl_test.add_value FROM 'writer'",
        &[],
    )
    .unwrap();
    assert!(user
        .execute_prepared(call, &[], false)
        .unwrap_err()
        .starts_with("1370"));
    assert_eq!(
        root.execute("SELECT * FROM saved_values", &[]).unwrap()["rows"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn delegate_only_authorized_columns_and_revoke_atomically() {
    let mut root = Database::for_version("8.4").unwrap();
    root.configure_server("root", "", 3306, 1);
    root.exec(
        "CREATE TABLE stock (id INT PRIMARY KEY, qty INT, cost INT);
         CREATE USER 'editor'@'localhost';
         CREATE USER 'reader'@'localhost';
         GRANT SELECT(id,qty) ON ddl_test.stock TO 'editor'@'localhost' WITH GRANT OPTION",
        false,
    )
    .unwrap();
    let mut editor = root.session().unwrap();
    editor.login("editor", &[], &[]).unwrap();
    let delegate =
        |cols: &str| format!("GRANT SELECT({cols}) ON ddl_test.stock TO 'reader'@'localhost'");
    assert!(editor.execute(&delegate("id,cost"), &[]).is_err());
    editor.execute(&delegate("qty"), &[]).unwrap();
    let mut reader = root.session().unwrap();
    reader.login("reader", &[], &[]).unwrap();
    assert!(reader
        .execute("SELECT id FROM stock", &[])
        .unwrap_err()
        .starts_with("1143"));
    assert!(root
        .execute(
            "REVOKE SELECT(qty,id) ON ddl_test.stock FROM 'reader'@'localhost'",
            &[]
        )
        .unwrap_err()
        .starts_with("1147"));
    reader.execute("SELECT qty FROM stock", &[]).unwrap();
    root.execute(
        "REVOKE GRANT OPTION ON ddl_test.stock FROM 'editor'@'localhost'",
        &[],
    )
    .unwrap();
    assert!(editor.execute(&delegate("id"), &[]).is_err());
    editor.execute("SELECT id FROM stock", &[]).unwrap();
}

#[test]
fn trigger_requires_each_referenced_old_and_new_column() {
    let mut root = Database::for_version("8.4").unwrap();
    root.configure_server("root", "", 3306, 1);
    root.exec(
        "CREATE TABLE input_values (id INT PRIMARY KEY, x INT, y INT);
         INSERT INTO input_values VALUES(1,2,3);
         CREATE USER 'adjuster'@'localhost';
         GRANT TRIGGER, SELECT(x), UPDATE(y) ON ddl_test.input_values TO 'adjuster'@'localhost';
         CREATE DEFINER='adjuster'@'localhost' TRIGGER adjust BEFORE UPDATE ON input_values
           FOR EACH ROW SET NEW.y=OLD.y+NEW.x",
        false,
    )
    .unwrap();
    let update = "UPDATE input_values SET x=4";
    assert!(root.execute(update, &[]).unwrap_err().starts_with("1143"));
    root.execute(
        "GRANT SELECT(y) ON ddl_test.input_values TO 'adjuster'@'localhost'",
        &[],
    )
    .unwrap();
    root.execute(update, &[]).unwrap();
    root.execute(
        "REVOKE UPDATE(y) ON ddl_test.input_values FROM 'adjuster'@'localhost'",
        &[],
    )
    .unwrap();
    assert!(root.execute(update, &[]).unwrap_err().starts_with("1143"));
    assert_eq!(
        root.execute("SELECT y FROM input_values", &[]).unwrap()["rows"][0]["y"],
        7
    );
}
