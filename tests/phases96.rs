use mylite::Database;
use serde_json::{json, Value};

fn rows(d: &mut Database, sql: &str) -> Value {
    d.execute(sql, &[]).unwrap()["rows"].take()
}

#[test]
fn recursive_limit_counts_seed_preserves_bindings_and_stops_expansion() {
    let mut d = Database::new();
    let sql = "WITH RECURSIVE seq(n) AS (
        SELECT ? UNION ALL SELECT n+? FROM seq LIMIT ?
    ) SELECT n, ? AS marker FROM seq ORDER BY n";
    let id = d.prepare(sql).unwrap();
    for limit in [0, 1, 7] {
        let args = [json!(3), json!(2), json!(limit), json!("ok")];
        let expected: Vec<_> = (0..limit).map(|i| json!({"n":3+2*i,"marker":"ok"})).collect();
        assert_eq!(d.execute_prepared(id, &args, false).unwrap()["rows"], json!(expected));
    }
    assert_eq!(
        rows(&mut d, "WITH RECURSIVE seq(n) AS (SELECT 1 UNION DISTINCT SELECT n FROM seq LIMIT 10) SELECT n FROM seq"),
        json!([{"n":1}])
    );
}

#[test]
fn bounded_frames_respect_nulls_peers_and_partition_boundaries() {
    let mut d = Database::new();
    d.exec("CREATE TABLE events(id INT PRIMARY KEY,g INT,n INT);
        INSERT INTO events VALUES(1,1,10),(2,1,NULL),(3,1,30),(4,2,50)", false).unwrap();
    let got = rows(&mut d, "SELECT id,
        SUM(n) OVER(PARTITION BY g ORDER BY id ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING) AS s,
        COUNT(n) OVER(PARTITION BY g ORDER BY id ROWS BETWEEN 1 FOLLOWING AND 2 FOLLOWING) AS c,
        FIRST_VALUE(n) OVER(PARTITION BY g ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) AS f,
        LAST_VALUE(n) OVER(PARTITION BY g ORDER BY id ROWS BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING) AS l
        FROM events ORDER BY id");
    assert_eq!(got, json!([
        {"id":1,"s":"10","c":1,"f":10,"l":30},
        {"id":2,"s":"40","c":1,"f":10,"l":30},
        {"id":3,"s":"30","c":0,"f":null,"l":30},
        {"id":4,"s":"50","c":0,"f":50,"l":50}
    ]));
    let peers = rows(&mut d, "SELECT AVG(n) OVER(ORDER BY g) AS a, COUNT(*) OVER(ORDER BY g) AS c FROM events ORDER BY id");
    assert_eq!(peers[0], json!({"a":"20.0000","c":3}));
    assert_eq!(peers[3], json!({"a":"30.0000","c":4}));
    assert!(d.execute("SELECT SUM(n) OVER(ORDER BY id ROWS BETWEEN 1 FOLLOWING AND 1 PRECEDING) FROM events", &[]).is_err());
}

#[test]
fn labeled_cursor_loops_handle_exhaustion_and_iterate() {
    let mut d = Database::new();
    d.exec("CREATE TABLE queue(n INT); INSERT INTO queue VALUES(4),(-1),(9);
        CREATE PROCEDURE scan_queue(OUT total INT) BEGIN
          DECLARE finished INT DEFAULT 0;
          DECLARE v INT;
          DECLARE cur CURSOR FOR SELECT n FROM queue ORDER BY n;
          DECLARE CONTINUE HANDLER FOR NOT FOUND SET finished=1;
          SET total=0;
          OPEN cur;
          scan_rows: LOOP
            FETCH NEXT FROM cur INTO v;
            IF finished=1 THEN LEAVE scan_rows; END IF;
            IF v<0 THEN ITERATE scan_rows; END IF;
            SET total=total+v;
          END LOOP scan_rows;
          CLOSE cur;
        END", false).unwrap();
    for expected in [13, 0] {
        d.execute("CALL scan_queue(@result)", &[]).unwrap();
        assert_eq!(rows(&mut d, "SELECT @result AS n")[0]["n"], expected);
        d.execute("DELETE FROM queue", &[]).unwrap();
    }
    for (body, code) in [
        ("LEAVE nowhere", "1308"),
        ("a: LOOP LEAVE a; END LOOP b", "1310"),
        ("DECLARE n INT; DECLARE CONTINUE HANDLER FOR NOT FOUND SET n=1; DECLARE EXIT HANDLER FOR NOT FOUND SET n=2", "1413"),
        ("DECLARE c CURSOR FOR SELECT 1; DECLARE v INT", "1337"),
    ] {
        let q = format!("CREATE PROCEDURE bad() BEGIN {body}; END");
        assert!(d.execute(&q, &[]).unwrap_err().starts_with(code));
    }
}

#[test]
fn trigger_assignments_see_prior_new_values_and_original_old_values() {
    let mut d = Database::new();
    d.exec("CREATE TABLE items(id INT PRIMARY KEY, n INT, diff INT);
        CREATE TRIGGER ins BEFORE INSERT ON items FOR EACH ROW SET new.n=new.n+1, new.diff=new.n*2;
        CREATE TRIGGER upd BEFORE UPDATE ON items FOR EACH ROW SET NEW.n=NEW.n+2, NEW.diff=NEW.n-OLD.n;
        INSERT INTO items VALUES(1,2,0),(2,3,0)", false).unwrap();
    assert_eq!(rows(&mut d, "SELECT n,diff FROM items WHERE id=1"), json!([{"n":3,"diff":6}]));
    d.execute("UPDATE items SET n=7", &[]).unwrap();
    assert_eq!(rows(&mut d, "SELECT n,diff FROM items ORDER BY id"),
        json!([{"n":9,"diff":6},{"n":9,"diff":5}]));
}

#[test]
fn json_paths_distinguish_missing_json_null_and_sql_null() {
    let mut d = Database::new();
    let doc = r#"{"a.b":null,"🍵":[{"x":3}],"a\"b":7}"#;
    let result = d.execute(r#"SELECT
        JSON_CONTAINS_PATH(?, 'all', '$."a.b"', '$."🍵"[*].x') AS present,
        JSON_CONTAINS_PATH(?, 'one', '$.missing', '$."a.b"') AS either,
        JSON_CONTAINS_PATH(?, 'all', '$.missing', '$."a.b"') AS both,
        JSON_CONTAINS_PATH(NULL,'one','$.x') AS absent,
        JSON_EXTRACT(?,?) AS escaped"#,
        &[json!(doc),json!(doc),json!(doc),json!(doc),json!(r#"$."a\"b""#)]).unwrap();
    assert_eq!(result["rows"][0], json!({"present":1,"either":1,"both":0,"absent":null,"escaped":7}));
    assert_eq!(rows(&mut d, r#"SELECT JSON_OVERLAPS('[1,2]', '2') AS a,
        JSON_OVERLAPS('[1,2]', '["2"]') AS b,
        JSON_OVERLAPS('{"a":1}', '{"a":1,"b":3}') AS c,
        JSON_OVERLAPS('[1]', NULL) AS d"#), json!([{"a":1,"b":0,"c":1,"d":null}]));
    assert!(d.execute("SELECT JSON_CONTAINS_PATH('{}','none','$.x')", &[]).unwrap_err().starts_with("3149"));
}

#[test]
fn unicode_weights_and_fractional_time_round_trips() {
    let mut d = Database::new();
    d.execute("SET NAMES utf8mb4 COLLATE utf8mb4_0900_as_ci", &[]).unwrap();
    assert_eq!(rows(&mut d, "SELECT 'Σ'='ς' AS eq, 'e'='é' AS accent, 'é'='é' AS composed"),
        json!([{"eq":1,"accent":0,"composed":1}]));
    assert_eq!(rows(&mut d, "SELECT TIME_TO_SEC('-01:02:03.123456') AS n,
        SEC_TO_TIME(-3723.123456) AS t, SEC_TO_TIME(59.9999999) AS carry"),
        json!([{"n":"-3723.123456","t":"-01:02:03.123456","carry":"00:01:00.000000"}]));
    d.execute("SET sql_mode='TIME_TRUNCATE_FRACTIONAL'", &[]).unwrap();
    assert_eq!(rows(&mut d, "SELECT SEC_TO_TIME(59.9999999) AS t")[0]["t"], "00:00:59.999999");
}

#[test]
fn parent_renames_preserve_multi_level_cascades_and_rollback() {
    let mut d = Database::new();
    d.exec("CREATE TABLE parent(id INT PRIMARY KEY);
        CREATE TABLE child(id INT PRIMARY KEY, FOREIGN KEY(id) REFERENCES parent(id) ON UPDATE CASCADE ON DELETE CASCADE);
        CREATE TABLE leaf(id INT PRIMARY KEY, ref_id INT, FOREIGN KEY(ref_id) REFERENCES child(id) ON UPDATE CASCADE ON DELETE SET NULL);
        INSERT INTO parent VALUES(1); INSERT INTO child VALUES(1); INSERT INTO leaf VALUES(2,1);
        ALTER TABLE parent RENAME COLUMN id TO pk;
        RENAME TABLE parent TO roots;
        ALTER TABLE child ADD COLUMN memo VARCHAR(12);
        UPDATE roots SET pk=8 WHERE pk=1", false).unwrap();
    assert_eq!(rows(&mut d, "SELECT ref_id FROM leaf")[0]["ref_id"], 8);
    d.exec("BEGIN; DELETE FROM roots", false).unwrap();
    assert_eq!(rows(&mut d, "SELECT ref_id FROM leaf")[0]["ref_id"], Value::Null);
    d.execute("ROLLBACK", &[]).unwrap();
    assert_eq!(rows(&mut d, "SELECT ref_id FROM leaf")[0]["ref_id"], 8);
    assert!(d.execute("INSERT INTO child(id) VALUES(3)", &[]).unwrap_err().starts_with("1452"));
}

#[test]
fn cascades_honor_locks_on_child_rows() {
    let mut d = Database::new();
    d.exec("CREATE TABLE p(id INT PRIMARY KEY);
        CREATE TABLE c(id INT PRIMARY KEY, pid INT, FOREIGN KEY(pid) REFERENCES p(id) ON DELETE CASCADE);
        INSERT INTO p VALUES(1); INSERT INTO c VALUES(2,1)", false).unwrap();
    let mut peer = d.session().unwrap();
    peer.exec("BEGIN; SELECT * FROM c WHERE id=2 FOR UPDATE", false).unwrap();
    assert!(d.execute("DELETE FROM p WHERE id=1", &[]).unwrap_err().starts_with("1205"));
    assert_eq!(rows(&mut d, "SELECT id FROM p")[0]["id"], 1);
    peer.execute("ROLLBACK", &[]).unwrap();
    d.execute("DELETE FROM p WHERE id=1", &[]).unwrap();
    assert_eq!(rows(&mut d, "SELECT * FROM c"), json!([]));
}

#[test]
fn named_windows_in_selected_schema_use_offsets_and_moving_extrema() {
    let mut d = Database::new();
    d.exec("CREATE DATABASE reporting; USE reporting;
        CREATE TABLE seq(n INT); INSERT INTO seq VALUES(99)", false).unwrap();
    let q = "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq LIMIT 5)
        SELECT n,LAG(n,?,?) OVER w AS prev, LEAD(n,0) OVER w AS same_row,
        MIN(n) OVER w AS lo, MAX(n) OVER w AS hi
        FROM seq WINDOW w AS (ORDER BY n ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING) ORDER BY n";
    let out = d.execute(q, &[json!(2), json!(-1)]).unwrap();
    for n in 1..=5 {
        assert_eq!(out["rows"][n-1], json!({
            "n":n, "prev":if n<=2 {-1} else {n as i64-2},
            "same_row":n,"lo":(n-1).max(1),"hi":(n+1).min(5)
        }));
    }
    assert_eq!(rows(&mut d, "SELECT n FROM seq")[0]["n"], 99);
}

#[test]
fn sliding_windows_match_direct_aggregates_on_sparse_data() {
    let mut d = Database::new();
    let vals: Vec<_> = (0..180).map(|i| (i % 7 != 0).then_some(i * 31 % 53 - 20)).collect();
    let tuples = vals.iter().enumerate().map(|(i, n)| {
        format!("({i},{})", n.map_or("NULL".into(), |n| n.to_string()))
    }).collect::<Vec<_>>().join(",");
    d.exec(&format!("CREATE TABLE t(id INT PRIMARY KEY, n INT); INSERT INTO t VALUES {tuples}"), false).unwrap();
    let out = rows(&mut d, "SELECT SUM(n) OVER w AS s, MIN(n) OVER w AS lo,
        MAX(n) OVER w AS hi, COUNT(n) OVER w AS c
        FROM t WINDOW w AS (ORDER BY id ROWS BETWEEN 4 PRECEDING AND 2 FOLLOWING) ORDER BY id");
    for i in 0..vals.len() {
        let frame = vals[i.saturating_sub(4)..(i+3).min(vals.len())].iter().flatten();
        assert_eq!(out[i], json!({"s":frame.clone().sum::<i32>().to_string(),
            "lo":frame.clone().min(),"hi":frame.clone().max(),"c":frame.count()}));
    }
}

#[test]
fn composite_references_in_another_schema_survive_ddl_replay() {
    let mut d = Database::new();
    d.exec("CREATE DATABASE warehouse; CREATE DATABASE reporting; USE warehouse;
        CREATE TABLE products(store INT, code INT, PRIMARY KEY(store,code));
        CREATE TABLE reporting.purchases(id INT PRIMARY KEY, store INT, sku INT,
          FOREIGN KEY(store,sku) REFERENCES warehouse.products(store,code)
          ON UPDATE CASCADE ON DELETE SET NULL);
        INSERT INTO products VALUES(10,2);
        ALTER TABLE products RENAME COLUMN code TO item_code;
        ALTER TABLE products RENAME TO stock", false).unwrap();
    let ddl = rows(&mut d, "SHOW CREATE TABLE reporting.purchases")[0]["Create Table"]
        .as_str().unwrap().to_owned();
    assert!(ddl.contains("REFERENCES warehouse.stock(store, item_code)"));
    d.execute("DROP TABLE reporting.purchases", &[]).unwrap();
    d.execute(&ddl, &[]).unwrap();
    d.execute("INSERT INTO reporting.purchases VALUES(1,10,2),(2,10,NULL)", &[]).unwrap();
    assert!(d.execute("ALTER TABLE stock RENAME COLUMN store TO item_code", &[]).is_err());
    d.execute("UPDATE stock SET item_code=3", &[]).unwrap();
    let q = "SELECT store,sku FROM reporting.purchases ORDER BY id";
    assert_eq!(rows(&mut d, q), json!([{"store":10,"sku":3},{"store":10,"sku":null}]));
    d.execute("DELETE FROM stock", &[]).unwrap();
    assert_eq!(rows(&mut d, q), json!([{"store":null,"sku":null},{"store":10,"sku":null}]));
}

#[test]
fn decimal_windows_skip_nulls_and_handle_empty_frames() {
    let mut d = Database::new();
    d.exec("CREATE TABLE amounts(id INT PRIMARY KEY, price DECIMAL(8,2));
        INSERT INTO amounts VALUES(1,1.10),(2,NULL),(3,3.20)", false).unwrap();
    let result = rows(&mut d, "SELECT SUM(price) OVER w AS s, AVG(price) OVER w AS a
        FROM amounts WINDOW w AS (ORDER BY id ROWS BETWEEN 1 PRECEDING AND 1 PRECEDING)
        ORDER BY id");
    assert_eq!(result, json!([
        {"s":null,"a":null},{"s":"1.10","a":"1.100000"},{"s":null,"a":null}
    ]));
}
