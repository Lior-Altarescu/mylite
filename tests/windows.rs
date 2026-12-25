use mylite::Database;
use serde_json::json;

fn fixture() -> Database {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE samples(id INT PRIMARY KEY,k INT,n INT);
         INSERT INTO samples VALUES (1,1,7),(2,1,NULL),(3,2,4),(4,3,9)",
        false,
    )
    .unwrap();
    db
}

#[test]
fn window_peers_and_clipped_rows() {
    let mut db = fixture();
    let sql = "SELECT id, COUNT(*) OVER(ORDER BY k) AS peers,
        COUNT(n) OVER(ORDER BY id ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING) AS prior_n,
        FIRST_VALUE(n) OVER(ORDER BY id ROWS BETWEEN 1 FOLLOWING AND UNBOUNDED FOLLOWING) AS upcoming,
        LAST_VALUE(n) OVER(ORDER BY id ROWS 1 PRECEDING) AS latest
        FROM samples ORDER BY id";
    assert_eq!(
        db.execute(sql, &[]).unwrap()["rows"],
        json!([
            {"id":1,"peers":2,"prior_n":0,"upcoming":null,"latest":7},
            {"id":2,"peers":2,"prior_n":1,"upcoming":4,"latest":null},
            {"id":3,"peers":3,"prior_n":1,"upcoming":9,"latest":4},
            {"id":4,"peers":4,"prior_n":1,"upcoming":null,"latest":9}
        ])
    );
}

#[test]
fn bind_frame_offsets_before_where_and_validate_empty_inputs() {
    let mut db = fixture();
    let sql = "SELECT COUNT(*) OVER(ORDER BY id ROWS BETWEEN ? PRECEDING AND ? FOLLOWING) AS n
        FROM samples WHERE id>? ORDER BY id";
    assert_eq!(
        db.execute(sql, &[json!(0), json!(1), json!(1)]).unwrap()["rows"],
        json!([{"n":2},{"n":2},{"n":1}])
    );
    for invalid in [json!(null), json!(-1)] {
        assert!(db
            .execute(sql, &[json!(1), invalid, json!(100)])
            .unwrap_err()
            .starts_with("3586 HY000"));
    }
}

#[test]
fn named_frames_bind_once_in_definition_order() {
    let mut db = fixture();
    let sql = "SELECT id,COUNT(*) OVER near_w AS c,FIRST_VALUE(n) OVER near_w AS f,
        LAST_VALUE(n) OVER far_w AS l FROM samples WHERE id > ?
        WINDOW far_w AS (ordered_w ROWS BETWEEN CURRENT ROW AND ? FOLLOWING),
               near_w AS (ordered_w ROWS ? PRECEDING),ordered_w AS (ORDER BY id)
        ORDER BY id";
    assert_eq!(
        db.execute(sql, &[json!(1), json!(1), json!(0)]).unwrap()["rows"],
        json!([{"id":2,"c":1,"f":null,"l":4},{"id":3,"c":1,"f":4,"l":9},{"id":4,"c":1,"f":9,"l":9}])
    );
}

#[test]
fn validate_unused_windows_and_keep_names_local() {
    let mut db = fixture();
    let query = "SELECT COUNT(*) OVER w1 AS c FROM samples";
    for (defs, code) in [
        ("w1 AS (),w2 AS (w3)", "3579"),
        ("w1 AS (),w2 AS (w3),w3 AS (w2)", "3580"),
        ("w1 AS (w2),w2 AS (ROWS CURRENT ROW)", "3582"),
        ("w1 AS (),W1 AS ()", "3591"),
    ] {
        assert!(db
            .execute(&format!("{query} WINDOW {defs}"), &[])
            .unwrap_err()
            .starts_with(code));
    }
    db.execute(&format!("{query} WINDOW w1 AS ()"), &[])
        .unwrap();
    assert!(db.execute(query, &[]).unwrap_err().starts_with("3579"));
}

