use mylite::Database;
use serde_json::{json, Value};

const PROFILES: [&str; 4] = ["8.4", "9.7", "26.7", "26.10"];

fn fixture(version: &str) -> Database {
    let mut db = Database::for_version(version).unwrap();
    db.exec("CREATE DATABASE quantified; USE quantified;
        CREATE TABLE probes(id INT PRIMARY KEY, n INT);
        INSERT INTO probes VALUES(1,4),(2,8),(3,NULL),(4,1);
        CREATE TABLE checks_list(pid INT, v INT);
        INSERT INTO checks_list VALUES(1,NULL),(1,4),(2,3),(2,5),(3,1)", false).unwrap();
    db
}

fn rows(db: &mut Database, sql: &str) -> Value {
    db.execute(sql,&[]).unwrap_or_else(|e| panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn all_scalar_operators_on_subsets() {
    for version in PROFILES {
        let mut db = fixture(version);
        db.exec("CREATE TABLE sets_data(bucket INT, n INT)",false).unwrap();
        let values = [None, Some(-1), Some(0), Some(2)];
        for mask in 0..16 {
            for (i,v) in values.iter().enumerate() {
                if mask & (1 << i) != 0 {
                    db.execute("INSERT INTO sets_data VALUES(?,?)",&[json!(mask),json!(v)]).unwrap();
                }
            }
        }
        for op in ["=", "<>", "<", "<=", ">", ">="] {
            for quantifier in ["ALL","ANY","SOME"] {
                let sql = format!("SELECT ? {op} {quantifier}(SELECT n FROM sets_data WHERE bucket=?) AS hit");
                let stmt = db.prepare(&sql).unwrap();
                for mask in 0..16 {
                    for lhs in values {
                        let actual = db.execute_prepared(stmt, &[json!(lhs),json!(mask)],false).unwrap();
                        let comparisons: Vec<_> = values.iter().enumerate()
                            .filter(|(i,_)| mask & (1 << i) != 0)
                            .map(|(_,rhs)| lhs.zip(*rhs).map(|(a,b)| match op {
                                "=" => a==b, "<>" => a!=b, "<" => a<b, "<=" => a<=b,
                                ">" => a>b, ">=" => a>=b, _ => unreachable!(),
                            })).collect();
                        let yes = comparisons.contains(&Some(true));
                        let no = comparisons.contains(&Some(false));
                        let unknown = comparisons.contains(&None);
                        let expected = match quantifier {
                            "ALL" if no => Some(0),
                            "ANY" | "SOME" if yes => Some(1),
                            _ if unknown => None,
                            "ALL" => Some(1),
                            _ => Some(0),
                        };
                        assert_eq!(actual["rows"], json!([{"hit":expected}]),
                            "{version} {sql} lhs={lhs:?} mask={mask}");
                    }
                }
            }
        }
    }
}

#[test]
fn correlated_projections_rebind_and_respect_empty_groups() {
    for version in PROFILES {
        let mut db = fixture(version);
        let sql = "SELECT p.id,
            p.n+? = SOME(SELECT v+? FROM checks_list c WHERE c.pid=p.id AND c.pid>?) AS hit,
            p.n > ALL(SELECT v FROM checks_list c WHERE c.pid=p.id) AS higher,
            NOT (p.n <> ALL(SELECT v FROM checks_list c WHERE c.pid=p.id)) AS member
            FROM probes p WHERE p.id>=? ORDER BY p.id";
        let stmt = db.prepare(sql).unwrap();
        let first = db.execute_prepared(stmt,&[json!(7),json!(7),json!(0),json!(1)],false).unwrap();
        assert_eq!(first["rows"], json!([
            {"id":1,"hit":1,"higher":0,"member":1},
            {"id":2,"hit":0,"higher":1,"member":0},
            {"id":3,"hit":null,"higher":null,"member":null},
            {"id":4,"hit":0,"higher":1,"member":0}
        ]));
        let next = db.execute_prepared(stmt,&[json!(0),json!(3),json!(1),json!(2)],false).unwrap();
        assert_eq!(next["rows"][0], json!({"id":2,"hit":1,"higher":1,"member":0}));
        assert_eq!(rows(&mut db, "SELECT NULL=ANY(SELECT n FROM probes WHERE id<0) AS a,
            NULL=ALL(SELECT n FROM probes WHERE id<0) AS b,
            1>ALL(SELECT MAX(n) FROM probes WHERE id<0) AS c,
            '02'=SOME(SELECT 1 UNION ALL SELECT 2) AS d"), json!([{"a":0,"b":1,"c":null,"d":1}]));
    }
}

#[test]
fn quantified_writes_and_invalid_subqueries_are_atomic() {
    for version in PROFILES {
        let mut db = fixture(version);
        let before = rows(&mut db,"SELECT * FROM probes ORDER BY id");
        db.execute("START TRANSACTION",&[]).unwrap();
        let changed = db.execute("UPDATE probes p SET n=n+? WHERE n>ALL(
            SELECT v FROM checks_list c WHERE c.pid=p.id AND v>=?)", &[json!(10),json!(0)]).unwrap();
        assert_eq!(changed["changedRows"],2);
        assert_eq!(rows(&mut db,"SELECT n FROM probes ORDER BY id"),
            json!([{"n":4},{"n":18},{"n":null},{"n":11}]));
        let deleted = db.execute("DELETE FROM probes WHERE n=ANY(SELECT v FROM checks_list)",&[]).unwrap();
        assert_eq!(deleted["affectedRows"],1);
        db.execute("ROLLBACK",&[]).unwrap();
        for (expr,code) in [
            ("n>ALL(SELECT v,pid FROM checks_list)","1241"),
            ("n=ANY(SELECT n FROM probes)","1093"),
            ("n=ANY(SELECT v FROM checks_list LIMIT 1)","1235"),
            ("n IN (SELECT v FROM checks_list LIMIT 1)","1235"),
            ("n=ANY(5)","1064"),
            ("(n,id)>ALL(SELECT v,pid FROM checks_list)","1241"),
        ] {
            let err = db.execute(&format!("DELETE FROM probes WHERE {expr}"),&[]).unwrap_err();
            assert!(err.starts_with(code), "{expr} {err}");
        }
        assert_eq!(rows(&mut db,"SELECT * FROM probes ORDER BY id"),before);
    }
}
