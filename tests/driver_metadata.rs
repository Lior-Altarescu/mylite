use mylite::Database;
use serde_json::json;

#[test]
fn schema_qualified_discovery_and_show_create_round_trip() {
    let mut db = Database::new();
    db.exec(
        "CREATE DATABASE shop;
         CREATE TABLE shop.items (id INTEGER NOT NULL AUTO_INCREMENT,
           label VARCHAR(80) DEFAULT 'a, b', price NUMERIC(9,2), PRIMARY KEY(id))",
        false,
    )
    .unwrap();
    let listing = db.execute("SHOW FULL TABLES FROM `shop`", &[]).unwrap();
    assert_eq!(
        listing["rows"],
        json!([{"Tables_in_shop":"items","Table_type":"BASE TABLE"}])
    );
    assert!(db.execute("SHOW TABLES IN missing_db", &[]).is_err());
    let ddl = db.execute("SHOW CREATE TABLE shop.items", &[]).unwrap();
    assert_eq!(ddl["columns"], json!(["Table", "Create Table"]));
    let sql = ddl["rows"][0]["Create Table"].as_str().unwrap();
    assert!(sql.contains("\n  `price` decimal(9,2)"));
    assert!(sql.contains("\n  PRIMARY KEY (`id`)"));
    db.execute("DROP TABLE shop.items", &[]).unwrap();
    db.execute(sql, &[]).unwrap();
    db.execute("INSERT INTO shop.items(price) VALUES (2.30)", &[])
        .unwrap();
    let items = db.execute("SELECT label FROM shop.items", &[]).unwrap();
    assert_eq!(items["rows"], json!([{"label":"a, b"}]));
}

#[test]
fn reflected_comments_and_fractional_seconds_track_alter() {
    let mut db = Database::new();
    db.execute(
        "CREATE TABLE times(id INT COMMENT 'owner''s ID', stamp DATETIME(3))",
        &[],
    )
    .unwrap();
    let query = "SELECT COLUMN_COMMENT,DATETIME_PRECISION FROM information_schema.COLUMNS WHERE TABLE_NAME='times' ORDER BY ORDINAL_POSITION";
    assert_eq!(
        db.execute(query, &[]).unwrap()["rows"],
        json!([
            {"COLUMN_COMMENT":"owner's ID","DATETIME_PRECISION":null},
            {"COLUMN_COMMENT":"","DATETIME_PRECISION":3}
        ])
    );
    db.execute(
        "ALTER TABLE times MODIFY COLUMN stamp DATETIME(4) COMMENT 'observed'",
        &[],
    )
    .unwrap();
    assert_eq!(
        db.execute(query, &[]).unwrap()["rows"][1],
        json!({"COLUMN_COMMENT":"observed","DATETIME_PRECISION":4})
    );
    let ddl = db.execute("SHOW FULL COLUMNS FROM times", &[]).unwrap();
    assert_eq!(ddl["rows"][1]["Comment"], "observed");
}

#[test]
fn jdbc_result_charset_is_scoped_to_one_session() {
    let mut db = Database::new();
    let mut peer = db.session().unwrap();
    let query = "SELECT @@character_set_results AS cs";
    peer.execute("SET character_set_results = NULL", &[])
        .unwrap();
    assert_eq!(
        peer.execute(query, &[]).unwrap()["rows"],
        json!([{"cs":null}])
    );
    assert_eq!(db.execute(query, &[]).unwrap()["rows"][0]["cs"], "utf8mb4");
    peer.execute("SET NAMES utf8mb4", &[]).unwrap();
    assert_eq!(
        peer.execute(query, &[]).unwrap()["rows"][0]["cs"],
        "utf8mb4"
    );
    peer.execute("SET @@session.character_set_results = NULL", &[])
        .unwrap();
    peer.reset();
    assert_eq!(
        peer.execute(query, &[]).unwrap()["rows"][0]["cs"],
        "utf8mb4"
    );
}

#[test]
fn compound_index_cardinality_counts_distinct_prefixes() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE groups_idx(team INT, member INT, KEY by_team(team, member));
         INSERT INTO groups_idx VALUES(1,1),(1,2),(1,2),(2,1)",
        false,
    )
    .unwrap();
    let stats = db
        .execute(
            "SELECT COLLATION, CARDINALITY FROM information_schema.STATISTICS
         WHERE TABLE_NAME='groups_idx' ORDER BY SEQ_IN_INDEX",
            &[],
        )
        .unwrap();
    assert_eq!(
        stats["rows"],
        json!([
            {"COLLATION":"A","CARDINALITY":2},
            {"COLLATION":"A","CARDINALITY":3}
        ])
    );
    let show = db.execute("SHOW INDEX FROM groups_idx", &[]).unwrap();
    assert_eq!(show["rows"][0]["Cardinality"], 2);
    assert_eq!(show["rows"][1]["Cardinality"], 3);
}
