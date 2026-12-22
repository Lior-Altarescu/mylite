use mylite::Database;
use serde_json::{json, Value};

const PROFILES: [&str; 4] = ["8.4", "9.7", "26.7", "26.10"];

fn fixture(version: &str) -> Database {
    let mut db = Database::for_version(version).unwrap();
    db.exec("CREATE DATABASE scope_test; USE scope_test;
        CREATE TABLE parents(id INT PRIMARY KEY, threshold_n INT, label VARCHAR(24));
        CREATE TABLE children(pid INT, n INT, label VARCHAR(24));
        CREATE TABLE details(owner_id INT, item INT);
        INSERT INTO parents VALUES (1,5,'parent one'),(2,9,'parent two'),(3,NULL,'third');
        INSERT INTO children VALUES (1,7,'first'),(2,6,'second');
        INSERT INTO details VALUES (1,7),(2,9)", false).unwrap();
    db
}

fn rows(db: &mut Database, sql: &str) -> Value {
    db.execute(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn unqualified_outer_columns_in_scalar_exists_and_membership() {
    for version in PROFILES {
        let mut db = fixture(version);
        assert_eq!(rows(&mut db, "SELECT id, (SELECT id) AS copied,
            (SELECT label FROM children WHERE pid=ID) AS local_label,
            (SELECT COUNT(*) FROM children WHERE pid=id AND n>threshold_n) AS above_n
            FROM parents ORDER BY 1"), json!([
                {"id":1,"copied":1,"local_label":"first","above_n":1},
                {"id":2,"copied":2,"local_label":"second","above_n":0},
                {"id":3,"copied":3,"local_label":null,"above_n":0}
            ]));
        for filter in [
            "EXISTS(SELECT 1 FROM children WHERE pid=id AND n>threshold_n)",
            "id IN (SELECT pid FROM children WHERE n>threshold_n)",
            "threshold_n < (SELECT n FROM children WHERE pid=id)",
        ] {
            let sql = format!("SELECT id FROM parents WHERE {filter}");
            assert_eq!(rows(&mut db,&sql), json!([{"id":1}]), "{version} {sql}");
        }
        assert_eq!(rows(&mut db,"SELECT id FROM parents WHERE NOT EXISTS
            (SELECT 1 FROM children WHERE pid=id)"),json!([{"id":3}]));
    }
}

#[test]
fn nearest_scope_wins_and_parent_bindings_can_cross_two_levels() {
    let mut db = fixture("8.4");
    let sql = "SELECT id, (SELECT (SELECT label FROM details
        WHERE owner_id=id AND item=n) FROM children WHERE pid=id) AS matched
        FROM parents ORDER BY 1";
    assert_eq!(rows(&mut db,sql),json!([
        {"id":1,"matched":"first"},{"id":2,"matched":null},{"id":3,"matched":null}
    ]));
    assert_eq!(rows(&mut db,"SELECT id, (SELECT n AS id FROM children
        WHERE pid=id ORDER BY id LIMIT 1) AS v FROM parents ORDER BY 1"),json!([
        {"id":1,"v":7},{"id":2,"v":6},{"id":3,"v":null}
    ]));
    assert_eq!(rows(&mut db,"SELECT id, (SELECT id FROM parents WHERE id=2) AS x
        FROM parents ORDER BY 1"),json!([
        {"id":1,"x":2},{"id":2,"x":2},{"id":3,"x":2}
    ]));
}