#[test]
fn range_offsets_use_order_values_and_preserve_null_peers() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE r(id INT PRIMARY KEY,n DECIMAL(5,2), d DATE);
        INSERT INTO r VALUES (1,NULL,NULL),(2,NULL,NULL),(3,1.50,'2024-02-29'),
        (4,2.00,'2024-03-01'),(5,2.00,'2024-03-31'),(6,3.50,'2024-04-01')",
        false,
    )
    .unwrap();
    let sql = "SELECT id,COUNT(*) OVER(w RANGE ? PRECEDING) AS c,
        COUNT(*) OVER(ORDER BY d RANGE INTERVAL 1 MONTH PRECEDING) AS dates
        FROM r WINDOW w AS (ORDER BY n DESC) ORDER BY id";
    assert_eq!(
        db.execute(sql, &[json!(0.5)]).unwrap()["rows"],
        json!([
            {"id":1,"c":2,"dates":2},{"id":2,"c":2,"dates":2},
            {"id":3,"c":3,"dates":1},{"id":4,"c":2,"dates":2},
            {"id":5,"c":2,"dates":3},{"id":6,"c":1,"dates":3}
        ])
    );
}

#[test]
fn range_types_checked_on_empty_derived_input() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE source_r(id INT, d DATETIME, label VARCHAR(20))",
        false,
    )
    .unwrap();
    for (order, bound, code) in [
        ("label", "1", "3587"),
        ("id,d", "1", "3587"),
        ("d", "1", "3588"),
        ("id", "INTERVAL 1 DAY", "3589"),
    ] {
        let sql = format!(
            "SELECT COUNT(*) OVER (ORDER BY {order} RANGE {bound} PRECEDING) AS c
            FROM (SELECT id,d,label FROM source_r) x"
        );
        assert!(db.execute(&sql, &[]).unwrap_err().starts_with(code));
    }
}

#[test]
fn rank_distributions_keep_peers_and_full_double_precision() {
    let mut db = fixture();
    let rows = db
        .execute(
            "SELECT id,PERCENT_RANK() OVER w AS p,CUME_DIST() OVER w AS c,
        NTILE(3) OVER(ORDER BY id) AS bucket FROM samples WINDOW w AS (ORDER BY k) ORDER BY id",
            &[],
        )
        .unwrap();
    assert_eq!(
        rows["rows"],
        json!([
            {"id":1,"p":0.0,"c":0.5,"bucket":1},
            {"id":2,"p":0.0,"c":0.5,"bucket":1},
            {"id":3,"p":2.0/3.0,"c":0.75,"bucket":2},
            {"id":4,"p":1.0,"c":1.0,"bucket":3}
        ])
    );
    db.exec(
        "INSERT INTO samples(id) VALUES (5),(6),(7),(8),(9),(10),(11)",
        false,
    )
    .unwrap();
    let all = db
        .execute(
            "SELECT id,CUME_DIST() OVER(ORDER BY id) AS c FROM samples ORDER BY id",
            &[],
        )
        .unwrap();
    for i in 0..11 {
        assert_eq!(all["rows"][i]["c"], json!((i + 1) as f64 / 11.0));
    }
}

#[test]
fn navigation_preserves_nulls_and_applies_defaults_only_outside_partition() {
    let mut db = fixture();
    let sql = "SELECT id,LAG(n,?,99) OVER w AS prev,LEAD(n,?,id) OVER w AS nxt,
        NTH_VALUE(n,?) OVER w AS item FROM samples WINDOW w AS
        (PARTITION BY k ORDER BY id ROWS CURRENT ROW) ORDER BY id";
    assert_eq!(
        db.execute(sql, &[json!(1), json!(1), json!(1)]).unwrap()["rows"],
        json!([
            {"id":1,"prev":99,"nxt":null,"item":7},
            {"id":2,"prev":7,"nxt":2,"item":null},
            {"id":3,"prev":99,"nxt":3,"item":4},
            {"id":4,"prev":99,"nxt":4,"item":9}
        ])
    );
    let result = db.execute(sql, &[json!(0), json!(0), json!(null)]).unwrap();
    assert_eq!(
        result["rows"][0],
        json!({"id":1,"prev":7,"nxt":7,"item":null})
    );
    for bad in [json!(-1), json!(1.5), json!(null)] {
        assert!(db
            .execute(sql, &[bad, json!(1), json!(1)])
            .unwrap_err()
            .starts_with("1210 HY000"));
    }
}

