use mylite::Database;
use serde_json::{json, Value};

fn rows(d: &mut Database, sql: &str) -> Value {
    d.execute(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn prepared_correlations_use_typed_slots_and_independent_parameters() {
    let mut d = Database::new();
    d.exec("CREATE DATABASE tenant; USE tenant;
        CREATE TABLE parent(id INT PRIMARY KEY); INSERT INTO parent VALUES(1),(2);
        CREATE TABLE child(pid INT, n INT); INSERT INTO child VALUES(1,7)", false).unwrap();
    let id = d.prepare("SELECT p.id, COALESCE((SELECT c.n + ? FROM child c
        WHERE c.pid=p.id AND c.n BETWEEN ? AND ?), ?) AS n, ? AS marker
        FROM parent p WHERE p.id > ? ORDER BY 1").unwrap();
    for (lo, n) in [(6, 9), (8, 0)] {
        let args = [json!(2),json!(lo),json!(10),json!(0),json!("ok"),json!(0)];
        assert_eq!(d.execute_prepared(id,&args,false).unwrap()["rows"],
            json!([{"id":1,"n":n,"marker":"ok"},{"id":2,"n":0,"marker":"ok"}]));
    }
    assert_eq!(rows(&mut d,"SELECT id, (SELECT parent.id) AS x FROM parent ORDER BY 1"),
        json!([{"id":1,"x":1},{"id":2,"x":2}]));
    assert_eq!(rows(&mut d,"SELECT p.id FROM parent p WHERE NOT EXISTS
        (SELECT 1 FROM child c WHERE c.pid=p.id) ORDER BY 1"),json!([{"id":2}]));
    assert_eq!(rows(&mut d,"SELECT p.id, (SELECT p.id FROM parent p WHERE p.id=1) AS x
        FROM parent p ORDER BY 1"), json!([{"id":1,"x":1},{"id":2,"x":1}]));
    d.execute("DELETE FROM parent",&[]).unwrap();
    assert_eq!(d.execute_prepared(id,&[json!(2),json!(1),json!(8),json!(0),json!("ok"),json!(0)],false).unwrap()["rows"],json!([]));
}

#[test]
fn membership_on_empty_and_nullable_sets() {
    let mut d = Database::new();
    d.exec("CREATE TABLE items(n INT); INSERT INTO items VALUES(NULL),(1)",false).unwrap();
    assert_eq!(rows(&mut d,"SELECT NULL IN (SELECT n FROM items WHERE n=2) AS a,
        NULL NOT IN (SELECT n FROM items WHERE n=2) AS b,
        2 NOT IN (SELECT n FROM items) AS c, 1 IN (SELECT n FROM items) AS d"),
        json!([{"a":0,"b":1,"c":null,"d":1}]));
}

#[test]
fn multiset_counts_nulls_pagination_and_ordinals() {
    let mut d = Database::new();
    d.exec("CREATE TABLE a(n INT); INSERT INTO a VALUES(NULL),(NULL),(1),(1),(1),(2);
        CREATE TABLE b(n INT); INSERT INTO b VALUES(NULL),(1),(1),(3)",false).unwrap();
    for (op,want) in [
        ("INTERSECT ALL",json!([{"n":1},{"n":1},{"n":null}])),
        ("INTERSECT",json!([{"n":1},{"n":null}])),
        ("EXCEPT ALL",json!([{"n":2},{"n":1},{"n":null}])),
        ("EXCEPT DISTINCT",json!([{"n":2}])),
    ] {
        assert_eq!(rows(&mut d,&format!("SELECT n FROM a {op} SELECT n FROM b ORDER BY 1 DESC")),want);
    }
    for group in ["x","1"] {
        assert_eq!(rows(&mut d,&format!("SELECT n AS x, COUNT(*) AS c FROM a GROUP BY {group} ORDER BY 2 DESC LIMIT 2")),
            json!([{"x":1,"c":3},{"x":null,"c":2}]));
    }
    for stmt in ["SELECT n FROM a ORDER BY 0","SELECT n FROM a GROUP BY 2"] {
        assert!(d.execute(stmt,&[]).unwrap_err().starts_with("1054"));
    }
}

#[test]
fn generated_id_and_affected_count_are_session_local() {
    let mut d = Database::new();
    d.exec("CREATE TABLE t(id INT AUTO_INCREMENT PRIMARY KEY,v INT); INSERT INTO t(v) VALUES (7),(8)",false).unwrap();
    let sql = "SELECT LAST_INSERT_ID() AS id, ROW_COUNT() AS n";
    assert_eq!(rows(&mut d,sql),json!([{"id":1,"n":2}]));
    assert_eq!(rows(&mut d,sql),json!([{"id":1,"n":-1}]));
    d.execute("INSERT INTO t VALUES(10,3)",&[]).unwrap();
    assert_eq!(rows(&mut d,sql),json!([{"id":1,"n":1}]));
    for found in [false, true] {
        d.configure_client(found, 45);
        d.execute("UPDATE t SET v=7 WHERE id=1",&[]).unwrap();
        assert_eq!(rows(&mut d,sql),json!([{"id":1,"n":i64::from(found)}]));
    }
    let mut other = d.session().unwrap();
    assert_eq!(rows(&mut other,sql),json!([{"id":0,"n":0}]));
    d.exec("BEGIN; INSERT INTO t(v) VALUES(4); ROLLBACK",false).unwrap();
    assert_eq!(rows(&mut d,sql),json!([{"id":11,"n":0}]));
    d.reset_connection();
    assert_eq!(rows(&mut d,sql),json!([{"id":0,"n":0}]));
}

#[test]
fn repeat_and_while_resolve_nested_control_flow() {
    let mut d = Database::new();
    d.exec("CREATE PROCEDURE loops(IN lim INT, OUT n INT) BEGIN
        DECLARE i INT DEFAULT 0;
        SET n=0;
        outer_loop: REPEAT
            SET i=i+1;
            IF i=2 THEN ITERATE outer_loop; END IF;
            inner_loop: WHILE n<i DO
                SET n=n+1;
                IF n=4 THEN LEAVE outer_loop; END IF;
                IF n=1 THEN LEAVE inner_loop; END IF;
            END WHILE inner_loop;
        UNTIL i>=lim END REPEAT outer_loop;
    END", false).unwrap();
    for (lim,expected) in [(0,1),(3,3),(9,4)] {
        d.execute(&format!("CALL loops({lim},@n)"),&[]).unwrap();
        assert_eq!(rows(&mut d,"SELECT @n AS n"),json!([{"n":expected}]));
    }
    assert!(d.execute("CREATE PROCEDURE bad() BEGIN a: REPEAT SET @x=1; UNTIL 1 END REPEAT b; END", &[]).is_err());
}

#[test]
fn condition_names_resolve_to_errno_or_sqlstate() {
    let mut d = Database::new();
    d.exec("CREATE TABLE codes(id INT PRIMARY KEY); INSERT INTO codes VALUES(1);
        CREATE PROCEDURE recover(OUT n INT) BEGIN
            DECLARE already_present CONDITION FOR 1062;
            DECLARE custom_error CONDITION FOR SQLSTATE VALUE '45000';
            DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SET n=100;
            DECLARE CONTINUE HANDLER FOR already_present SET n=n+1;
            DECLARE CONTINUE HANDLER FOR custom_error SET n=n+10;
            SET n=0;
            INSERT INTO codes VALUES(1);
            SIGNAL custom_error SET MESSAGE_TEXT='fixture';
        END; CALL recover(@n)", false).unwrap();
    assert_eq!(rows(&mut d,"SELECT @n AS n"),json!([{"n":11}]));
    for (body, code) in [
        ("DECLARE x CONDITION FOR 1062; SIGNAL x","1646"),
        ("DECLARE x CONDITION FOR SQLSTATE '00000'","1407"),
        ("DECLARE x CONDITION FOR 1062; DECLARE x CONDITION FOR 1054","1332"),
        ("SIGNAL missing_condition","1319"),
    ] {
        let q = format!("CREATE PROCEDURE bad() BEGIN {body}; END");
        assert!(d.execute(&q,&[]).unwrap_err().starts_with(code),"{q}");
    }
}

#[test]
fn expression_grouping_projection_and_aggregate_order() {
    let mut d = Database::new();
    d.exec("CREATE TABLE visits(city VARCHAR(12), n INT);
        INSERT INTO visits VALUES ('Rome',2),('ROME',3),('Paris',NULL)", false).unwrap();
    for group in ["place", "LOWER(city)", "1"] {
        let sql = format!("SELECT LOWER(city) AS place, COUNT(1) AS total,
            SUM(n*?) AS amount, COUNT(DISTINCT n+1) AS variants FROM visits
            GROUP BY {group} ORDER BY COUNT(*) DESC");
        assert_eq!(d.execute(&sql,&[json!(2)]).unwrap()["rows"], json!([
            {"place":"rome","total":2,"amount":"10","variants":2},
            {"place":"paris","total":1,"amount":null,"variants":0}
        ]));
    }
    assert_eq!(rows(&mut d,"SELECT city FROM visits WHERE n IS NOT NULL ORDER BY n*2 DESC"),
        json!([{"city":"ROME"},{"city":"Rome"}]));
}

#[test]
fn advisory_wait_tracks_holder_reentry_and_timeout() {
    use std::time::Duration;
    let mut a = Database::new();
    let mut b = a.session().unwrap();
    b.enable_wire_columns();
    let lock = "SELECT GET_LOCK('Report',1) AS n";
    for _ in 0..2 {
        assert_eq!(rows(&mut a,lock)[0]["n"], 1);
    }
    assert_eq!(b.execute(lock,&[]).unwrap_err(),mylite::LOCK_WAIT_PENDING);
    let multi = "SELECT GET_LOCK('other',0) AS a, GET_LOCK('report',1) AS b";
    assert_eq!(b.execute(multi,&[]).unwrap_err(),mylite::LOCK_WAIT_PENDING);
    assert_eq!(rows(&mut a,"SELECT IS_FREE_LOCK('other') AS n")[0]["n"], 1);
    b.set_wait_elapsed(Some(Duration::from_secs(1)));
    assert_eq!(rows(&mut b,lock)[0][0], 0);
    b.set_wait_elapsed(None);
    assert_eq!(rows(&mut a,"SELECT RELEASE_ALL_LOCKS() AS n")[0]["n"], 2);
    assert_eq!(rows(&mut b,lock)[0][0], 1);
    assert_eq!(rows(&mut a,"SELECT RELEASE_ALL_LOCKS() AS n")[0]["n"], 0);
    assert_eq!(rows(&mut a,"SELECT IS_FREE_LOCK('report') AS n")[0]["n"], 0);
}

#[test]
fn set_multiplicity_matrix_for_nulls_and_integers() {
    for version in ["8.4", "9.7", "26.7", "26.10"] {
        let mut d = Database::for_version(version).unwrap();
        d.exec("CREATE TABLE lhs(n INT); CREATE TABLE rhs(n INT)", false).unwrap();
        for left in 0usize..=4 {
            for right in 0usize..=4 {
                d.exec("DELETE FROM lhs; DELETE FROM rhs", false).unwrap();
                for (table, count) in [("lhs", left), ("rhs", right)] {
                    for _ in 0..count {
                        d.execute(&format!("INSERT INTO {table} VALUES(NULL),(7)"), &[]).unwrap();
                    }
                }
                for (op, count) in [
                    ("UNION ALL", left + right),
                    ("UNION DISTINCT", usize::from(left + right > 0)),
                    ("INTERSECT ALL", left.min(right)),
                    ("INTERSECT DISTINCT", usize::from(left.min(right) > 0)),
                    ("EXCEPT ALL", left.saturating_sub(right)),
                    ("EXCEPT DISTINCT", usize::from(left > 0 && right == 0)),
                ] {
                    let sql = format!("SELECT n FROM lhs {op} SELECT n FROM rhs ORDER BY 1");
                    let expected: Vec<_> = [Value::Null, json!(7)].into_iter()
                        .flat_map(|n| std::iter::repeat_n(json!({"n":n}), count)).collect();
                    assert_eq!(rows(&mut d, &sql), json!(expected), "{version} {left} {op} {right}");
                }
            }
        }
    }
}

#[test]
fn nested_captures_preserve_decimal_scale_and_inner_aliases() {
    let mut d = Database::new();
    d.exec("CREATE TABLE product(id INT, price DECIMAL(9,3));
        INSERT INTO product VALUES(1,2.100),(2,NULL);
        CREATE TABLE line(pid INT,qty INT); INSERT INTO line VALUES(1,3)", false).unwrap();
    assert_eq!(rows(&mut d, "SELECT p.id, (SELECT p.price) AS exact_price,
        (SELECT (SELECT l.qty + p.id) FROM line l WHERE l.pid=p.id) AS total
        FROM product p ORDER BY 1"),
        json!([{"id":1,"exact_price":"2.100","total":4},{"id":2,"exact_price":null,"total":null}]));
    let sql = "SELECT p.id, CASE WHEN EXISTS(SELECT 1 FROM line l WHERE l.pid=p.id)
        THEN (SELECT l.qty FROM line l WHERE l.pid=p.id) ELSE 0 END AS qty
        FROM product p ORDER BY 1";
    assert_eq!(rows(&mut d,sql),json!([{"id":1,"qty":3},{"id":2,"qty":0}]));
    d.execute("INSERT INTO line VALUES(1,4)",&[]).unwrap();
    assert!(d.execute(sql,&[]).unwrap_err().starts_with("1242 21000"));
}
