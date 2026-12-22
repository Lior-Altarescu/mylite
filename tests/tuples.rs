use mylite::Database;
use serde_json::{json, Value};

const PROFILES: [&str; 4] = ["8.4", "9.7", "26.7", "26.10"];

fn fixture(version: &str) -> Database {
    let mut db = Database::for_version(version).unwrap();
    db.exec("CREATE DATABASE tuple_test; USE tuple_test;
        CREATE TABLE entries(id INT PRIMARY KEY, a INT, b INT);
        INSERT INTO entries VALUES(1,1,1),(2,1,2),(3,2,NULL),(4,NULL,3),(5,3,4);
        CREATE TABLE pairs(owner INT, a INT, b INT);
        INSERT INTO pairs VALUES(1,1,1),(2,1,NULL),(3,3,4),(4,NULL,3)", false).unwrap();
    db
}

fn rows(db: &mut Database, sql: &str) -> Value {
    db.execute(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn tuple_comparison_matrix() {
    for version in PROFILES {
        let mut db = fixture(version);
        let stmt = db.prepare("SELECT (a,b)=(c,d) AS eqv, ROW(a,b)<>ROW(c,d) AS ne,
            (a,b)<(c,d) AS lt, (a,b)<=(c,d) AS le, (a,b)>(c,d) AS gt,
            (a,b)>=(c,d) AS ge, (a,b)<=>(c,d) AS safe
            FROM (SELECT ? AS a,? AS b,? AS c,? AS d) t").unwrap();
        let inputs = [None, Some(-1), Some(0), Some(1)];
        let pairs: Vec<_> = inputs.into_iter().flat_map(|a| inputs.map(|b| (a,b))).collect();
        for &(a,b) in &pairs {
            for &(c,d) in &pairs {
                let args = [json!(a),json!(b),json!(c),json!(d)];
                let result = db.execute_prepared(stmt, &args, false).unwrap();
                let first = a.zip(c).map(|(x,y)| x.cmp(&y));
                let second = b.zip(d).map(|(x,y)| x.cmp(&y));
                let eq = if [first,second].into_iter().flatten().any(|v| !v.is_eq()) {
                    Some(false)
                } else {
                    first.and(second).map(|_| true)
                };
                let cmp = first.and_then(|v| if v.is_eq() { second } else { Some(v) });
                assert_eq!(result["rows"], json!([{
                    "eqv":eq.map(i32::from), "ne":eq.map(|v| i32::from(!v)),
                    "lt":cmp.map(|v| i32::from(v.is_lt())), "le":cmp.map(|v| i32::from(v.is_le())),
                    "gt":cmp.map(|v| i32::from(v.is_gt())), "ge":cmp.map(|v| i32::from(v.is_ge())),
                    "safe":i32::from((a,b)==(c,d))
                }]), "{version} {args:?}");
            }
        }
    }
}

#[test]
fn tuple_lists_and_correlated_queries() {
    for version in PROFILES {
        let mut db = fixture(version);
        assert_eq!(rows(&mut db,"SELECT id,(a,b) IN ((1,NULL),ROW(1,1),(3,4)) AS hit,
            (a,b) NOT IN ((1,1),(1,2)) AS miss FROM entries ORDER BY id"),json!([
                {"id":1,"hit":1,"miss":0},{"id":2,"hit":null,"miss":0},
                {"id":3,"hit":0,"miss":1},{"id":4,"hit":null,"miss":1},{"id":5,"hit":1,"miss":1}
            ]));
        assert_eq!(rows(&mut db,"SELECT id, (e.a,e.b) IN (SELECT p.a,p.b FROM pairs p WHERE p.owner=e.id) AS hit,
            (e.a,e.b)=(SELECT p.a,p.b FROM pairs p WHERE p.owner=e.id) AS same FROM entries e ORDER BY id"),
            json!([{"id":1,"hit":1,"same":1},{"id":2,"hit":null,"same":null},
                {"id":3,"hit":0,"same":0},{"id":4,"hit":null,"same":null},{"id":5,"hit":0,"same":null}]));
        let stmt = db.prepare("SELECT id FROM entries e WHERE (e.a+?,e.b) IN
            (SELECT p.a+?,p.b FROM pairs p WHERE p.owner<=e.id AND p.owner>?) ORDER BY id").unwrap();
        for (min, expected) in [(0,json!([{"id":1},{"id":5}])),(2,json!([{"id":5}])),(5,json!([]))] {
            let v = db.execute_prepared(stmt,&[json!(5),json!(5),json!(min)],false).unwrap();
            assert_eq!(v["rows"], expected);
        }
        assert_eq!(rows(&mut db, "SELECT ('A','2.0')=('a',2) AS hit, (1,NULL)<(2,NULL) AS lt,
            (SELECT 1,2)<ROW(1,3) AS rev, (NULL,1) NOT IN (SELECT a,b FROM pairs WHERE owner<0) AS empty_set"),
            json!([{"hit":1,"lt":1,"rev":1,"empty_set":1}]));
    }
}

#[test]
fn tuple_writes_width_and_cardinality_errors() {
    for version in PROFILES {
        let mut db = fixture(version);
        let before = rows(&mut db,"SELECT * FROM entries ORDER BY id");
        db.execute("START TRANSACTION", &[]).unwrap();
        let update = db.execute("UPDATE entries SET b=b+? WHERE (a,b) IN (SELECT a,b FROM pairs) ORDER BY id DESC LIMIT ?",
            &[json!(10), json!(1)]).unwrap();
        assert_eq!(update["changedRows"], 1);
        assert_eq!(rows(&mut db,"SELECT id FROM entries WHERE (a,b)>(3,4)"),json!([{"id":5}]));
        assert_eq!(db.execute("DELETE FROM entries WHERE ROW(a,b) IN ((1,1),(1,2))", &[]).unwrap()["affectedRows"],2);
        db.execute("ROLLBACK", &[]).unwrap();
        for sql in ["DELETE FROM entries WHERE (a,b) IN ((1,2),(1,2,3))",
            "UPDATE entries SET a=1 WHERE (a,b)=(SELECT a FROM pairs WHERE owner=1)",
            "DELETE FROM entries WHERE (a,b) IN (SELECT a FROM pairs WHERE owner=0)",
            "SELECT ROW(1,2)","SELECT 1=(1,2)"] {
            assert!(db.execute(sql, &[]).unwrap_err().starts_with("1241"), "{sql}");
        }
        let e = db.execute("UPDATE entries AS e SET b=0 WHERE (e.a,e.b)=(SELECT p.a,p.b FROM pairs p WHERE p.owner<=e.id)", &[]).unwrap_err();
        assert!(e.starts_with("1242"), "{e}");
        assert_eq!(rows(&mut db,"SELECT * FROM entries ORDER BY id"), before);
    }
}
