use mylite::Database;
use serde_json::{json, Value};

const PROFILES: [&str; 4] = ["8.4", "9.7", "26.7", "26.10"];

fn sample(version: &str) -> Database {
    let mut d = Database::for_version(version).unwrap();
    d.exec("CREATE DATABASE reports; USE reports;
        CREATE TABLE teams(id INT PRIMARY KEY, floor_n INT);
        CREATE TABLE events(seq INT PRIMARY KEY, team_id INT, n INT, INDEX by_team(team_id));
        INSERT INTO teams VALUES(1,7),(2,12),(3,1),(4,0);
        INSERT INTO events VALUES(1,1,5),(2,1,9),(3,1,8),(4,2,11),(5,4,NULL)",false).unwrap();
    d
}
fn rows(d: &mut Database, sql: &str) -> Value {
    d.execute(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn recent_rows_per_team_and_post_join_filtering() {
    for profile in PROFILES {
        let mut d = sample(profile);
        let src = "FROM teams t LEFT JOIN LATERAL
            (SELECT seq,n FROM events e WHERE e.team_id=t.id ORDER BY seq DESC LIMIT 2) r";
        let sql = format!("SELECT t.id,r.* {src} ON r.n>=t.floor_n ORDER BY t.id,r.seq DESC");
        assert_eq!(rows(&mut d,&sql),json!([
            {"id":1,"seq":3,"n":8},{"id":1,"seq":2,"n":9},
            {"id":2,"seq":null,"n":null},{"id":3,"seq":null,"n":null},
            {"id":4,"seq":null,"n":null}
        ]));
        let sql = format!("SELECT t.id,r.seq {src} ON TRUE WHERE r.n>=t.floor_n ORDER BY 2");
        assert_eq!(rows(&mut d,&sql),json!([{"id":1,"seq":2},{"id":1,"seq":3}]));
        for join in ["CROSS JOIN","JOIN",","] {
            let sql = format!("SELECT t.id,r.seq FROM teams t {join} LATERAL
                (SELECT seq FROM events WHERE team_id=t.id ORDER BY seq DESC LIMIT 1) r ORDER BY 1");
            assert_eq!(rows(&mut d,&sql),json!([{"id":1,"seq":3},{"id":2,"seq":4},{"id":4,"seq":5}]));
        }
    }
}

#[test]
fn parameter_order_is_stable_across_all_clauses_and_empty_inputs() {
    for profile in PROFILES {
        let mut d = sample(profile);
        let sql = "SELECT ? AS tag,t.id,r.v+? AS score
            FROM (SELECT id FROM teams WHERE id>=?) t
            LEFT JOIN LATERAL (SELECT n+? AS v FROM events WHERE team_id=t.id AND seq>?
                ORDER BY seq DESC LIMIT ?) r ON r.v>?
            WHERE t.id<=? ORDER BY 2,3 LIMIT ?";
        let stmt = d.prepare(sql).unwrap();
        let mut args = [json!("x"),json!(100),json!(1),json!(2),json!(1),json!(2),json!(10),json!(3),json!(5)];
        for start in [1,99,1] {
            args[2] = json!(start);
            let actual = d.execute_prepared(stmt,&args,false).unwrap();
            let expected = if start==99 { json!([]) } else { json!([
                {"tag":"x","id":1,"score":111},{"tag":"x","id":2,"score":113},
                {"tag":"x","id":3,"score":null}
            ]) };
            assert_eq!(actual["rows"],expected);
        }
        d.execute("DELETE FROM teams",&[]).unwrap();
        assert_eq!(d.execute_prepared(stmt,&args,false).unwrap()["rows"],json!([]));
        assert_eq!(rows(&mut d,"SELECT r.seq FROM teams t CROSS JOIN LATERAL
            (SELECT e.* FROM events e WHERE e.team_id=t.id) r"),json!([]));
    }
}

#[test]
fn aggregate_lateral_and_chained_sources_retain_nulls() {
    let mut d = sample("9.7");
    let sql = "SELECT t.id, totals.c, totals.peak, delta.amount
        FROM teams t JOIN LATERAL (SELECT COUNT(*) AS c, MAX(n) AS peak
            FROM events WHERE team_id=t.id) AS totals ON TRUE
        CROSS JOIN LATERAL (SELECT totals.peak-t.floor_n AS amount) AS delta
        ORDER BY t.id";
    assert_eq!(rows(&mut d,sql),json!([
        {"id":1,"c":3,"peak":9,"amount":2},
        {"id":2,"c":1,"peak":11,"amount":-1},
        {"id":3,"c":0,"peak":null,"amount":null},
        {"id":4,"c":1,"peak":null,"amount":null}
    ]));
    assert_eq!(rows(&mut d,"SELECT t.id,x.seq FROM teams t
        JOIN LATERAL (SELECT MAX(seq) AS recent FROM events WHERE team_id=t.id) r ON TRUE
        JOIN events x ON x.seq=r.recent ORDER BY t.id"),
        json!([{"id":1,"seq":3},{"id":2,"seq":4},{"id":4,"seq":5}]));
}

#[test]
fn derived_aliases_do_not_replace_physical_tables_and_require_lateral_for_siblings() {
    let mut d = sample("26.7");
    let stmt = "SELECT ? AS tag, d.v, e.seq FROM (SELECT ? AS v) d
        JOIN (SELECT seq FROM events WHERE seq>?) e ON e.seq=d.v+? WHERE e.seq<?";
    let params = [json!("tag"),json!(2),json!(1),json!(1),json!(5)];
    assert_eq!(d.execute(stmt,&params).unwrap()["rows"],json!([{"tag":"tag","v":2,"seq":3}]));
    assert_eq!(rows(&mut d,"SELECT teams.n FROM (SELECT 7 AS n) AS teams"),json!([{"n":7}]));
    assert_eq!(rows(&mut d,"SELECT COUNT(*) AS c FROM teams"),json!([{"c":4}]));
    for (sql,code) in [
        ("SELECT * FROM teams t JOIN (SELECT t.id AS n) d ON TRUE", "1054"),
        ("SELECT * FROM teams t JOIN LATERAL (SELECT t.id AS n) t ON TRUE", "1066"),
        ("SELECT * FROM teams t CROSS JOIN LATERAL (SELECT 1 AS n,2 AS n) d","1060"),
        ("SELECT * FROM teams t CROSS JOIN LATERAL (SELECT missing AS n) d","1054"),
    ] {
        let err = d.execute(sql,&[]).unwrap_err();
        assert!(err.starts_with(code),"{sql}: {err}");
    }
}

#[test]
fn composite_join_predicates_preserve_outer_rows() {
    let mut d = sample("8.4");
    let stmt = "SELECT ? AS marker,t.id,e.seq FROM teams t LEFT JOIN events e
        ON e.team_id=t.id AND e.n>t.floor_n AND e.seq>=?
        WHERE t.id<=? ORDER BY t.id";
    let args = [json!("ok"),json!(3),json!(3)];
    assert_eq!(d.execute(stmt,&args).unwrap()["rows"],json!([
        {"marker":"ok","id":1,"seq":3},{"marker":"ok","id":2,"seq":null},
        {"marker":"ok","id":3,"seq":null}
    ]));
    let sql = "SELECT t.id, e.seq FROM teams t CROSS JOIN events e
        WHERE t.id=1 AND e.seq<3 ORDER BY e.seq";
    assert_eq!(rows(&mut d,sql),json!([{"id":1,"seq":1},{"id":1,"seq":2}]));
}

#[test]
fn per_parent_limits_match_independent_rust_selection() {
    for version in PROFILES {
        let mut d = Database::for_version(version).unwrap();
        d.exec("CREATE TABLE teams(id INT PRIMARY KEY);
            CREATE TABLE events(team_id INT, seq INT, points INT, INDEX by_team(team_id))",false).unwrap();
        let write = d.prepare("INSERT INTO events VALUES(?,?,?)").unwrap();
        let mut events = vec![];
        for id in 0..24 {
            d.execute("INSERT INTO teams VALUES(?)",&[json!(id)]).unwrap();
            let mut team = vec![];
            for seq in 0..(id%7) {
                let points = ((id+seq)%4!=0).then_some((17*id+seq*11)%31);
                d.execute_prepared(write,&[json!(id),json!(seq),json!(points)],false).unwrap();
                team.push((seq,points));
            }
            events.push(team);
        }
        for join in ["LEFT","INNER"] {
            let sql = format!("SELECT t.id,r.seq,r.points FROM teams t {join} JOIN LATERAL
                (SELECT seq,points FROM events WHERE team_id=t.id AND seq>=?
                ORDER BY seq DESC LIMIT ?) r ON r.points>?
                ORDER BY t.id,r.seq DESC");
            let query = d.prepare(&sql).unwrap();
            for minimum in [0,2] {
                for limit in [0,1,3,8] {
                    for threshold in [-1,16,40] {
                        let args = [json!(minimum),json!(limit),json!(threshold)];
                        let mut expected = vec![];
                        for (id,team) in events.iter().enumerate() {
                            let n = expected.len();
                            for &(seq,points) in team.iter().rev().filter(|(s,_)| *s>=minimum).take(limit) {
                                if points.is_some_and(|p| p>threshold) {
                                    expected.push(json!({"id":id,"seq":seq,"points":points}));
                                }
                            }
                            if n==expected.len() && join=="LEFT" {
                                expected.push(json!({"id":id,"seq":null,"points":null}));
                            }
                        }
                        assert_eq!(d.execute_prepared(query,&args,false).unwrap()["rows"],
                            json!(expected),"{version} {join} {args:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn empty_left_does_not_invoke_lateral_session_functions() {
    let mut d = sample("8.4");
    d.execute("DELETE FROM teams",&[]).unwrap();
    assert_eq!(rows(&mut d,"SELECT x.locked FROM teams t JOIN LATERAL
        (SELECT GET_LOCK('empty_lateral',0) AS locked) x ON TRUE"),json!([]));
    assert_eq!(rows(&mut d,"SELECT IS_FREE_LOCK('empty_lateral') AS available"),json!([{"available":1}]));
}

fn arrays(d: &mut Database, sql: &str) -> Value {
    let stmt = d.prepare(sql).unwrap();
    d.execute_prepared(stmt,&[],true).unwrap_or_else(|e| panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn using_keeps_one_shared_key_and_both_qualified_values() {
    for profile in PROFILES {
        let mut d = Database::for_version(profile).unwrap();
        d.exec("CREATE TABLE l(a INT,k INT,b INT);
            CREATE TABLE r(c INT,k INT,d INT);
            INSERT INTO l VALUES(10,1,11),(20,2,21),(30,NULL,31);
            INSERT INTO r VALUES(40,1,41),(50,3,51),(60,NULL,61)",false).unwrap();
        for join in ["LEFT JOIN r USING(k)", "NATURAL LEFT JOIN r"] {
            let sql = format!("SELECT * FROM l {join} ORDER BY a");
            assert_eq!(arrays(&mut d,&sql),json!([
                [1,10,11,40,41],[2,20,21,null,null],[null,30,31,null,null]
            ]));
            let sql = format!("SELECT l.*,r.* FROM l {join} ORDER BY a");
            assert_eq!(arrays(&mut d,&sql),json!([
                [10,1,11,40,1,41],[20,2,21,null,null,null],[30,null,31,null,null,null]
            ]));
        }
        for join in ["RIGHT JOIN r USING(k)", "NATURAL RIGHT JOIN r"] {
            let sql = format!("SELECT k,l.k AS lk,r.k AS rk,a,c FROM l {join} ORDER BY c");
            assert_eq!(arrays(&mut d,&sql),json!([
                [1,1,1,10,40],[3,null,3,null,50],[null,null,null,null,60]
            ]));
        }
        let sql = "SELECT l.a,r.c FROM l RIGHT JOIN r ON l.k=r.k AND l.a>10 ORDER BY r.c";
        assert_eq!(arrays(&mut d,sql),json!([[null,40],[null,50],[null,60]]));
        assert_eq!(arrays(&mut d,"SELECT * FROM l NATURAL JOIN r"),json!([[1,10,11,40,41]]));
        d.execute("DELETE FROM l",&[]).unwrap();
        assert_eq!(arrays(&mut d,"SELECT k,l.a,r.c FROM l RIGHT JOIN r USING(k) ORDER BY c"),
            json!([[1,null,40],[3,null,50],[null,null,60]]));
    }
}

#[test]
fn composite_and_chained_common_keys() {
    let mut d = Database::new();
    d.exec("CREATE TABLE a(x INT,k INT,m INT);
         CREATE TABLE b(y INT,m INT,k INT);
         CREATE TABLE c(z INT,k INT);
         INSERT INTO a VALUES(10,1,2),(11,1,3),(12,2,4);
         INSERT INTO b VALUES(20,2,1),(21,3,1);
         INSERT INTO c VALUES(30,1),(31,2)",false).unwrap();
    for clause in ["JOIN b USING(m,k)", "NATURAL INNER JOIN b"] {
        let sql = format!("SELECT * FROM a {clause} JOIN c USING(k) ORDER BY x");
        assert_eq!(arrays(&mut d,&sql),json!([[1,2,10,20,30],[1,3,11,21,30]]));
    }
    assert_eq!(arrays(&mut d,"SELECT a.k,b.k,c.k,k FROM a LEFT JOIN b USING(k,m)
        LEFT JOIN c USING(k) WHERE x=12"),json!([[2,null,2,2]]));
    assert_eq!(arrays(&mut d,"SELECT COUNT(*) FROM (SELECT x FROM a) p NATURAL JOIN c"),
        json!([[6]]));
    for (sql, code) in [
        ("SELECT * FROM a JOIN b USING(missing)", "1054"),
        ("SELECT * FROM a JOIN b USING(k,k)", "1060"),
        ("SELECT * FROM a JOIN b ON a.k=b.k JOIN c USING(k)", "1052"),
        ("SELECT m FROM a JOIN b USING(k)", "1052"),
    ] {
        let e = d.execute(sql,&[]).unwrap_err();
        assert!(e.starts_with(code),"{sql}: {e}");
    }
}

#[test]
fn empty_lateral_wildcards_follow_derived_and_join_schemas() {
    for profile in PROFILES {
        let mut d = sample(profile);
        d.execute("DELETE FROM teams", &[]).unwrap();
        for join in ["JOIN b USING(k)", "NATURAL JOIN b", "RIGHT JOIN b USING(k)"] {
            d.execute("CREATE TABLE IF NOT EXISTS b(y INT,k INT)", &[]).unwrap();
            let sql = format!("SELECT r.k,r.x,r.y FROM teams t LEFT JOIN LATERAL
                (SELECT * FROM (SELECT n,seq FROM events) a(x,k) {join}) r ON r.k=t.id");
            assert_eq!(rows(&mut d,&sql),json!([]));
        }
        let stmt = d.prepare("SELECT r.x,r.k FROM teams t JOIN LATERAL
            (SELECT a.* FROM (SELECT e.* FROM (SELECT n+? AS x,seq AS k FROM events) e) a
             JOIN b USING(k) WHERE a.k=t.id) r ON r.x>? WHERE t.id=?").unwrap();
        assert_eq!(d.execute_prepared(stmt, &[json!(2),json!(1),json!(1)],false).unwrap()["rows"],json!([]));
        for (body,code) in [
            ("SELECT * FROM (SELECT seq,n FROM events) a(x)", "1353"),
            ("SELECT * FROM (SELECT seq,seq FROM events) a", "1060"),
            ("SELECT * FROM events JOIN b USING(missing)", "1054"),
        ] {
            let sql = format!("SELECT r.* FROM teams t CROSS JOIN LATERAL ({body}) r");
            assert!(d.execute(&sql,&[]).unwrap_err().starts_with(code),"{sql}");
        }
        assert_eq!(rows(&mut d,"SELECT x.locked FROM teams t JOIN LATERAL
            (SELECT a.* FROM (SELECT GET_LOCK('nested_empty',0) AS locked) a) x ON TRUE"),json!([]));
        assert_eq!(rows(&mut d,"SELECT IS_FREE_LOCK('nested_empty') AS available"),json!([{"available":1}]));
        d.exec("INSERT INTO teams VALUES(1,0); INSERT INTO b VALUES(10,1)",false).unwrap();
        assert_eq!(d.execute_prepared(stmt, &[json!(2),json!(1),json!(1)],false).unwrap()["rows"],
            json!([{"x":7,"k":1}]));
    }
}

#[test]
fn empty_lateral_ctes_resolve_aliases_without_running_queries() {
    for profile in PROFILES {
        let mut d = sample(profile);
        d.exec("DELETE FROM teams;
            CREATE VIEW chosen AS SELECT seq AS original_id FROM events",false).unwrap();
        let stmt = d.prepare("SELECT r.k,r.score FROM teams t JOIN LATERAL
            (WITH chosen(k,v) AS (SELECT seq,n+? FROM events),
             ranked AS (SELECT k,v+? AS score FROM chosen)
             SELECT c.* FROM ranked c WHERE c.k=t.id) r ON r.score>? WHERE t.id=?").unwrap();
        let args = [1,2,7,1].map(|v| json!(v));
        assert_eq!(d.execute_prepared(stmt,&args,false).unwrap()["rows"],json!([]));
        assert_eq!(rows(&mut d,"SELECT original_id FROM chosen ORDER BY original_id LIMIT 1"),json!([{"original_id":1}]));
        let recursive = "SELECT r.k FROM teams t CROSS JOIN LATERAL
            (WITH RECURSIVE seqs(k) AS (SELECT 1 UNION ALL SELECT k+1 FROM seqs WHERE k<3)
             SELECT * FROM seqs) r ORDER BY r.k";
        assert_eq!(rows(&mut d,recursive),json!([]));
        assert_eq!(rows(&mut d,"SELECT r.locked FROM teams t CROSS JOIN LATERAL
            (SELECT inner_q.* FROM (WITH l(locked) AS (SELECT GET_LOCK('empty_cte',0))
             SELECT * FROM l) inner_q) r"),json!([]));
        assert_eq!(rows(&mut d,"SELECT IS_FREE_LOCK('empty_cte') AS available"),json!([{"available":1}]));
        let invalid = "SELECT r.* FROM teams t CROSS JOIN LATERAL
            (WITH c(a,b) AS (SELECT 1) SELECT * FROM c) r";
        let empty_error = d.execute(invalid,&[]).unwrap_err();
        assert!(empty_error.contains("column count mismatch"));
        d.execute("INSERT INTO teams VALUES(1,0)",&[]).unwrap();
        assert_eq!(d.execute(invalid,&[]).unwrap_err(),empty_error);
        assert_eq!(d.execute_prepared(stmt,&args,false).unwrap()["rows"],json!([{"k":1,"score":8}]));
        assert_eq!(rows(&mut d,recursive),json!([{"k":1},{"k":2},{"k":3}]));
    }
}

#[test]
fn empty_lateral_views_use_the_defining_schema_and_preserve_qualified_stars() {
    for profile in PROFILES {
        let mut d = sample(profile);
        d.exec("DELETE FROM teams; CREATE DATABASE lookup_db; USE lookup_db;
            CREATE TABLE events(k INT,score INT); INSERT INTO events VALUES(1,42);
            CREATE VIEW source_v AS SELECT * FROM events;
            CREATE VIEW nested_v AS SELECT s.* FROM source_v s;
            USE reports",false).unwrap();
        let sources = [
            "SELECT lookup_db.nested_v.* FROM lookup_db.nested_v",
            "SELECT v.* FROM lookup_db.nested_v v",
            "WITH input_rows AS (SELECT * FROM lookup_db.nested_v) SELECT * FROM input_rows",
            "SELECT a.* FROM (SELECT * FROM lookup_db.nested_v) a",
        ];
        for populated in [false,true] {
            if populated {
                d.execute("INSERT INTO teams VALUES(1,0)",&[]).unwrap();
            }
            for source in sources {
                let q = format!("SELECT r.k,r.score FROM teams t LEFT JOIN LATERAL
                    ({source}) r ON r.k=t.id");
                let expected = if populated { json!([{"k":1,"score":42}]) } else { json!([]) };
                assert_eq!(rows(&mut d,&q),expected,"{profile} {source}");
            }
        }
    }
}

#[test]
fn cte_names_are_local_and_output_aliases_are_applied_before_validation() {
    for profile in PROFILES {
        let mut d = sample(profile);
        d.execute("DELETE FROM teams",&[]).unwrap();
        for (body, code) in [
            ("WITH c AS (SELECT 1),c AS (SELECT 2) SELECT * FROM c","1066"),
            ("WITH c(x,X) AS (SELECT 1,2) SELECT 1 FROM c","1060"),
            ("WITH c AS (SELECT 1 AS x,2 AS x) SELECT 1 FROM c","1060"),
            ("WITH c(x) AS (SELECT 1,2) SELECT * FROM c","1353"),
        ] {
            for query in [body.to_owned(),format!("SELECT r.* FROM teams t CROSS JOIN LATERAL ({body}) r")] {
                let err = d.execute(&query,&[]).unwrap_err();
                assert!(err.starts_with(code),"{profile} {query}: {err}");
            }
        }
        assert_eq!(rows(&mut d,"WITH c(x,y) AS (SELECT 1 AS n,2 AS n) SELECT * FROM c"),
            json!([{"x":1,"y":2}]));
        assert_eq!(rows(&mut d,"WITH c AS (SELECT 1 AS k)
            SELECT c.k AS outer_k,r.k AS inner_k FROM c CROSS JOIN
            (WITH c AS (SELECT 2 AS k) SELECT * FROM c) r"),
            json!([{"outer_k":1,"inner_k":2}]));
    }
}

#[test]
fn empty_lateral_names_are_checked_without_evaluating_functions() {
    for profile in PROFILES {
        let mut d = sample(profile);
        d.execute("DELETE FROM teams",&[]).unwrap();
        for populated in [false,true] {
            if populated {
                d.execute("INSERT INTO teams VALUES(1,0)",&[]).unwrap();
            }
            for (body,code) in [
                ("SELECT t.bad AS x", "1054"),
                ("SELECT e.bad+1 AS x FROM events e", "1054"),
                ("SELECT t.id AS x FROM events t", "1054"),
                ("SELECT seq AS x FROM events WHERE team_id=t.bad", "1054"),
                ("SELECT a.seq AS x FROM events a JOIN events b ON b.bad=a.seq", "1054"),
                ("SELECT seq AS x FROM events a JOIN events b ON a.seq=b.seq", "1052"),
                ("SELECT 1 AS x FROM missing_source", "1146"),
            ] {
                let sql = format!("SELECT r.x FROM teams t CROSS JOIN LATERAL ({body}) r");
                let err = d.execute(&sql,&[]).unwrap_err();
                assert!(err.starts_with(code),"{profile} {populated} {sql}: {err}");
            }
            let sql = "SELECT r.x FROM teams t CROSS JOIN LATERAL
                (SELECT t.id+e.n AS x FROM events e WHERE e.seq=t.id) r";
            let expected = if populated {json!([{"x":6}])} else {json!([])};
            assert_eq!(rows(&mut d,sql),expected);
        }
    }
}

#[test]
fn declared_projection_types_survive_empty_and_null_results() {
    for profile in PROFILES {
        let mut d = sample(profile);
        d.enable_wire_columns();
        d.execute("CREATE TABLE readings(a TINYINT,b SMALLINT,c MEDIUMINT,d INT,e DOUBLE,f DECIMAL(6,2),g VARCHAR(8))",&[]).unwrap();
        let stmt = d.prepare("SELECT r.*,r.d AS other FROM readings r WHERE ?=1").unwrap();
        for insert in ["", "INSERT INTO readings VALUES(NULL,NULL,NULL,NULL,NULL,NULL,NULL)",
            "INSERT INTO readings VALUES(-1,-2,-3,-4,0.5,1.25,'ok')"] {
            if !insert.is_empty() { d.execute(insert,&[]).unwrap(); }
            assert_eq!(d.prepared_columns(stmt).iter().map(|(_,t)|*t).collect::<Vec<_>>(),vec![1,2,9,3,5,246,253,3]);
            for v in [0,1] {
                let result = d.execute_prepared(stmt,&[json!(v)],false).unwrap();
                assert_eq!(result["column_types"],json!([1,2,9,3,5,246,253,3]));
                assert_eq!(result["columns"],json!(["a","b","c","d","e","f","g","other"]));
            }
        }
    }
}

#[test]
fn declared_unsigned_and_decimal_fields_match_prepare_even_without_rows() {
    for profile in PROFILES {
        let mut d = sample(profile);
        d.enable_wire_columns();
        d.execute("CREATE TABLE widths(t TINYINT UNSIGNED,s SMALLINT UNSIGNED,m MEDIUMINT UNSIGNED,
            i INT UNSIGNED,b BIGINT,u BIGINT UNSIGNED,p DECIMAL(65,30),q DECIMAL(8),r DECIMAL,
            stamp DATETIME(6))",&[]).unwrap();
        let sql = "SELECT w.*, w.u AS repeat_u FROM widths w";
        let stmt = d.prepare(sql).unwrap();
        let fields = d.prepared_fields(stmt);
        let expected = [(1,true,3,0),(2,true,5,0),(9,true,8,0),(3,true,10,0),
            (8,false,20,0),(8,true,20,0),(246,false,67,30),(246,false,9,0),(246,false,11,0),
            (12,false,26,6),(8,true,20,0)];
        assert_eq!(fields.len(),expected.len());
        for ((_,ty),spec) in fields.iter().zip(expected) {
            assert_eq!((ty.code,ty.unsigned,ty.length,ty.decimals),spec);
        }
        for insert in ["","INSERT INTO widths(b,u) VALUES(-9223372036854775808,18446744073709551615)"] {
            if !insert.is_empty() { d.execute(insert,&[]).unwrap(); }
            let result = d.execute_prepared(stmt,&[],false).unwrap();
            assert_eq!(result,d.execute(sql,&[]).unwrap());
            for (i,(_,ty)) in fields.iter().enumerate() {
                assert_eq!(result["column_types"][i],ty.code);
                assert_eq!(result["column_metadata"][i],ty.metadata());
            }
            if !insert.is_empty() {
                assert_eq!(result["rows"][0][4],i64::MIN.to_string());
                assert_eq!(result["rows"][0][5],u64::MAX.to_string());
            }
        }
    }
}

#[test]
fn wire_types_follow_join_keys_derived_aliases_and_ctes() {
    for profile in PROFILES {
        let mut d = sample(profile);
        d.exec("CREATE TABLE left_data(v FLOAT,id INT UNSIGNED);
            CREATE TABLE right_data(p DECIMAL(8,3),id INT UNSIGNED,u BIGINT UNSIGNED);
            CREATE VIEW details AS SELECT id,u,p FROM right_data",false).unwrap();
        d.enable_wire_columns();
        for (sql,expected) in [
            ("SELECT * FROM left_data l JOIN right_data r USING(id)",vec![("id",3),("v",4),("p",246),("u",8)]),
            ("SELECT * FROM left_data l NATURAL JOIN right_data r",vec![("id",3),("v",4),("p",246),("u",8)]),
            ("SELECT l.*,r.* FROM left_data l RIGHT JOIN right_data r USING(id)",
                vec![("v",4),("id",3),("p",246),("id",3),("u",8)]),
            ("SELECT v AS f,d.* FROM left_data l LEFT JOIN (SELECT u,p FROM details) d(n,cost) ON TRUE",
                vec![("f",4),("n",8),("cost",246)]),
            ("WITH a(k,x,y) AS (SELECT * FROM details), b AS (SELECT * FROM a)
              SELECT b.y,l.id,b.x FROM left_data l JOIN b ON l.id=b.k",vec![("y",246),("id",3),("x",8)]),
            ("SELECT r.* FROM left_data l CROSS JOIN LATERAL
                (SELECT p,u FROM right_data WHERE id=l.id) r",vec![("p",246),("u",8)]),
        ] {
            let stmt = d.prepare(sql).unwrap();
            let fields = d.prepared_fields(stmt);
            let actual = fields.iter().map(|(n,t)|(n.as_str(),t.code)).collect::<Vec<_>>();
            assert_eq!(actual,expected,"{sql}");
            let result = d.execute_prepared(stmt,&[],false).unwrap();
            assert_eq!(result["rows"],json!([]));
            for (i,(name,ty)) in fields.iter().enumerate() {
                assert_eq!(result["columns"][i],*name);
                assert_eq!(result["column_types"][i],ty.code);
                assert_eq!(ty.unsigned,matches!(ty.code,3|8));
                if ty.code==246 { assert_eq!((ty.length,ty.decimals),(10,3)); }
            }
        }
    }
}

#[test]
fn float_precision_is_applied_before_filter_and_rollback() {
    for profile in PROFILES {
        let mut d = sample(profile);
        d.exec("CREATE TABLE samples(id INT PRIMARY KEY,f FLOAT,g FLOAT(24),h FLOAT(25),j FLOAT(53));
            INSERT INTO samples VALUES(1,16777217,-16777217,16777217,-16777217),
                (2,16777219,16777219,16777219,16777219)",false).unwrap();
        assert_eq!(rows(&mut d,"SELECT id FROM samples WHERE f=16777216 AND g=-16777216
            AND h=16777217 AND j=-16777217"),json!([{"id":1}]));
        assert_eq!(rows(&mut d,"SELECT id FROM samples WHERE f=16777220 AND g=16777220"),json!([{"id":2}]));
        let before = rows(&mut d,"SELECT * FROM samples ORDER BY id");
        d.execute("BEGIN",&[]).unwrap();
        d.execute("UPDATE samples SET f=? WHERE id=1",&[json!("33554433")]).unwrap();
        assert_eq!(rows(&mut d,"SELECT id FROM samples WHERE f=33554432"),json!([{"id":1}]));
        d.execute("ROLLBACK",&[]).unwrap();
        assert_eq!(rows(&mut d,"SELECT * FROM samples ORDER BY id"),before);
        assert!(d.execute("CREATE TABLE bad(f FLOAT(54))",&[]).unwrap_err().starts_with("1063"));
    }
}
