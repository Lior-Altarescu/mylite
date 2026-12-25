use mylite::Database;
use serde_json::json;

fn fixture() -> Database {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE parent(id INT PRIMARY KEY,code INT UNIQUE,region_id INT NOT NULL,
        seq INT NOT NULL,n INT,UNIQUE(region_id,seq));
        INSERT INTO parent VALUES(1,NULL,1,1,10),(2,NULL,1,2,20),(3,7,2,1,30);
        CREATE TABLE child(pid INT,qty INT);
        INSERT INTO child VALUES(1,2),(1,5),(7,4)",
        false,
    )
    .unwrap();
    db
}

#[test]
fn grouping_keys_and_non_null_constraints() {
    let mut db = fixture();
    assert_eq!(
        db.execute(
            "SELECT n, COUNT(*) AS c FROM parent WHERE region_id=1
        GROUP BY seq ORDER BY n DESC",
            &[]
        )
        .unwrap()["rows"],
        json!([{"n":20,"c":1},{"n":10,"c":1}])
    );
    assert_eq!(
        db.execute(
            "SELECT n, COUNT(*) AS c FROM parent WHERE code IS NOT NULL GROUP BY code",
            &[]
        )
        .unwrap()["rows"],
        json!([{"n":30,"c":1}])
    );
    for key in ["seq", "code"] {
        assert!(db
            .execute(
                &format!("SELECT n,COUNT(*) FROM parent GROUP BY {key}"),
                &[]
            )
            .unwrap_err()
            .starts_with("1055"));
    }
}

#[test]
fn null_extended_join_keys_are_directional() {
    let mut db = fixture();
    let rows = db
        .execute(
            "SELECT c.pid,p.n,SUM(c.qty) AS total FROM child c
        LEFT JOIN parent p ON p.code=c.pid GROUP BY c.pid ORDER BY c.pid",
            &[],
        )
        .unwrap();
    assert_eq!(
        rows["rows"],
        json!([{"pid":1,"n":null,"total":"7"},{"pid":7,"n":30,"total":"4"}])
    );
    assert!(db
        .execute(
            "SELECT p.n, COUNT(*) FROM parent p LEFT JOIN child c
        ON c.pid=p.id GROUP BY c.pid",
            &[]
        )
        .unwrap_err()
        .starts_with("1055"));
}

#[test]
fn empty_implicit_group_and_mode_changes() {
    let mut db = fixture();
    assert_eq!(
        db.execute(
            "SELECT n,n+1 AS v,COUNT(*) AS c FROM parent WHERE id=999",
            &[]
        )
        .unwrap()["rows"],
        json!([{"n":null,"v":null,"c":0}])
    );
    let sql = "SELECT n,COUNT(*) AS c FROM parent WHERE id=?";
    assert!(db
        .execute(sql, &[json!(1)])
        .unwrap_err()
        .starts_with("1140"));
    db.execute("SET sql_mode=''", &[]).unwrap();
    assert_eq!(
        db.execute(sql, &[json!(1)]).unwrap()["rows"],
        json!([{"n":10,"c":1}])
    );
    db.execute("SET sql_mode='ONLY_FULL_GROUP_BY'", &[])
        .unwrap();
    assert!(db
        .execute(sql, &[json!(1)])
        .unwrap_err()
        .starts_with("1140"));
}

#[test]
fn selected_positions_and_computed_keys() {
    let mut db = fixture();
    for key in ["(1)", "bucket", "region_id+1"] {
        let sql = format!(
            "SELECT region_id+1 AS bucket,COUNT(*) AS c FROM parent
            GROUP BY {key} HAVING c>0 ORDER BY 2 DESC"
        );
        assert_eq!(
            db.execute(&sql, &[]).unwrap()["rows"],
            json!([{"bucket":2,"c":2},{"bucket":3,"c":1}])
        );
    }
    assert_eq!(
        db.execute(
            "SELECT n FROM parent ORDER BY ?,1 DESC LIMIT ?",
            &[json!(1), json!(2)]
        )
        .unwrap()["rows"],
        json!([{"n":30},{"n":20}])
    );
    assert_eq!(
        db.execute(
            "SELECT COUNT(*) AS c FROM parent WHERE id<0 GROUP BY -1",
            &[]
        )
        .unwrap()["rows"],
        json!([])
    );
}

#[test]
fn hidden_columns_do_not_extend_ordinals() {
    let mut db = fixture();
    for (query, code) in [
        ("SELECT n FROM parent ORDER BY id,2", "1054"),
        (
            "SELECT n FROM parent GROUP BY 1 HAVING COUNT(*)>0 ORDER BY 2",
            "1054",
        ),
        ("SELECT n,SUM(id) AS s FROM parent GROUP BY s", "1056"),
        (
            "SELECT region_id AS seq,COUNT(*) AS c FROM parent GROUP BY seq",
            "1055",
        ),
        ("SELECT n+1 AS x FROM parent GROUP BY 1 ORDER BY n", "1055"),
    ] {
        assert!(
            db.execute(query, &[]).unwrap_err().starts_with(code),
            "{query}"
        );
    }
}