#[test]
fn local_ambiguity_and_alias_shadowing_must_not_fall_through() {
    let mut db = fixture("9.7");
    for (sql, code) in [
        ("SELECT (SELECT label FROM children a JOIN children b ON a.pid=b.pid WHERE a.pid=id)
          FROM parents","1052"),
        ("SELECT (SELECT p.id FROM children p WHERE p.pid=1) FROM parents p","1054"),
        ("SELECT (SELECT label) FROM parents p JOIN children c ON p.id=c.pid","1052"),
        ("SELECT (SELECT absent FROM children WHERE pid=id) FROM parents","1054"),
    ] {
        let err = db.execute(sql,&[]).unwrap_err();
        assert!(err.starts_with(code), "{sql}: {err}");
    }
}

#[test]
fn correlated_prepared_parameters_are_separate_from_column_values() {
    let mut db = fixture("26.7");
    let sql = "SELECT id, IFNULL((SELECT n+? FROM children WHERE pid=id
        AND n+?>threshold_n), ?) AS result_n, ? AS marker
        FROM parents WHERE id<=? ORDER BY 1";
    let id = db.prepare(sql).unwrap();
    for (delta, second) in [(0,-1),(4,16),(1,-1)] {
        let params = [json!(10),json!(delta),json!(-1),json!("ok"),json!(2)];
        assert_eq!(db.execute_prepared(id,&params,false).unwrap()["rows"],json!([
            {"id":1,"result_n":17,"marker":"ok"},{"id":2,"result_n":second,"marker":"ok"}
        ]));
    }
    db.execute("ALTER TABLE children ADD COLUMN id INT DEFAULT 2",&[]).unwrap();
    let params = [json!(10),json!(0),json!(-1),json!("ok"),json!(2)];
    assert_eq!(db.execute_prepared(id,&params,false).unwrap()["rows"],json!([
        {"id":1,"result_n":16,"marker":"ok"},{"id":2,"result_n":-1,"marker":"ok"}
    ]));
}

#[test]
fn materialized_relations_use_their_actual_column_names() {
    let mut db = fixture("26.10");
    db.execute("CREATE VIEW readings AS SELECT pid,n FROM children",&[]).unwrap();
    for source in [
        "readings",
        "(SELECT pid,n FROM children) AS readings",
        "(SELECT pid,n,id AS outer_copy FROM children JOIN parents ON pid=id) AS readings",
    ] {
        let sql = format!("SELECT id, (SELECT n FROM {source} WHERE pid=id) AS x
            FROM parents ORDER BY 1");
        assert_eq!(rows(&mut db,&sql),json!([
            {"id":1,"x":7},{"id":2,"x":6},{"id":3,"x":null}
        ]), "{sql}");
    }
    let sql = "SELECT id,(SELECT id FROM (SELECT pid AS id FROM children) AS d
        WHERE id=1) AS x FROM parents ORDER BY 1";
    assert_eq!(rows(&mut db,sql),json!([
        {"id":1,"x":1},{"id":2,"x":1},{"id":3,"x":1}
    ]));
}

#[test]
fn sibling_set_branches_resolve_repeated_names_independently() {
    let mut db = fixture("8.4");
    let sql = "SELECT id, (SELECT id FROM parents WHERE id=1
        UNION SELECT id FROM children WHERE pid=id
        ORDER BY 1 DESC LIMIT 1) AS chosen FROM parents ORDER BY 1";
    assert_eq!(rows(&mut db,sql),json!([
        {"id":1,"chosen":1},{"id":2,"chosen":2},{"id":3,"chosen":1}
    ]));
    let sql = "SELECT id, (WITH picked AS (SELECT pid,n FROM children)
        SELECT n FROM picked WHERE pid=id) AS v FROM parents ORDER BY 1";
    assert_eq!(rows(&mut db,sql),json!([
        {"id":1,"v":7},{"id":2,"v":6},{"id":3,"v":null}
    ]));
}

#[test]
fn correlated_values_retain_types_across_case_and_null_predicates() {
    let mut db = fixture("9.7");
    db.execute("ALTER TABLE parents ADD COLUMN price DECIMAL(10,3)",&[]).unwrap();
    db.execute("UPDATE parents SET price=7.500 WHERE id=1",&[]).unwrap();
    let sql = "SELECT id, (SELECT price FROM children WHERE pid=id) AS copied,
        CASE WHEN EXISTS(SELECT 1 FROM children WHERE pid=id AND price IS NULL)
        THEN 1 ELSE 0 END AS unknown_price FROM parents ORDER BY 1";
    assert_eq!(rows(&mut db,sql),json!([
        {"id":1,"copied":"7.500","unknown_price":0},
        {"id":2,"copied":null,"unknown_price":1},
        {"id":3,"copied":null,"unknown_price":0}
    ]));
}

