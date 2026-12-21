use mylite::Database;
use serde_json::json;

#[test]
fn indexed_and_scanned_branches_agree_after_mutations() {
    let mut scan = Database::new();
    scan.execute(
        "CREATE TABLE samples (id INT PRIMARY KEY, bucket INT, payload VARCHAR(8))",
        &[],
    )
    .unwrap();
    let mut indexed = scan.fork();
    indexed
        .execute("CREATE INDEX lookup_bucket ON samples (bucket)", &[])
        .unwrap();
    for i in 0..100 {
        for db in [&mut scan, &mut indexed] {
            db.execute(
                "INSERT INTO samples VALUES (?, ?, NULL)",
                &[json!(i), json!(i % 7)],
            )
            .unwrap();
        }
    }
    let snapshot = indexed.fork();
    for step in 0..32 {
        let statement = if step % 5 == 0 {
            "DELETE FROM samples WHERE bucket = ?"
        } else {
            "UPDATE samples SET bucket = bucket + 1 WHERE bucket = ?"
        };
        let args = [json!(step % 11)];
        assert_eq!(
            scan.execute(statement, &args).unwrap(),
            indexed.execute(statement, &args).unwrap()
        );
        for bucket in 0..14 {
            let read = "SELECT id FROM samples WHERE bucket = ? ORDER BY id";
            let params = [json!(bucket)];
            assert_eq!(
                scan.execute(read, &params).unwrap(),
                indexed.execute(read, &params).unwrap()
            );
        }
    }
    assert_eq!(
        snapshot
            .fork()
            .execute("SELECT COUNT(*) AS n FROM samples", &[])
            .unwrap(),
        json!({"rows":[{"n":100}]})
    );
}

#[test]
fn update_rollback_restores_index_and_rows() {
    let mut db = Database::new();
    db.execute(
        "CREATE TABLE balances (id INT PRIMARY KEY, balance INT UNIQUE)",
        &[],
    )
    .unwrap();
    db.execute("INSERT INTO balances VALUES (1, 5), (2, 2147483647)", &[])
        .unwrap();
    assert!(db
        .execute("UPDATE balances SET balance = balance + 1", &[])
        .is_err());
    assert_eq!(
        db.execute("SELECT id FROM balances WHERE balance = 5", &[])
            .unwrap(),
        json!({"rows":[{"id":1}]})
    );
    assert_eq!(
        db.execute("SELECT id FROM balances WHERE balance = 6", &[])
            .unwrap(),
        json!({"rows":[]})
    );
}

#[test]
fn savepoints_restore_indexed_rows_and_reset_aborts_pending_work() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE inventory (id INT PRIMARY KEY, qty INT UNIQUE);
             INSERT INTO inventory VALUES (1, 10);
             BEGIN; UPDATE inventory SET qty=5; SAVEPOINT five;
             DELETE FROM inventory; SAVEPOINT empty; ROLLBACK TO five",
        false,
    )
    .unwrap();
    assert!(db.execute("ROLLBACK TO empty", &[]).is_err());
    assert_eq!(
        db.execute("SELECT id FROM inventory WHERE qty=5", &[])
            .unwrap(),
        json!({"rows":[{"id":1}]})
    );
    db.reset();
    assert_eq!(
        db.execute("SELECT id FROM inventory WHERE qty=10", &[])
            .unwrap(),
        json!({"rows":[{"id":1}]})
    );
    assert!(db.execute("ROLLBACK TO five", &[]).is_err());
}
