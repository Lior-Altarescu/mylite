use mylite::Database;
use serde_json::{json,Value};

const PROFILES: [&str;4] = ["8.4","9.7","26.7","26.10"];

fn fixture(version: &str) -> Database {
    let mut db = Database::for_version(version).unwrap();
    db.exec("CREATE DATABASE nested_test; USE nested_test;
        CREATE TABLE entries(id INT PRIMARY KEY,a INT,b INT);
        INSERT INTO entries VALUES (1,1,2),(2,1,NULL),(3,2,4),(4,NULL,2);
        CREATE TABLE lookup(id INT,a INT,b INT);
        INSERT INTO lookup VALUES (1,1,2),(2,1,NULL),(3,3,4)",false).unwrap();
    db
}

fn rows(db: &mut Database, sql: &str) -> Value {
    db.execute(sql,&[]).unwrap_or_else(|e|panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn nested_predicate_matrix() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let stmt = db.prepare("SELECT ((a,b),c)=ROW(ROW(x,y),z) AS eqv,
            (a,(b,c))<>(x,(y,z)) AS ne, ROW(a,ROW(b,c))<ROW(x,(y,z)) AS lt,
            ((a,b),c)>=(ROW(x,y),z) AS ge, ((a,b),c)<=>((x,y),z) AS safe,
            (a,(b,c)) IN ((x,(y,z)),(8,(9,10))) AS hit,
            ((SELECT a,b),c)=((SELECT x,y),z) AS sub_eq,
            ROW(a,(SELECT b,c))<ROW(x,(SELECT y,z)) AS sub_lt,
            (a,(SELECT b,c)) IN ((x,(SELECT y,z)),(8,(9,10))) AS sub_hit
            FROM (SELECT ? AS a,? AS b,? AS c,? AS x,? AS y,? AS z) t").unwrap();
        let vals = [None,Some(-1),Some(1)];
        let triples: Vec<_> = (0..27).map(|i| [vals[i/9],vals[i/3%3],vals[i%3]]).collect();
        for a in &triples {
            for b in &triples {
                let args: Vec<_> = a.iter().chain(b).map(|x|json!(x)).collect();
                let got = db.execute_prepared(stmt,&args,false).unwrap();
                let mut equal = Some(true);
                let mut ordering = Some(std::cmp::Ordering::Equal);
                for (x,y) in a.iter().zip(b) {
                    let cmp = x.zip(*y).map(|(x,y)| x.cmp(&y));
                    if ordering.is_some_and(|v|v.is_eq()) { ordering = cmp; }
                    if cmp.is_some_and(|v|!v.is_eq()) { equal=Some(false); }
                    if cmp.is_none() && equal!=Some(false) { equal=None; }
                }
                let hit = if a.iter().all(Option::is_none) {None} else {equal};
                assert_eq!(got["rows"],json!([{
                    "eqv":equal.map(i32::from),"ne":equal.map(|v|i32::from(!v)),
                    "lt":ordering.map(|v|i32::from(v.is_lt())),"ge":ordering.map(|v|i32::from(v.is_ge())),
                    "safe":i32::from(a==b),"hit":hit.map(i32::from),
                    "sub_eq":equal.map(i32::from),"sub_lt":ordering.map(|v|i32::from(v.is_lt())),
                    "sub_hit":hit.map(i32::from)
                }]),"{profile} {args:?}");
            }
        }
    }
}

#[test]
fn nested_shapes_validate_even_with_equal_leaf_counts() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        for sql in [
            "SELECT ((1,2),3)=(1,(2,3))",
            "SELECT (1,(2,3)) IN ((1,(2,3)),(1,2,3))",
            "SELECT ((1,2),3) IN (SELECT a,b,id FROM entries WHERE id<0)",
            "SELECT (1,(2,3))=(SELECT a,b,id FROM entries WHERE id=1)",
            "SELECT (SELECT a,b FROM entries WHERE id=1)=(SELECT a FROM entries WHERE id=1)",
            "SELECT (SELECT a,b FROM entries WHERE id=1) IN (SELECT a FROM lookup)"
        ] {
            assert!(db.execute(sql,&[]).unwrap_err().starts_with("1241"),"{sql}");
        }
        assert_eq!(rows(&mut db,"SELECT ((1,2),3) IN (((1,2),3)) AS hit,
            (1,(NULL,2))=(1,(NULL,3)) AS eqv,(0,(NULL,3))<(1,(2,3)) AS early_n,
            ROW(1,ROW(NULL,2)) NOT IN ((1,(1,2)),(2,(1,2))) AS miss"),
            json!([{"hit":1,"eqv":0,"early_n":1,"miss":null}]));
    }
}

#[test]
fn both_subquery_operands_can_be_correlated() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let stmt = db.prepare("SELECT e.id,
            (SELECT a+?,b FROM entries WHERE id=e.id)=(SELECT a+?,b FROM lookup WHERE id=e.id) AS eqv,
            (SELECT ?,?)=(SELECT a,b FROM lookup WHERE id=e.id) AS rhs_n,
            (SELECT e.a,e.b) IN (SELECT a,b FROM lookup WHERE id<=?) AS hit
            FROM entries e ORDER BY e.id").unwrap();
        let args = [2,2,1,2,3].map(|v|json!(v));
        assert_eq!(db.execute_prepared(stmt,&args,false).unwrap()["rows"],json!([
            {"id":1,"eqv":1,"rhs_n":1,"hit":1},{"id":2,"eqv":null,"rhs_n":null,"hit":null},
            {"id":3,"eqv":0,"rhs_n":0,"hit":0},{"id":4,"eqv":null,"rhs_n":null,"hit":null}
        ]));
        assert_eq!(rows(&mut db,"SELECT (SELECT 1,2)=(SELECT 1,2) AS ok_n,
            (SELECT 1) + (SELECT 2) AS n,(SELECT 1) < (SELECT 2) AS lt,
            (SELECT a,b FROM lookup WHERE id=7)=(SELECT 1,2) AS missing_n"),
            json!([{"ok_n":1,"n":3,"lt":1,"missing_n":null}]));
        assert_eq!(rows(&mut db,"SELECT id FROM entries e WHERE (e.a,e.b)
            IN ((SELECT 5,6),(SELECT a,b FROM lookup WHERE id=e.id)) ORDER BY id"),json!([{"id":1}]));
    }
}

#[test]
fn nested_writes_rollback_on_subquery_cardinality_error() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let before = rows(&mut db,"SELECT * FROM entries ORDER BY id");
        let sql = "UPDATE entries AS e SET b=42 WHERE (SELECT e.a,e.b)=
             (SELECT a,b FROM lookup WHERE id<=e.id)";
        assert!(db.execute(sql,&[]).unwrap_err().starts_with("1242"));
        assert_eq!(rows(&mut db,"SELECT * FROM entries ORDER BY id"),before);
        db.execute("BEGIN",&[]).unwrap();
        assert_eq!(db.execute("UPDATE entries SET b=? WHERE (id,(a,b)) IN
            ((?,(?,?)),(3,(2,4)))",&[json!(9),json!(1),json!(1),json!(2)]).unwrap()["changedRows"],2);
        assert_eq!(db.execute("DELETE FROM entries WHERE ((a,b),id)=((1,9),1)",&[]).unwrap()["affectedRows"],1);
        db.execute("ROLLBACK",&[]).unwrap();
        assert_eq!(rows(&mut db,"SELECT * FROM entries ORDER BY id"),before);
    }
}

#[test]
fn subqueries_inside_constructors_preserve_shape_and_order() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        assert_eq!(rows(&mut db,"SELECT ROW((SELECT 1,2),3)=ROW((1,2),3) AS eqv,
            (1,(SELECT a,b FROM lookup WHERE id=99))=(1,(2,3)) AS absent,
            ((SELECT a,b FROM lookup WHERE id=99),1)<=>((NULL,NULL),1) AS safe,
            (1,(SELECT 2))=(1,2) AS scalar_n,
            (1,(2,3)) IN ((1,(SELECT 2,3)),(2,(4,5))) AS hit,
            (1,(2,(SELECT 3,4))) < (1,(2,(SELECT 3,5))) AS lt"),
            json!([{"eqv":1,"absent":null,"safe":1,"scalar_n":1,"hit":1,"lt":1}]));
        for sql in [
            "SELECT (1,(SELECT 2,3))=((1,2),3)",
            "SELECT ((SELECT 1,2),3)=(1,2,3)",
            "SELECT (1,(SELECT 2,3)) IN ((1,(2,3)),(1,(SELECT 2)))",
            "SELECT ((SELECT a,b FROM lookup WHERE id<0),3)=(1,3)",
        ] {
            assert!(db.execute(sql,&[]).unwrap_err().starts_with("1241"),"{sql}");
        }
    }
}

#[test]
fn correlated_nested_queries_bind_both_sides_and_recover() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let stmt = db.prepare("SELECT e.id,ROW(?,(SELECT a+?,b FROM lookup WHERE id=e.id))
            <=> (?,(SELECT e.a+?,e.b)) AS safe,
            ((e.a,e.b),?) IN (((SELECT a,b FROM lookup WHERE id=e.id),?),((8,9),0)) AS hit
            FROM entries e WHERE e.id<=? ORDER BY e.id").unwrap();
        assert_eq!(db.execute_prepared(stmt,&[5,2,5,2,7,7,4].map(|n|json!(n)),false).unwrap()["rows"],
            json!([{"id":1,"safe":1,"hit":1},{"id":2,"safe":1,"hit":null},
                   {"id":3,"safe":0,"hit":0},{"id":4,"safe":0,"hit":null}]));
        assert_eq!(db.execute_prepared(stmt,&[5,2,6,2,7,8,1].map(|n|json!(n)),false).unwrap()["rows"],
            json!([{"id":1,"safe":0,"hit":0}]));
        let before = rows(&mut db,"SELECT * FROM entries ORDER BY id");
        let update = db.prepare("UPDATE entries AS e SET b=42 WHERE (e.id,(e.a,e.b))=
            (e.id,(SELECT a,b FROM lookup WHERE id<=e.id AND id<=?))").unwrap();
        assert!(db.execute_prepared(update,&[json!(2)],false).unwrap_err().starts_with("1242"));
        assert_eq!(rows(&mut db,"SELECT * FROM entries ORDER BY id"),before);
        assert_eq!(db.execute_prepared(update,&[json!(1)],false).unwrap()["changedRows"],1);
    }
}
