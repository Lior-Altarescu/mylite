use mylite::Database;
use serde_json::{json,Value};

const PROFILES: [&str;4] = ["8.4","9.7","26.7","26.10"];

fn fixture(version: &str) -> Database {
    let mut db = Database::for_version(version).unwrap();
    db.exec("CREATE DATABASE reports; USE reports;
        CREATE TABLE sales(region INT, shop INT, amount INT);
        INSERT INTO sales VALUES (1,NULL,5),(1,10,3),(1,10,7),(1,11,NULL),(2,10,9)",false).unwrap();
    db
}

fn rows(db: &mut Database, sql: &str) -> Value {
    db.execute(sql,&[]).unwrap_or_else(|e| panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn aggregate_expressions_and_having() {
    for version in PROFILES {
        let mut db = fixture(version);
        let sql = "SELECT region, SUM(amount)+1 AS adjusted, ROUND(AVG(amount),1) AS mean_n,
            SUM(amount)/COUNT(amount) AS ratio, CASE WHEN COUNT(*)>1 THEN MAX(amount) ELSE 0 END AS best
            FROM sales GROUP BY region HAVING SUM(amount) IS NOT NULL ORDER BY SUM(amount)+1 DESC";
        assert_eq!(rows(&mut db,sql),json!([
            {"region":1,"adjusted":"16","mean_n":"5.0","ratio":"5.0000","best":7},
            {"region":2,"adjusted":"10","mean_n":"9.0","ratio":"9.0000","best":0}
        ]));
        assert_eq!(rows(&mut db,"SELECT COUNT(*)+1 AS total,COALESCE(SUM(amount),0) AS n
            FROM sales WHERE region<0 HAVING MAX(amount) IS NULL"),json!([{"total":1,"n":0}]));
        assert_eq!(rows(&mut db,"SELECT region FROM sales GROUP BY region
            HAVING SUM(amount) BETWEEN 8 AND 10"), json!([{"region":2}]));
        assert!(db.execute("SELECT shop+SUM(amount) FROM sales GROUP BY region",&[]).is_err());
    }
}

#[test]
fn rollup_preserves_null_groups_and_uses_all_rows() {
    for version in PROFILES {
        let mut db = fixture(version);
        let sql = "SELECT region,shop,GROUPING(region,shop) AS mask,COUNT(*) AS n,
            SUM(amount) AS total, ROUND(AVG(amount),1) AS mean_n, COUNT(DISTINCT shop) AS places
            FROM sales GROUP BY region,shop WITH ROLLUP";
        assert_eq!(rows(&mut db,sql),json!([
            {"region":1,"shop":null,"mask":0,"n":1,"total":"5","mean_n":"5.0","places":0},
            {"region":1,"shop":10,"mask":0,"n":2,"total":"10","mean_n":"5.0","places":1},
            {"region":1,"shop":11,"mask":0,"n":1,"total":null,"mean_n":null,"places":1},
            {"region":1,"shop":null,"mask":1,"n":4,"total":"15","mean_n":"5.0","places":2},
            {"region":2,"shop":10,"mask":0,"n":1,"total":"9","mean_n":"9.0","places":1},
            {"region":2,"shop":null,"mask":1,"n":1,"total":"9","mean_n":"9.0","places":1},
            {"region":null,"shop":null,"mask":3,"n":5,"total":"24","mean_n":"6.0","places":2}
        ]));
        assert_eq!(rows(&mut db, "SELECT IF(GROUPING(region),-1,region) AS area,
            SUM(amount) AS total FROM sales GROUP BY region,shop WITH ROLLUP
            HAVING GROUPING(shop)=1 ORDER BY GROUPING(region) DESC,area"),
            json!([{"area":-1,"total":"24"},{"area":1,"total":"15"},{"area":2,"total":"9"}]));
        assert!(db.execute("SELECT GROUPING(shop) FROM sales GROUP BY region WITH ROLLUP",&[]).is_err());
    }
}

#[test]
fn prepared_aggregate_parameter_order() {
    for version in PROFILES {
        let mut db = fixture(version);
        let stmt = db.prepare("SELECT region, ?+SUM(amount*?)-? AS adjusted
            FROM sales WHERE region>=? GROUP BY region
            HAVING ? < SUM(amount+?) AND COUNT(*)>=?
            ORDER BY SUM(amount*?) DESC LIMIT ?").unwrap();
        let args = [10,2,3,1,10,1,1,2,2].map(|n| json!(n));
        assert_eq!(db.execute_prepared(stmt,&args,false).unwrap()["rows"], json!([{"region":1,"adjusted":"37"}]));
        let args = [5,3,2,1,0,1,1,-1,1].map(|n| json!(n));
        assert_eq!(db.execute_prepared(stmt,&args,false).unwrap()["rows"], json!([{"region":2,"adjusted":"30"}]));
    }
}

#[test]
fn prepared_case_and_nonprojected_group_keys() {
    for version in PROFILES {
        let mut db = fixture(version);
        let stmt = db.prepare("SELECT CASE WHEN COUNT(*)>? THEN SUM(amount+?)
            WHEN MAX(amount)>? THEN SUM(amount*?) ELSE ? END AS result_n
            FROM sales GROUP BY region HAVING region>=? AND ROUND(AVG(amount+?),?)>?
            ORDER BY region").unwrap();
        let args = [2,1,8,3,0,1,1,1,0].map(|v|json!(v));
        assert_eq!(db.execute_prepared(stmt,&args,false).unwrap()["rows"],
            json!([{"result_n":"18"},{"result_n":"27"}]));
        let args = [1,2,10,1,6,2,2,2,0].map(|v|json!(v));
        assert_eq!(db.execute_prepared(stmt,&args,false).unwrap()["rows"],json!([{"result_n":6}]));
        assert_eq!(rows(&mut db,"SELECT region+1 AS next_region,SUM(amount) AS total
            FROM sales GROUP BY region HAVING region=2"),json!([{"next_region":3,"total":"9"}]));
        assert_eq!(rows(&mut db,"SELECT ROUND(AVG(amount),1) AS avg_n FROM sales WHERE shop=10"),
            json!([{"avg_n":"6.3"}]));
        assert!(db.execute("SELECT shop+1,MAX(amount) FROM sales GROUP BY region",&[]).is_err());
    }
}

#[test]
fn three_level_rollup_matrix() {
    use std::collections::{BTreeMap,BTreeSet};
    for version in PROFILES {
        let mut db = fixture(version);
        db.execute("CREATE TABLE ledger(id INT, a INT, b INT, c INT, amount INT)",&[]).unwrap();
        let mut all = vec![];
        for id in 0..72 {
            let key = [(id%9!=0).then_some(id%3), (id%7!=0).then_some(id%4), Some(id%5)];
            let amount = (id%6!=0).then_some(id%11-5);
            db.execute("INSERT INTO ledger VALUES(?,?,?,?,?)",
                &[json!(id),json!(key[0]),json!(key[1]),json!(key[2]),json!(amount)]).unwrap();
            all.push((id,key,amount));
        }
        let stmt = db.prepare("SELECT a,b,c,GROUPING(a,b,c) AS mask,COUNT(*) AS n,
            SUM(amount) AS total,COUNT(DISTINCT amount) AS different
            FROM ledger WHERE id>=? GROUP BY a,b,c WITH ROLLUP
            ORDER BY mask,a,b,c").unwrap();
        for min in 0..=72 {
            let mut levels = BTreeMap::new();
            for &(id,key,amount) in &all {
                if id < min { continue }
                for prefix in 0..=3 {
                    let mut labels = key;
                    labels[prefix..].fill(None);
                    let mask = (1 << (3-prefix))-1;
                    levels.entry((mask,labels)).or_insert_with(Vec::new).push(amount);
                }
            }
            let expected: Vec<_> = levels.into_iter().map(|((mask,k),values)| {
                let distinct: BTreeSet<_> = values.iter().flatten().copied().collect();
                let total = (!distinct.is_empty()).then(|| values.iter().flatten().sum::<i32>().to_string());
                json!({"a":k[0],"b":k[1],"c":k[2],"mask":mask,"n":values.len(),
                    "total":total,"different":distinct.len()})
            }).collect();
            let actual = db.execute_prepared(stmt,&[json!(min)],false).unwrap();
            assert_eq!(actual["rows"],json!(expected),"{version} min={min}");
        }
    }
}

#[test]
fn rollup_in_derived_query_and_view() {
    for version in PROFILES {
        let mut db = fixture(version);
        let inner = "SELECT region,GROUPING(region) AS mask,SUM(amount) AS total
            FROM sales GROUP BY region WITH ROLLUP";
        db.execute(&format!("CREATE VIEW summary_v AS {inner}"), &[]).unwrap();
        for source in ["summary_v".to_string(),format!("({inner}) AS s")] {
            assert_eq!(rows(&mut db,&format!("SELECT total FROM {source} WHERE mask=1")),
                json!([{"total":"24"}]));
        }
        assert_eq!(rows(&mut db,"SELECT region AS r,COUNT(*) AS n FROM sales GROUP BY 1 WITH ROLLUP
            HAVING GROUPING(region)=1"),json!([{"r":null,"n":5}]));
    }
}
