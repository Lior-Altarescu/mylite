use mylite::Database;
use serde_json::json;

#[test]
fn binary_literals_and_padding_are_byte_based() {
    let mut db = Database::new();
    db.exec("CREATE TABLE b(k VARBINARY(4) PRIMARY KEY, v BINARY(4)); INSERT INTO b VALUES (X'FF00', UNHEX('ab1')), ('a','a'), ('A','A')",false).unwrap();
    let row=db.execute("SELECT HEX(k) AS k, HEX(v) AS v, OCTET_LENGTH(v) AS n, UNHEX('bad!') AS bad FROM b WHERE k=X'FF00'",&[]).unwrap();
    assert_eq!(
        row["rows"],
        json!([{"k":"FF00","v":"0AB10000","n":4,"bad":null}])
    );
    assert_eq!(
        db.execute("SELECT HEX(v) AS h FROM b WHERE k='a'", &[])
            .unwrap()["rows"],
        json!([{"h":"61000000"}])
    );
}

#[test]
fn blob_width_and_invalid_text_fail_without_partial_writes() {
    let mut db = Database::new();
    db.exec("CREATE TABLE b (id INT PRIMARY KEY, bb TINYBLOB, v VARCHAR(10)); INSERT INTO b VALUES (1, X'FF', 'ok')",false).unwrap();
    assert!(db
        .execute("UPDATE b SET bb=?", &[json!("b".repeat(256))])
        .unwrap_err()
        .starts_with("1406"));
    assert!(db
        .execute("UPDATE b SET v=X'80FF'", &[])
        .unwrap_err()
        .starts_with("1366"));
    assert_eq!(
        db.execute("SELECT HEX(bb) AS h, v FROM b", &[]).unwrap()["rows"],
        json!([{"h":"FF","v":"ok"}])
    );
}
