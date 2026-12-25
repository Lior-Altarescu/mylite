use mylite::Database;

#[test]
fn foreign_key_ddl_requires_references_on_parent() {
    let mut db = Database::for_version("8.4").unwrap();
    db.configure_server("root", "", 3306, 1);
    db.exec(
        "CREATE TABLE parent_ref(id INT PRIMARY KEY);
         CREATE TABLE child_ref(pid INT);
         CREATE USER 'builder'@'%' IDENTIFIED BY '';
         GRANT CREATE, ALTER, INSERT ON ddl_test.* TO 'builder'@'%';",
        false,
    )
    .unwrap();
    let mut builder = db.session().unwrap();
    builder.login("builder", &[], &[]).unwrap();

    assert!(builder
        .execute(
            "CREATE TABLE new_child(pid INT, FOREIGN KEY(pid) REFERENCES parent_ref(id))",
            &[]
        )
        .unwrap_err()
        .starts_with("1142"));
    assert!(builder.execute(
        "ALTER TABLE child_ref ADD CONSTRAINT child_parent FOREIGN KEY(pid) REFERENCES parent_ref(id)",
        &[]
    ).unwrap_err().starts_with("1142"));

    db.execute(
        "GRANT REFERENCES(id) ON ddl_test.parent_ref TO 'builder'@'%'",
        &[],
    )
    .unwrap();
    assert!(builder
        .execute(
            "CREATE TABLE new_child(pid INT, FOREIGN KEY(pid) REFERENCES parent_ref(id))",
            &[]
        )
        .unwrap_err()
        .starts_with("1142"));
    db.execute(
        "GRANT REFERENCES ON ddl_test.parent_ref TO 'builder'@'%'",
        &[],
    )
    .unwrap();
    builder
        .execute(
            "CREATE TABLE new_child(pid INT, FOREIGN KEY(pid) REFERENCES parent_ref(id))",
            &[],
        )
        .unwrap();
    builder.execute(
        "ALTER TABLE child_ref ADD CONSTRAINT child_parent FOREIGN KEY(pid) REFERENCES parent_ref(id)",
        &[],
    ).unwrap();
}