#[test]
fn navigation_evaluates_scalar_input_expressions() {
    let mut db = fixture();
    let rows = db
        .execute(
            "SELECT id,LAG(n+1,1,100) OVER(PARTITION BY k ORDER BY id) AS prev,
         LEAD(n+1,1,100) OVER(PARTITION BY k ORDER BY id) AS nxt
         FROM samples ORDER BY id",
            &[],
        )
        .unwrap();
    assert_eq!(
        rows["rows"],
        json!([
            {"id":1,"prev":100,"nxt":null},
            {"id":2,"prev":8,"nxt":100},
            {"id":3,"prev":100,"nxt":100},
            {"id":4,"prev":100,"nxt":100}
        ])
    );
}

#[test]
fn value_windows_evaluate_scalar_input_expressions() {
    let mut db = fixture();
    let rows = db.execute(
        "SELECT id,FIRST_VALUE(COALESCE(n,0)+1) OVER w AS first,
         LAST_VALUE(COALESCE(n,0)+1) OVER w AS last,
         NTH_VALUE(COALESCE(n,0)+1,3) OVER w AS third
         FROM samples WINDOW w AS (ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING)
         ORDER BY id", &[]).unwrap();
    assert_eq!(
        rows["rows"],
        json!([
            {"id":1,"first":8,"last":10,"third":5},
            {"id":2,"first":8,"last":10,"third":5},
            {"id":3,"first":8,"last":10,"third":5},
            {"id":4,"first":8,"last":10,"third":5}
        ])
    );
}

#[test]
fn grouped_windows_use_only_surviving_groups() {
    let mut db = fixture();
    let sql = "SELECT SUM(n) AS total,RANK() OVER (ORDER BY SUM(n) DESC) AS r,
        SUM(COUNT(*)) OVER w AS kept,COUNT(*) OVER () AS groups_kept
        FROM samples GROUP BY k HAVING SUM(n)>?
        WINDOW w AS (ORDER BY k ROWS ? PRECEDING) ORDER BY k";
    assert_eq!(
        db.execute(sql, &[json!(5), json!(1)]).unwrap()["rows"],
        json!([{"total":"7","r":2,"kept":"2","groups_kept":2},
               {"total":"9","r":1,"kept":"3","groups_kept":2}])
    );
    assert_eq!(
        db.execute(sql, &[json!(9), json!(1)]).unwrap()["rows"],
        json!([])
    );
    assert_eq!(
        db.execute(
            "SELECT COUNT(*) OVER() AS c,SUM(SUM(n)) OVER() AS s FROM samples WHERE id=0",
            &[]
        )
        .unwrap()["rows"],
        json!([{"c":1,"s":null}])
    );
}

#[test]
fn window_aggregates_accept_input_expressions() {
    let mut db = fixture();
    let rows = db
        .execute(
            "SELECT id,SUM(n+1) OVER(ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) AS s,
         COUNT(n+1) OVER(ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) AS c
         FROM samples ORDER BY id",
            &[],
        )
        .unwrap();
    assert_eq!(
        rows["rows"],
        json!([
            {"id":1,"s":"8","c":1},
            {"id":2,"s":"8","c":1},
            {"id":3,"s":"5","c":1},
            {"id":4,"s":"15","c":2}
        ])
    );
}

#[test]
fn reject_invalid_grouped_windows_even_with_no_rows() {
    let mut db = fixture();
    for (order, code) in [
        ("SUM(SUM(n))", "1111"),
        ("RANK() OVER(ORDER BY k)", "3595"),
        ("n", "1055"),
    ] {
        let query =
            format!("SELECT RANK() OVER(ORDER BY {order}) AS r FROM samples WHERE id<0 GROUP BY k");
        assert!(db.execute(&query, &[]).unwrap_err().starts_with(code));
    }
    assert!(db
        .execute(
            "SELECT k,ROW_NUMBER() OVER(ORDER BY k) AS r FROM samples GROUP BY k HAVING r=1",
            &[]
        )
        .unwrap_err()
        .starts_with("3594"));
}
