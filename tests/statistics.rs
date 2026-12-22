use mylite::Database;
use serde_json::{json,Value};

const PROFILES: [&str;4] = ["8.4","9.7","26.7","26.10"];

fn fixture(profile: &str) -> Database {
    let mut db = Database::for_version(profile).unwrap();
    db.exec("CREATE DATABASE reports; USE reports;
        CREATE TABLE measures(a INT NOT NULL, b INT NOT NULL, c INT UNIQUE,
            d INT, x INT, UNIQUE(a,b));
        INSERT INTO measures VALUES(1,1,10,1,3),(1,2,20,2,5),(2,1,NULL,1,7),(2,2,NULL,2,9)",false).unwrap();
    db
}

fn rows(db: &mut Database, sql: &str) -> Value {
    db.execute(sql,&[]).unwrap_or_else(|e| panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn fixed_columns_and_complete_keys() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let stmt = db.prepare("SELECT a,SUM(x) AS s FROM measures WHERE ?=a").unwrap();
        for (a,total) in [(1,"8"),(2,"16")] {
            assert_eq!(db.execute_prepared(stmt,&[json!(a)],false).unwrap()["rows"],json!([{"a":a,"s":total}]));
        }
        assert_eq!(rows(&mut db,"SELECT a,b,x,x+COUNT(*) AS adjusted FROM measures
            WHERE a=1 GROUP BY b ORDER BY x DESC"),json!([
                {"a":1,"b":2,"x":5,"adjusted":6},{"a":1,"b":1,"x":3,"adjusted":4}]));
        assert_eq!(rows(&mut db,"SELECT b,COUNT(*) AS n FROM measures
            WHERE a=2 GROUP BY b HAVING x>7 ORDER BY x"),json!([{"b":2,"n":1}]));
        assert_eq!(rows(&mut db,"SELECT a,x FROM measures WHERE b=d AND d=a GROUP BY a ORDER BY a"),
            json!([{"a":1,"x":3},{"a":2,"x":9}]));
        assert_eq!(rows(&mut db,"SELECT c,x FROM measures WHERE c IS NOT NULL GROUP BY c ORDER BY c"),
            json!([{"c":10,"x":3},{"c":20,"x":5}]));
        assert_eq!(rows(&mut db,"SELECT c, RANK() OVER (ORDER BY x DESC) AS pos FROM measures
            WHERE c>0 GROUP BY c ORDER BY c"),json!([{"c":10,"pos":2},{"c":20,"pos":1}]));
    }
}

#[test]
fn incomplete_and_nullable_keys_still_fail() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        for sql in [
            "SELECT a,SUM(x) FROM measures WHERE a=1 OR a=2",
            "SELECT x,COUNT(*) FROM measures WHERE a=1 GROUP BY d",
            "SELECT x,COUNT(*) FROM measures WHERE c IS NULL GROUP BY c",
            "SELECT x FROM measures WHERE c IS NOT NULL OR a=2 GROUP BY c",
            "SELECT x,COUNT(*) FROM measures WHERE a=1 GROUP BY b WITH ROLLUP",
            "SELECT x+COUNT(*) FROM measures GROUP BY c",
            "SELECT x FROM measures WHERE a=b OR a=1 GROUP BY b"
        ] {
            assert!(db.execute(sql,&[]).is_err(),"{sql}");
        }
        db.exec("CREATE TABLE labels(k VARCHAR(10) NOT NULL UNIQUE, x INT);
            INSERT INTO labels VALUES ('01',1),('1',2)",false).unwrap();
        assert!(db.execute("SELECT x,COUNT(*) FROM labels WHERE k=1",&[]).is_err());
        assert_eq!(rows(&mut db,"SELECT x,COUNT(*) AS n FROM labels WHERE k='01'"),
            json!([{"x":1,"n":1}]));
    }
}

fn check(value: &Value, expected: Option<f64>) {
    if let Some(n) = expected {
        assert!((value.as_f64().unwrap()-n).abs()<1e-10,"{value} vs {n}");
    } else {
        assert!(value.is_null(),"{value}");
    }
}

#[test]
fn moving_statistics_match_two_pass_reference() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let data: Vec<Option<i64>> = (0..55).map(|i| (i%5!=1).then_some((i*11)%23-10)).collect();
        let tuples = data.iter().enumerate().map(|(i,n)| {
            let value = n.map_or_else(|| "NULL".to_owned(),|v| (9007199254741009i64+v).to_string());
            format!("({i},{},{value})",i%3)
        }).collect::<Vec<_>>().join(",");
        db.exec(&format!("CREATE TABLE sample(id INT, team INT, x BIGINT);INSERT INTO sample VALUES {tuples}"),false).unwrap();
        for desc in [false,true] {
            let order = if desc { "DESC" } else { "ASC" };
            for (first,last) in [("PRECEDING","FOLLOWING"),("FOLLOWING","FOLLOWING")] {
                let stmt = db.prepare(&format!("SELECT id,VAR_POP(x) OVER w AS v,STDDEV_SAMP(x) OVER w AS s
                    FROM sample WINDOW w AS (PARTITION BY team ORDER BY id {order}
                    ROWS BETWEEN ? {first} AND ? {last}) ORDER BY id")).unwrap();
                for l in [0,1,2,6,20] {
                    for r in [0,1,3,9,25] {
                        if first=="FOLLOWING" && l>r { continue; }
                        let lower = if first=="FOLLOWING" { l } else { -l };
                        let result = db.execute_prepared(stmt,&[json!(l),json!(r)],false).unwrap();
                        assert_eq!(result["rows"].as_array().unwrap().len(),data.len());
                        for (i,row) in result["rows"].as_array().unwrap().iter().enumerate() {
                            let nums: Vec<_> = data.iter().enumerate().filter_map(|(j,x)| {
                                let delta = (j as i32-i as i32)*if desc {-1} else {1};
                                if delta%3==0 && (lower..=r).contains(&(delta/3)) {
                                    x.map(|v|v as f64)
                                } else {None}
                            }).collect();
                            let n = nums.len() as f64;
                            let mean = nums.iter().sum::<f64>()/n.max(1.);
                            let ss = nums.iter().map(|v|(v-mean).powi(2)).sum::<f64>();
                            check(&row["v"],(n>0.).then(||ss/n));
                            check(&row["s"],(n>1.).then(||(ss/(n-1.)).sqrt()));
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn decimal_peers_and_empty_range_windows() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        db.exec("CREATE TABLE prices(k INT,p DECIMAL(20,2));
            INSERT INTO prices VALUES(1,9999999999999999.10),(1,9999999999999999.30),
                (3,NULL),(5,9999999999999999.50),(5,9999999999999999.90)",false).unwrap();
        let output = rows(&mut db,"SELECT k,VAR_SAMP(p) OVER w AS v, STDDEV(p) OVER w AS sd,
            VARIANCE(p) OVER (ORDER BY k RANGE BETWEEN 1 FOLLOWING AND 2 FOLLOWING) AS upcoming
            FROM prices WINDOW w AS (ORDER BY k RANGE CURRENT ROW) ORDER BY k");
        for (i,row) in output.as_array().unwrap().iter().enumerate() {
            let (v,sd,next) = match i {
                0|1 => (Some(0.02),Some(0.1),None),
                2 => (None,None,Some(0.04)),
                _ => (Some(0.08),Some(0.2),None)
            };
            check(&row["v"],v);
            check(&row["sd"],sd);
            check(&row["upcoming"],next);
        }
        let grouped = rows(&mut db,"SELECT VAR_POP(DISTINCT p) AS v FROM prices WHERE k=1");
        check(&grouped[0]["v"],Some(0.01));
    }
}
