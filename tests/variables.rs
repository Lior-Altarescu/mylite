use mylite::Database;
use serde_json::json;

#[test]
fn max_execution_time_is_session_local_and_resets() {
    let mut a = Database::new();
    let mut b = a.session().unwrap();
    assert_eq!(
        a.execute("SELECT @@session.max_execution_time", &[])
            .unwrap()["rows"][0]["@@session.max_execution_time"],
        0
    );
    a.execute("SET SESSION max_execution_time = 20000", &[])
        .unwrap();
    assert_eq!(
        a.execute("SELECT @@max_execution_time", &[]).unwrap()["rows"][0]["@@max_execution_time"],
        20000
    );
    assert_eq!(
        b.execute("SELECT @@session.max_execution_time", &[])
            .unwrap()["rows"][0]["@@session.max_execution_time"],
        0
    );
    assert!(a
        .execute("SET @@session.max_execution_time = 4294967296", &[])
        .is_err());
    assert_eq!(
        a.execute("SELECT @@max_execution_time", &[]).unwrap()["rows"][0]["@@max_execution_time"],
        20000
    );
    a.reset();
    assert_eq!(
        a.execute("SELECT @@max_execution_time", &[]).unwrap()["rows"][0]["@@max_execution_time"],
        0
    );
}

#[test]
fn persisted_variables_apply_only_persist_and_reset_records() {
    let mut db = Database::new();
    db.execute("SET PERSIST max_connections = 200", &[])
        .unwrap();
    assert_eq!(
        db.execute("SELECT @@global.max_connections", &[]).unwrap()["rows"][0]
            ["@@global.max_connections"],
        200
    );
    db.execute("SET PERSIST_ONLY innodb_log_file_size = 1073741824", &[])
        .unwrap();
    assert_eq!(db.execute("SELECT VARIABLE_VALUE FROM performance_schema.persisted_variables WHERE VARIABLE_NAME='innodb_log_file_size'", &[]).unwrap()["rows"], json!([{"VARIABLE_VALUE":"1073741824"}]));
    assert!(db.execute("SET PERSIST port = 4406", &[]).is_err());
    assert!(db.execute("SET PERSIST max_connections = 0", &[]).is_err());
    assert_eq!(
        db.execute("SELECT @@global.max_connections", &[]).unwrap()["rows"][0]
            ["@@global.max_connections"],
        200
    );
    db.execute("RESET PERSIST IF EXISTS innodb_log_file_size", &[])
        .unwrap();
    db.execute("RESET PERSIST", &[]).unwrap();
    assert_eq!(
        db.execute("SELECT * FROM performance_schema.persisted_variables", &[])
            .unwrap()["rows"],
        json!([])
    );
}

#[test]
fn checksum_negotiation_assigns_session_variables_in_order() {
    let mut db = Database::new();
    let mut other = db.session().unwrap();
    db.execute(
        "SET @master_binlog_checksum = 'NONE', @source_binlog_checksum = @master_binlog_checksum",
        &[],
    )
    .unwrap();
    let query = "SELECT @master_binlog_checksum AS a, @source_binlog_checksum AS b";
    assert_eq!(
        db.execute(query, &[]).unwrap()["rows"][0],
        json!({"a":"NONE","b":"NONE"})
    );
    assert_eq!(
        other.execute(query, &[]).unwrap()["rows"][0],
        json!({"a":null,"b":null})
    );
    assert!(db
        .execute(
            "SET @source_binlog_checksum='bad', @@global.read_only=1",
            &[]
        )
        .is_err());
    assert_eq!(db.execute(query, &[]).unwrap()["rows"][0]["b"], "NONE");
}

#[test]
fn restart_applies_staged_settings_without_installing_unknown_zones() {
    let mut db = Database::new();
    for sql in [
        "SET GLOBAL time_zone='+03:00'",
        "SET PERSIST_ONLY time_zone='Invalid/Zone'",
        "SET PERSIST_ONLY max_execution_time=80",
    ] {
        db.execute(sql, &[]).unwrap();
    }
    db.restart_globals();
    let read = |db: &mut Database, sql: &str| db.execute(sql, &[]).unwrap()["rows"].clone();
    let settings = "SELECT @@global.time_zone AS z, @@global.max_execution_time AS t";
    assert_eq!(read(&mut db, settings), json!([{"z":"SYSTEM","t":80}]));
    assert_eq!(read(&mut db, "SELECT VARIABLE_VALUE AS v FROM performance_schema.persisted_variables WHERE VARIABLE_NAME='time_zone'"),json!([{"v":"Invalid/Zone"}]));
    let source = "SELECT VARIABLE_SOURCE AS s FROM performance_schema.variables_info WHERE VARIABLE_NAME='max_execution_time'";
    assert_eq!(read(&mut db, source), json!([{"s":"PERSISTED"}]));
    db.execute("RESET PERSIST", &[]).unwrap();
    assert_eq!(read(&mut db, settings), json!([{"z":"SYSTEM","t":80}]));
    db.restart_globals();
    assert_eq!(read(&mut db, settings), json!([{"z":"SYSTEM","t":0}]));
    assert_eq!(read(&mut db, source), json!([{"s":"COMPILED"}]));
}
