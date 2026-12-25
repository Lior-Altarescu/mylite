use mylite::Database;
use serde_json::json;

#[test]
fn epoch_conversion_is_session_local() {
    let mut db = Database::new();
    let mut peer = db.session().unwrap();
    peer.execute("SET time_zone=?", &[json!("+5:45")]).unwrap();
    let sql = "SELECT @@time_zone AS zone_name, FROM_UNIXTIME(1.250) AS local_time, UNIX_TIMESTAMP('1970-01-01 05:45:01.250') AS elapsed";
    let local =
        json!([{"zone_name":"+05:45","local_time":"1970-01-01 05:45:01.250","elapsed":"1.250"}]);
    let system = json!([{"zone_name":"SYSTEM","local_time":"1970-01-01 00:00:01.250","elapsed":"20701.250"}]);
    assert_eq!(peer.execute(sql, &[]).unwrap()["rows"], local);
    assert_eq!(db.execute(sql, &[]).unwrap()["rows"], system);
    assert!(peer
        .execute("SET time_zone='+14:01'", &[])
        .unwrap_err()
        .contains("1298"));
    assert_eq!(peer.execute(sql, &[]).unwrap()["rows"], local);
    peer.reset();
    assert_eq!(peer.execute(sql, &[]).unwrap()["rows"], system);
}

#[test]
fn datetime_offsets_preserve_the_instant_across_date_boundaries() {
    let mut db = Database::new();
    db.exec("SET time_zone='+05:30'; CREATE TABLE clocks(d DATETIME(6), t TIMESTAMP(6)); INSERT INTO clocks VALUES ('2024-02-29T23:59:59.999999-01:00','2024-02-29T23:59:59.999999-01:00'); SET time_zone='-04:00'",false).unwrap();
    assert_eq!(
        db.execute("SELECT d,t FROM clocks", &[]).unwrap()["rows"],
        json!([{"d":"2024-03-01 06:29:59.999999","t":"2024-02-29 20:59:59.999999"}])
    );
}

#[test]
fn global_default_is_copied_only_on_session_boundaries() {
    let mut db = Database::new();
    let mut early = db.session().unwrap();
    db.execute("SET GLOBAL time_zone='+2:00'", &[]).unwrap();
    let mut late = db.session().unwrap();
    let zone = |db: &mut Database| {
        db.execute("SELECT @@time_zone AS z", &[]).unwrap()["rows"][0]["z"].clone()
    };
    assert_eq!(zone(&mut early), "SYSTEM");
    assert_eq!(zone(&mut late), "+02:00");
    early.execute("SET time_zone=DEFAULT", &[]).unwrap();
    assert_eq!(zone(&mut early), "+02:00");
    let id = db.prepare("SET GLOBAL time_zone=?").unwrap();
    db.execute_prepared(id, &[json!("-4:30")], false).unwrap();
    assert!(db.execute_prepared(id, &[json!("+15:00")], false).is_err());
    late.reset();
    assert_eq!(zone(&mut late), "-04:30");
    assert_eq!(zone(&mut early), "+02:00");
    assert_eq!(zone(&mut db), "SYSTEM");
}

#[test]
fn named_zone_overlap_preserves_distinct_utc_instants() {
    let mut db = Database::new();
    db.exec("SET time_zone='America/New_York';
        CREATE TABLE t(id INT PRIMARY KEY,ts TIMESTAMP(6));
        INSERT INTO t VALUES(1,'2024-11-03 01:30:00.123456'),(2,'2024-11-03 06:30:00.123456+00:00')",false).unwrap();
    assert_eq!(
        db.execute(
            "SELECT ts,UNIX_TIMESTAMP(ts) AS instant FROM t ORDER BY id",
            &[]
        )
        .unwrap()["rows"],
        json!([
            {"ts":"2024-11-03 01:30:00.123456","instant":"1730611800.123456"},
            {"ts":"2024-11-03 01:30:00.123456","instant":"1730615400.123456"}
        ])
    );
    assert!(db
        .execute("INSERT INTO t VALUES(3,'2024-03-10 02:30:00')", &[])
        .unwrap_err()
        .contains("1292"));
    db.execute("SET time_zone='Etc/UTC'", &[]).unwrap();
    assert_eq!(
        db.execute("SELECT ts FROM t ORDER BY id", &[]).unwrap()["rows"],
        json!([
            {"ts":"2024-11-03 05:30:00.123456"},{"ts":"2024-11-03 06:30:00.123456"}
        ])
    );
}

#[test]
fn named_zone_gap_and_repeat_can_be_half_an_hour() {
    let mut db = Database::new();
    let sql = "SELECT CONVERT_TZ(?,'australia/lord_howe','UTC') AS instant";
    for (local, expected) in [
        ("2024-10-06 02:15:00.456", "2024-10-05 15:30:00.456"),
        ("2024-04-07 01:45:00", "2024-04-06 14:45:00"),
    ] {
        assert_eq!(
            db.execute(sql, &[json!(local)]).unwrap()["rows"][0]["instant"],
            expected
        );
    }
}
