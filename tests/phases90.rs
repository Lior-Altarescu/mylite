use mylite::Database;
use serde_json::json;

fn read(db: &mut Database) -> i64 {
    db.execute("SELECT n FROM item WHERE id=1", &[]).unwrap()["rows"][0]["n"]
        .as_i64()
        .unwrap()
}

#[test]
fn isolation_override_is_consumed_once_and_preserved_by_chain() {
    let mut a = Database::new();
    a.exec(
        "CREATE TABLE item(id INT PRIMARY KEY,n INT); INSERT INTO item VALUES(1,0)",
        false,
    )
    .unwrap();
    let mut b = a.session().unwrap();
    a.exec("SET TRANSACTION ISOLATION LEVEL READ COMMITTED; BEGIN", false)
        .unwrap();
    assert_eq!(read(&mut a), 0);
    b.execute("UPDATE item SET n=1", &[]).unwrap();
    assert_eq!(read(&mut a), 1);
    assert!(a
        .execute("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ", &[])
        .unwrap_err()
        .starts_with("1568"));
    a.execute("COMMIT AND CHAIN", &[]).unwrap();
    assert_eq!(read(&mut a), 1);
    b.execute("UPDATE item SET n=2", &[]).unwrap();
    assert_eq!(read(&mut a), 2);
    a.exec("ROLLBACK; BEGIN", false).unwrap();
    assert_eq!(read(&mut a), 2);
    b.execute("UPDATE item SET n=3", &[]).unwrap();
    assert_eq!(read(&mut a), 2);
}

#[test]
fn reset_releases_metadata_and_invalidates_handles_without_switching_schema() {
    let mut a = Database::new();
    a.exec(
        "CREATE DATABASE shop; USE shop; CREATE TABLE item(id INT PRIMARY KEY,n INT)",
        false,
    )
    .unwrap();
    let mut b = a.session().unwrap();
    a.exec("BEGIN; INSERT INTO item VALUES(1,1)", false).unwrap();
    let id = a.prepare("SELECT n FROM item").unwrap();
    let ddl = "ALTER TABLE shop.item ADD COLUMN label VARCHAR(8)";
    assert!(b.execute(ddl, &[]).unwrap_err().starts_with("1205"));
    a.reset_connection();
    b.execute(ddl, &[]).unwrap();
    assert!(a.parameter_count(id).is_err());
    assert_eq!(a.execute("SELECT label FROM item", &[]).unwrap()["rows"], json!([]));
}

#[test]
fn create_view_commits_pending_writes_in_shared_sessions() {
    let mut a = Database::new();
    a.execute("CREATE TABLE item(id INT PRIMARY KEY,n INT)", &[]).unwrap();
    let mut b = a.session().unwrap();
    a.exec(
        "BEGIN; INSERT INTO item VALUES(1,42); CREATE VIEW saved AS SELECT n FROM item; ROLLBACK",
        false,
    )
    .unwrap();
    assert_eq!(read(&mut b), 42);
    assert_eq!(b.execute("SELECT n FROM saved", &[]).unwrap()["rows"], json!([{"n":42}]));
}

#[test]
fn manual_commit_override_ends_at_rollback_and_reset_clears_pending_mode() {
    let mut a = Database::new();
    a.exec(
        "CREATE TABLE item(id INT PRIMARY KEY,n INT); INSERT INTO item VALUES(1,0)",
        false,
    )
    .unwrap();
    let mut b = a.session().unwrap();
    a.exec(
        "SET autocommit=0; SET TRANSACTION ISOLATION LEVEL READ COMMITTED",
        false,
    )
    .unwrap();
    assert_eq!(read(&mut a), 0);
    b.execute("UPDATE item SET n=1", &[]).unwrap();
    assert_eq!(read(&mut a), 1);
    a.execute("ROLLBACK", &[]).unwrap();
    assert_eq!(read(&mut a), 1);
    b.execute("UPDATE item SET n=2", &[]).unwrap();
    assert_eq!(read(&mut a), 1);
    a.exec("ROLLBACK; SET TRANSACTION ISOLATION LEVEL READ COMMITTED", false)
        .unwrap();
    a.reset();
    a.execute("BEGIN", &[]).unwrap();
    assert_eq!(read(&mut a), 2);
    b.execute("UPDATE item SET n=3", &[]).unwrap();
    assert_eq!(read(&mut a), 2);
}

#[test]
fn autocommit_consumes_override_without_changing_session_default() {
    let mut a = Database::new();
    a.exec(
        "CREATE TABLE item(id INT PRIMARY KEY,n INT); INSERT INTO item VALUES(1,0)",
        false,
    )
    .unwrap();
    let mut b = a.session().unwrap();
    a.execute("SET TRANSACTION ISOLATION LEVEL READ COMMITTED", &[])
        .unwrap();
    assert_eq!(read(&mut a), 0);
    a.execute("BEGIN", &[]).unwrap();
    assert_eq!(read(&mut a), 0);
    b.execute("UPDATE item SET n=1", &[]).unwrap();
    assert_eq!(read(&mut a), 0);
}