#[test]
fn qualified_and_unqualified_forms_agree_with_independent_counts() {
    for version in PROFILES {
        let mut db = Database::for_version(version).unwrap();
        db.exec("CREATE TABLE buckets(bucket_id INT PRIMARY KEY, cutoff INT);
            CREATE TABLE facts(bucket_ref INT, amount INT, INDEX by_bucket(bucket_ref))", false).unwrap();
        let parent = db.prepare("INSERT INTO buckets VALUES(?,?)").unwrap();
        let child = db.prepare("INSERT INTO facts VALUES(?,?)").unwrap();
        let mut events = vec![];
        for i in 0..24 {
            let cutoff = (i % 7 != 0).then_some(i % 9);
            db.execute_prepared(parent, &[json!(i),json!(cutoff)],false).unwrap();
            let mut values = vec![];
            for j in 0..(i % 6) {
                let value = ((i+j) % 5 != 0).then_some((i*3+j*7) % 19);
                db.execute_prepared(child, &[json!(i),json!(value)],false).unwrap();
                values.push(value);
            }
            events.push((cutoff, values));
        }
        for (prefix, source) in [("",""),("b.","f.")] {
            let sql = format!("SELECT bucket_id,
                (SELECT COUNT(*) FROM facts f WHERE {source}bucket_ref={prefix}bucket_id
                    AND {source}amount>{prefix}cutoff+?) AS n,
                EXISTS(SELECT 1 FROM facts f WHERE {source}bucket_ref={prefix}bucket_id
                    AND {source}amount IS NULL) AS has_null
                FROM buckets b ORDER BY bucket_id");
            let query = db.prepare(&sql).unwrap();
            for delta in [-5,0,2,9,21] {
                let expected: Vec<_> = events.iter().enumerate().map(|(id,(cutoff,values))| {
                    let n = values.iter().flatten().filter(|&&amount|
                        cutoff.is_some_and(|v| amount > v+delta)).count();
                    json!({"bucket_id":id,"n":n,"has_null":i64::from(values.contains(&None))})
                }).collect();
                let result = db.execute_prepared(query,&[json!(delta)],false).unwrap();
                assert_eq!(result["rows"],json!(expected),"{version} {sql} {delta}");
            }
        }
    }
}

#[test]
fn correlated_updates_and_deletes_share_a_statement_snapshot() {
    for version in PROFILES {
        let mut db = fixture(version);
        db.execute("BEGIN",&[]).unwrap();
        let sql = "UPDATE parents AS p SET p.threshold_n=(SELECT n+? FROM children
            WHERE pid=p.id) WHERE EXISTS(SELECT 1 FROM children WHERE pid=id AND n>?)";
        let id = db.prepare(sql).unwrap();
        let change = db.execute_prepared(id,&[json!(10),json!(6)],false).unwrap();
        assert_eq!(change["affectedRows"],1);
        assert_eq!(rows(&mut db,"SELECT id,threshold_n FROM parents ORDER BY id"),
            json!([{"id":1,"threshold_n":17},{"id":2,"threshold_n":9},{"id":3,"threshold_n":null}]));
        let delete = db.execute("DELETE FROM parents WHERE NOT EXISTS
            (SELECT 1 FROM children WHERE pid=id AND n>=?)",&[json!(6)]).unwrap();
        assert_eq!(delete["affectedRows"],1);
        assert_eq!(rows(&mut db,"SELECT id FROM parents ORDER BY id"),json!([{"id":1},{"id":2}]));
        db.execute("ROLLBACK",&[]).unwrap();
        assert_eq!(rows(&mut db,"SELECT id,threshold_n FROM parents ORDER BY id"),
            json!([{"id":1,"threshold_n":5},{"id":2,"threshold_n":9},{"id":3,"threshold_n":null}]));
        db.execute("UPDATE parents SET threshold_n=(SELECT MAX(n) FROM children)
            WHERE id IN (SELECT pid FROM children)",&[]).unwrap();
        assert_eq!(rows(&mut db,"SELECT id FROM parents WHERE threshold_n=7 ORDER BY id"),
            json!([{"id":1},{"id":2}]));
    }
}

#[test]
fn failing_correlated_assignment_is_atomic_and_target_reads_are_rejected() {
    let mut db = fixture("26.10");
    db.execute("INSERT INTO children VALUES(2,15,'duplicate')",&[]).unwrap();
    let before = rows(&mut db,"SELECT * FROM parents ORDER BY id");
    let err = db.execute("UPDATE parents SET threshold_n=(SELECT n FROM children WHERE pid=id)",&[]).unwrap_err();
    assert!(err.starts_with("1242 21000"),"{err}");
    for sql in [
        "UPDATE parents SET threshold_n=(SELECT MAX(threshold_n) FROM parents)",
        "DELETE FROM parents WHERE id IN (SELECT id FROM scope_test.parents)",
    ] {
        assert!(db.execute(sql,&[]).unwrap_err().starts_with("1093 HY000"));
    }
    assert_eq!(rows(&mut db,"SELECT * FROM parents ORDER BY id"),before);
}

#[test]
fn prepared_writes_recheck_read_and_write_privileges_separately() {
    let mut root = Database::new();
    root.configure_server("root","",3306,1);
    root.exec("CREATE TABLE dest(id INT PRIMARY KEY, n INT);
        CREATE TABLE src(pid INT, v INT);
        INSERT INTO dest VALUES (1,0),(2,0); INSERT INTO src VALUES(1,7);
        CREATE USER 'writer'@'%' IDENTIFIED BY '';
        GRANT SELECT,UPDATE,DELETE ON ddl_test.dest TO 'writer'@'%'",false).unwrap();
    let mut c = root.session().unwrap();
    c.login("writer",&[],&[]).unwrap();
    let sql = "UPDATE dest SET n=(SELECT v FROM src WHERE pid=id)";
    let delete = "DELETE FROM dest WHERE NOT EXISTS (SELECT 1 FROM src WHERE pid=id)";
    for stmt in [sql,delete] {
        assert!(c.execute(stmt,&[]).unwrap_err().starts_with("1142"));
    }
    root.execute("GRANT SELECT ON ddl_test.src TO 'writer'@'%'", &[]).unwrap();
    let update = c.prepare(sql).unwrap();
    c.execute_prepared(update,&[],false).unwrap();
    assert_eq!(rows(&mut c,"SELECT * FROM dest ORDER BY id"),json!([{"id":1,"n":7},{"id":2,"n":null}]));
    c.execute(delete,&[]).unwrap();
    assert_eq!(rows(&mut c,"SELECT id FROM dest"),json!([{"id":1}]));
    root.execute("REVOKE SELECT ON ddl_test.src FROM 'writer'@'%'", &[]).unwrap();
    assert!(c.execute_prepared(update,&[],false).unwrap_err().starts_with("1142"));
    root.execute("GRANT SELECT ON ddl_test.src TO 'writer'@'%'", &[]).unwrap();
    root.execute("REVOKE UPDATE ON ddl_test.dest FROM 'writer'@'%'", &[]).unwrap();
    assert!(c.execute_prepared(update,&[],false).unwrap_err().starts_with("1142"));
}

#[test]
fn explicit_read_lock_is_sufficient_for_the_source_only() {
    let mut db = Database::new();
    db.exec("CREATE TABLE dst(id INT PRIMARY KEY,n INT);
        CREATE TABLE src(pid INT, v INT);
        INSERT INTO dst VALUES(1,0); INSERT INTO src VALUES(1,5);
        LOCK TABLES dst WRITE, src READ",false).unwrap();
    let sql = "UPDATE dst SET n=(SELECT v FROM src WHERE pid=id)";
    db.execute(sql,&[]).unwrap();
    assert_eq!(rows(&mut db,"SELECT n FROM dst"),json!([{"n":5}]));
    db.exec("UNLOCK TABLES; LOCK TABLES dst READ, src READ",false).unwrap();
    assert!(db.execute(sql,&[]).unwrap_err().starts_with("1099"));
    db.exec("UNLOCK TABLES; LOCK TABLES dst WRITE",false).unwrap();
    assert!(db.execute(sql,&[]).unwrap_err().starts_with("1100"));
    db.execute("UNLOCK TABLES",&[]).unwrap();
}

#[test]
fn order_totals_from_the_guide() {
    let mut db = Database::new();
    db.exec("CREATE TABLE orders(id INT PRIMARY KEY, total INT);
        CREATE TABLE line_items(order_id INT, amount INT);
        INSERT INTO orders VALUES (1,0),(2,0);
        INSERT INTO line_items VALUES (1,3),(1,5);
        UPDATE orders AS o
        SET total = (SELECT SUM(amount) FROM line_items WHERE order_id=o.id)
        WHERE EXISTS (SELECT 1 FROM line_items WHERE order_id=o.id)", false).unwrap();
    assert_eq!(rows(&mut db, "SELECT id,total FROM orders ORDER BY id"),
        json!([{"id":1,"total":8},{"id":2,"total":0}]));
}
