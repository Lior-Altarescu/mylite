use mylite::Database;
use serde_json::json;

#[test]
fn literal_metadata_tracks_session_and_reset() {
    let mut db = Database::new();
    let mut peer = db.session().unwrap();
    let sql = "SELECT COLLATION(?) AS co, COERCIBILITY(?) AS rank_value";
    let args = [json!("abc"), json!("abc")];
    let default = json!([{"co":"utf8mb4_0900_ai_ci","rank_value":4}]);
    peer.execute("SET NAMES utf8mb4 COLLATE utf8mb4_bin", &[])
        .unwrap();
    assert!(peer
        .execute("SET NAMES utf8mb4 COLLATE latin1_bin", &[])
        .unwrap_err()
        .contains("1253"));
    assert_eq!(
        peer.execute(sql, &args).unwrap()["rows"],
        json!([{"co":"utf8mb4_bin","rank_value":4}])
    );
    assert_eq!(db.execute(sql, &args).unwrap()["rows"], default);
    peer.reset();
    assert_eq!(peer.execute(sql, &args).unwrap()["rows"], default);
}

#[test]
fn metadata_uses_declared_type_on_the_null_side_of_a_join() {
    let mut db = Database::new();
    db.execute("CREATE TABLE l(id INT PRIMARY KEY)", &[])
        .unwrap();
    db.execute(
        "CREATE TABLE r(id INT PRIMARY KEY, label VARCHAR(10) COLLATE utf8mb4_bin)",
        &[],
    )
    .unwrap();
    db.execute("INSERT INTO l VALUES(1)", &[]).unwrap();
    let sql = "SELECT CHARSET(r.label) AS cs, COLLATION(r.label) AS co, COERCIBILITY(r.label) AS n FROM l LEFT JOIN r ON l.id=r.id";
    assert_eq!(
        db.execute(sql, &[]).unwrap()["rows"],
        json!([{"cs":"utf8mb4","co":"utf8mb4_bin","n":2}])
    );
}
