use mylite::Database;
use serde_json::{json, Value};

const PROFILES: [&str; 4] = ["8.4", "9.7", "26.7", "26.10"];

fn row(db: &mut Database, sql: &str) -> Value {
    db.execute(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"))["rows"][0].take()
}

#[test]
fn mixed_operands_share_numeric_and_collation_rules() {
    for version in PROFILES {
        let mut db = Database::for_version(version).unwrap();
        for (left, right, equal) in [
            ("'  42units'", "42", true),
            ("'1.25E+2units'", "125", true),
            ("'1.25e-1'", "0.125", true),
            ("'12e+'", "12", true),
            ("'not numeric'", "0", true),
            ("'1.50'", "1.500", true),
            ("'001'", "'1'", false),
            ("'1e2'", "'100'", false),
            ("'0'", "2", false),
            ("18446744073709551615", "18446744073709551615.00", true),
            ("18446744073709551615", "18446744073709551614.99", false),
        ] {
            for (a, b) in [(left, right), (right, left)] {
                let sql = format!("SELECT {a}={b} AS eq, {a}<=>{b} AS safe_eq,
                    {a} IN ({b}) AS member_ok, {a} NOT IN ({b},NULL) AS absent,
                    NULLIF({a},{b}) IS NULL AS nulled,
                    CASE {a} WHEN {b} THEN 1 ELSE 0 END AS chosen");
                let bit = i64::from(equal);
                let absent = if equal { json!(0) } else { Value::Null };
                assert_eq!(row(&mut db,&sql), json!({
                    "eq":bit, "safe_eq":bit, "member_ok":bit,
                    "absent":absent, "nulled":bit, "chosen":bit
                }), "{version}: {sql}");
            }
        }
    }
}

#[test]
fn three_valued_predicates_and_boolean_operators() {
    let values = [
        ("NULL", None), ("0", Some(false)), ("-1", Some(true)),
        ("0.001", Some(true)), ("'0tail'", Some(false)), ("'x'", Some(false)),
        ("'1.3e-2'", Some(true)), ("18446744073709551615", Some(true)),
    ];
    let number = |b: Option<bool>| b.map(i64::from);
    for version in PROFILES {
        let mut db = Database::for_version(version).unwrap();
        for (a, x) in values {
            let sql = format!("SELECT {a} IS TRUE AS t, {a} IS NOT TRUE AS nt,
                {a} IS FALSE AS f, {a} IS NOT FALSE AS nf,
                {a} IS UNKNOWN AS u, {a} IS NOT UNKNOWN AS nu, NOT ({a}) AS neg");
            assert_eq!(row(&mut db,&sql), json!({
                "t":i64::from(x==Some(true)), "nt":i64::from(x!=Some(true)),
                "f":i64::from(x==Some(false)), "nf":i64::from(x!=Some(false)),
                "u":i64::from(x.is_none()), "nu":i64::from(x.is_some()),
                "neg":number(x.map(|v| !v))
            }), "{sql}");
            for (b, y) in values {
                let sql = format!("SELECT ({a}) AND ({b}) AS both,
                    ({a}) OR ({b}) AS either, ({a}) XOR ({b}) AS one_only");
                let both = match (x,y) {
                    (Some(false),_) | (_,Some(false)) => Some(false),
                    (Some(true),Some(true)) => Some(true),
                    _ => None,
                };
                let either = match (x,y) {
                    (Some(true),_) | (_,Some(true)) => Some(true),
                    (Some(false),Some(false)) => Some(false),
                    _ => None,
                };
                assert_eq!(row(&mut db,&sql),json!({
                    "both":number(both), "either":number(either),
                    "one_only":number(x.zip(y).map(|(l,r)| l != r))
                }), "{version}: {sql}");
            }
        }
    }
}

#[test]
fn prepared_simple_case_binds_in_text_order_and_never_matches_null() {
    let mut db = Database::new();
    let id = db.prepare("SELECT CASE ? WHEN NULL THEN 99 WHEN ? THEN ?
        WHEN ? THEN ? ELSE ? END AS choice, ? AS tail_value").unwrap();
    for (v, choice) in [(json!("2a"), 7), (json!(4), 9), (Value::Null, 0)] {
        let params = [v, json!(2), json!(7), json!(4), json!(9), json!(0), json!("end")];
        assert_eq!(db.execute_prepared(id,&params,false).unwrap()["rows"],
            json!([{"choice":choice,"tail_value":"end"}]));
    }
    let sql = "SELECT CASE NULL WHEN NULL THEN 1 END AS missing,
        NULL <=> NULL AS same_value, NULL IN (NULL) AS unknown_value,
        0 AND (9223372036854775807+1) AS skipped_and,
        1 OR (9223372036854775807+1) AS skipped_or";
    assert_eq!(row(&mut db,sql),json!({
        "missing":null,"same_value":1,"unknown_value":null,"skipped_and":0,"skipped_or":1
    }));
}

#[test]
fn mixed_predicates_on_indexed_columns_and_updates() {
    for version in PROFILES {
        let mut db = Database::for_version(version).unwrap();
        db.exec("CREATE TABLE readings(id INT PRIMARY KEY, label VARCHAR(24),
            active INT, INDEX by_label(label));
            INSERT INTO readings VALUES (1,'001',NULL),(2,'1.0e0x',0),
                (3,'other',-2),(4,NULL,1)",false).unwrap();
        for predicate in ["label=1", "1=label", "label IN (1)", "label<=>1",
            "CASE label WHEN 1 THEN 1 ELSE 0 END"] {
            let sql = format!("SELECT id FROM readings WHERE {predicate} ORDER BY id");
            assert_eq!(db.execute(&sql,&[]).unwrap()["rows"],json!([{"id":1},{"id":2}]),"{sql}");
        }
        let matched = db.execute("SELECT id FROM readings WHERE label='001'", &[]).unwrap();
        assert_eq!(matched["rows"],json!([{"id":1}]));
        db.execute("UPDATE readings SET label=CASE active WHEN 0 THEN 'off' ELSE 'unset' END
            WHERE active IS NOT TRUE", &[]).unwrap();
        assert_eq!(db.execute("SELECT label FROM readings ORDER BY id", &[]).unwrap()["rows"],
            json!([{"label":"unset"},{"label":"off"},{"label":"other"},{"label":null}]));
        db.execute("DELETE FROM readings WHERE active IS UNKNOWN",&[]).unwrap();
        assert_eq!(row(&mut db,"SELECT COUNT(*) AS n FROM readings"),json!({"n":3}));
    }
}

#[test]
fn collation_and_null_behavior_are_preserved_for_text_operands() {
    let mut db = Database::new();
    db.exec("CREATE TABLE titles(id INT PRIMARY KEY,
        folded VARCHAR(16) COLLATE utf8mb4_0900_ai_ci,
        exact_title VARCHAR(16) COLLATE utf8mb4_0900_bin);
        INSERT INTO titles VALUES(1,'Café','Café'),(2,NULL,NULL)",false).unwrap();
    let sql = "SELECT id, folded IN ('CAFE') AS folded_match,
        exact_title IN ('CAFE') AS exact_match,
        CASE folded WHEN 'cafe' THEN 1 ELSE 0 END AS chosen,
        NULLIF(exact_title,'cafe') AS kept,
        NULLIF(folded,'cafe') AS removed FROM titles ORDER BY id";
    assert_eq!(db.execute(sql,&[]).unwrap()["rows"],json!([
        {"id":1,"folded_match":1,"exact_match":0,"chosen":1,"kept":"Café","removed":null},
        {"id":2,"folded_match":null,"exact_match":null,"chosen":0,"kept":null,"removed":null}
    ]));
}

#[test]
fn common_types_precede_set_membership_ordering_and_pagination() {
    for version in PROFILES {
        let mut db = Database::for_version(version).unwrap();
        for (sql, expected) in [
            ("SELECT 1 AS v INTERSECT SELECT 1.00", json!([{"v":"1.00"}])),
            ("SELECT 1 AS v EXCEPT SELECT 1.00", json!([])),
            ("SELECT 1.2 AS v UNION SELECT 1.20", json!([{"v":"1.20"}])),
            ("SELECT 'A' AS v UNION SELECT 'a'", json!([{"v":"A"}])),
            ("SELECT 2 AS v UNION ALL SELECT '10' ORDER BY 1",json!([{"v":"10"},{"v":"2"}])),
            ("SELECT 2 AS v UNION ALL SELECT '10' ORDER BY 1 LIMIT 1",json!([{"v":"10"}])),
            ("SELECT '007' AS v UNION SELECT 7 ORDER BY 1",json!([{"v":"007"},{"v":"7"}])),
            ("SELECT 1 AS n, 'Café' AS t INTERSECT SELECT 1.0, 'cafe'",json!([{"n":"1.0","t":"Café"}])),
            ("SELECT NULL AS n UNION SELECT NULL",json!([{"n":null}])),
            ("SELECT 18446744073709551615 AS v UNION SELECT 18446744073709551615.00",
                json!([{"v":"18446744073709551615.00"}])),
        ] {
            assert_eq!(db.execute(sql,&[]).unwrap()["rows"], expected, "{version} {sql}");
        }
        db.execute("SET NAMES utf8mb4 COLLATE utf8mb4_0900_bin", &[]).unwrap();
        assert_eq!(db.execute("SELECT 'A' AS v UNION SELECT 'a' ORDER BY 1", &[]).unwrap()["rows"],
            json!([{"v":"A"},{"v":"a"}]));
    }
}

#[test]
fn comparison_functions_coerce_lists_as_a_whole() {
    let mut db = Database::new();
    let sql = "SELECT FIELD('7','07',7) AS mixed, FIELD('7','07','7') AS strings_only,
        FIELD(NULL,NULL,1) AS missing, FIELD('ABC','abc') AS folded,
        GREATEST(7,1.20) AS high, LEAST(7,1.20) AS low,
        LEAST(NULL,1) AS unknown_value, STRCMP('Café','cafe') AS same";
    assert_eq!(row(&mut db,sql), json!({"mixed":1,"strings_only":2,"missing":0,
        "folded":1,"high":"7.00","low":"1.20","unknown_value":null,"same":0}));
    db.execute("SET NAMES utf8mb4 COLLATE utf8mb4_0900_bin", &[]).unwrap();
    assert_eq!(row(&mut db,"SELECT STRCMP('A','a') AS v, FIELD('A','a') AS f"),
        json!({"v":-1,"f":0}));
}

#[test]
fn empty_set_branches_preserve_declared_scale_and_text_order() {
    for profile in PROFILES {
        let mut db = Database::for_version(profile).unwrap();
        db.exec("CREATE DATABASE mix; USE mix;
            CREATE TABLE prices(p DECIMAL(8,3),t VARCHAR(20));
            CREATE TABLE counts(n INT); INSERT INTO counts VALUES (2),(10),(2);
            CREATE VIEW empty_prices AS SELECT p,t FROM prices",false).unwrap();
        for (sql,want) in [
            ("SELECT 7 AS x UNION ALL SELECT p FROM prices",json!([{"x":"7.000"}])),
            ("SELECT p AS x FROM prices UNION ALL SELECT 7",json!([{"x":"7.000"}])),
            ("SELECT 7 AS x EXCEPT SELECT t FROM prices",json!([{"x":"7"}])),
            ("SELECT 1 AS x UNION SELECT 2.000 WHERE FALSE",json!([{"x":"1.000"}])),
            ("SELECT 1 AS x UNION ALL (SELECT 2.000 LIMIT 0)",json!([{"x":"1.000"}])),
            ("SELECT -3 AS x UNION SELECT 1.00 WHERE FALSE",json!([{"x":"-3.00"}])),
            ("SELECT n AS x FROM counts UNION SELECT t FROM empty_prices ORDER BY 1",json!([{"x":"10"},{"x":"2"}])),
            ("SELECT n AS x FROM counts EXCEPT ALL SELECT p FROM prices ORDER BY 1 LIMIT 2",
                json!([{"x":"2.000"},{"x":"2.000"}])),
            ("WITH a(x) AS (SELECT p FROM prices), b AS (SELECT * FROM a)
                SELECT 1 AS x UNION ALL SELECT x FROM b",json!([{"x":"1.000"}])),
            ("SELECT 2 AS x UNION ALL SELECT d.p FROM (SELECT p FROM prices) d",json!([{"x":"2.000"}])),
            ("SELECT 1 AS x UNION ALL SELECT NULL",json!([{"x":1},{"x":null}])),
            ("SELECT 1 AS x UNION SELECT 1.00 UNION SELECT 1.000 WHERE FALSE",json!([{"x":"1.000"}])),
        ] {
            assert_eq!(db.execute(sql,&[]).unwrap_or_else(|e|panic!("{sql}: {e}"))["rows"],want,"{profile} {sql}");
        }
    }
}

#[test]
fn prepared_set_multiplicities_include_empty_and_all_null_inputs() {
    for profile in PROFILES {
        let mut db = Database::for_version(profile).unwrap();
        db.exec("CREATE DATABASE mix; USE mix; CREATE TABLE a(id INT,n INT);
            CREATE TABLE b(id INT,n DECIMAL(8,2));
            INSERT INTO a VALUES(1,NULL),(2,2),(3,2),(4,10);
            INSERT INTO b VALUES(1,NULL),(2,NULL),(3,2),(4,3)",false).unwrap();
        let a = [None,Some(2),Some(2),Some(10)];
        let b = [None,None,Some(2),Some(3)];
        for (lhs,rhs,x,y) in [("a","b",a,b),("b","a",b,a)] {
            for op in ["UNION","INTERSECT","EXCEPT"] {
                for all in [false,true] {
                    let suffix = if all {"ALL"} else {""};
                    let sql = format!("SELECT n AS v FROM {lhs} WHERE id<=? {op} {suffix}
                        SELECT n FROM {rhs} WHERE id<=? ORDER BY 1");
                    let stmt = db.prepare(&sql).unwrap();
                    for i in 0..=4 {
                        for j in 0..=4 {
                            let mut expected = vec![];
                            for n in [None,Some(2),Some(3),Some(10)] {
                                let count = |slice: &[Option<i32>]| slice.iter().filter(|&&v|v==n).count();
                                let (mut l,mut r) = (count(&x[..i]),count(&y[..j]));
                                if !all { l=l.min(1); r=r.min(1); }
                                let copies = match op {
                                    "UNION" if all => l+r,
                                    "UNION" => l.max(r),
                                    "INTERSECT" => l.min(r),
                                    _ => l.saturating_sub(r),
                                };
                                for _ in 0..copies { expected.push(json!({"v":n.map(|k|format!("{k}.00"))})); }
                            }
                            let result = db.execute_prepared(stmt,&[json!(i),json!(j)],false).unwrap();
                            assert_eq!(result["rows"],json!(expected),"{profile} {sql} {i} {j}");
                        }
                    }
                }
            }
        }
    }
}
