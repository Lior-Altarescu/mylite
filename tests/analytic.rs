use mylite::Database;
use serde_json::{json, Value};

const PROFILES: [&str; 4] = ["8.4", "9.7", "26.7", "26.10"];

fn fixture(version: &str) -> Database {
    let mut db = Database::for_version(version).unwrap();
    db.exec("CREATE DATABASE reports; USE reports;
        CREATE TABLE sales(id INT PRIMARY KEY, team INT, x INT);
        INSERT INTO sales VALUES (1,1,2),(2,1,4),(3,2,9),(4,3,5),(5,3,5),(6,4,NULL)", false).unwrap();
    db
}

fn rows(db: &mut Database, sql: &str) -> Value {
    db.execute(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn windows_follow_having_and_precede_order_limit() {
    for version in PROFILES {
        let mut db = fixture(version);
        let sql = "SELECT team, SUM(x) AS s, RANK() OVER (ORDER BY SUM(x) DESC) AS pos,
            SUM(COUNT(*)) OVER () AS n, SUM(SUM(x)) OVER (ORDER BY team) AS running
            FROM sales WHERE id>? GROUP BY team HAVING MAX(x)<? ORDER BY s+? LIMIT ?";
        let args = [json!(0), json!(9), json!(1), json!(2)];
        assert_eq!(db.execute(sql, &args).unwrap()["rows"], json!([
            {"team":1,"s":"6","pos":2,"n":"4","running":"6"},
            {"team":3,"s":"10","pos":1,"n":"4","running":"16"}
        ]));
        assert_eq!(rows(&mut db,"SELECT SUM(COUNT(*)) OVER () AS n FROM sales WHERE id<0"),
            json!([{"n":"0"}]));
        assert_eq!(rows(&mut db,"SELECT team, COUNT(*) OVER () AS n FROM sales
            GROUP BY team HAVING COUNT(*)>1 ORDER BY team LIMIT 1"),json!([{"team":1,"n":2}]));
        assert!(db.execute("SELECT RANK() OVER (ORDER BY x) AS r FROM sales HAVING r=1",&[]).is_err());
        assert!(db.execute("SELECT team, SUM(x) OVER () AS n FROM sales GROUP BY team",&[]).is_err());
    }
}

#[test]
fn unique_keys_determine_fields_only_when_complete_and_required() {
    for version in PROFILES {
        let mut db = fixture(version);
        assert_eq!(rows(&mut db,"SELECT id,team,x+COUNT(*) AS n FROM sales GROUP BY id ORDER BY id LIMIT 1"),
            json!([{"id":1,"team":1,"n":3}]));
        db.exec("CREATE TABLE pairs(a INT NOT NULL,b INT NOT NULL,c INT UNIQUE,d INT, UNIQUE(a,b));
                 INSERT INTO pairs VALUES(1,1,NULL,5),(1,2,NULL,7)",false).unwrap();
        assert_eq!(rows(&mut db,"SELECT d FROM pairs GROUP BY b,a ORDER BY d"),json!([{"d":5},{"d":7}]));
        for key in ["a","b","c"] {
            assert!(db.execute(&format!("SELECT d FROM pairs GROUP BY {key}"), &[]).is_err());
        }
    }
}

#[test]
fn statistics_skip_nulls_and_distinguish_samples() {
    for version in PROFILES {
        let mut db = fixture(version);
        assert_eq!(rows(&mut db,"SELECT team, STDDEV_POP(x) AS sd, VAR_POP(x) AS vp,
            VAR_SAMP(x) AS vs FROM sales GROUP BY team ORDER BY team"),json!([
            {"team":1,"sd":1.0,"vp":1.0,"vs":2.0},
            {"team":2,"sd":0.0,"vp":0.0,"vs":null},
            {"team":3,"sd":0.0,"vp":0.0,"vs":0.0},
            {"team":4,"sd":null,"vp":null,"vs":null}
        ]));
        let r = rows(&mut db,"SELECT STD(x) AS a, STDDEV(x) AS b, VARIANCE(x) AS c,
            STDDEV_SAMP(x) AS d FROM sales WHERE team=1");
        assert_eq!(r[0]["a"],r[0]["b"]);
        assert_eq!(r[0]["c"],json!(1.0));
        assert!((r[0]["d"].as_f64().unwrap()-2f64.sqrt()).abs()<1e-12);
        assert_eq!(rows(&mut db,"SELECT VAR_SAMP(x) OVER (ORDER BY id ROWS 1 PRECEDING) AS v
            FROM sales ORDER BY id LIMIT 2"),json!([{"v":null},{"v":2.0}]));
        assert_eq!(rows(&mut db,"SELECT VAR_POP(x) AS v FROM sales WHERE id<0"),json!([{"v":null}]));
    }
}

#[test]
fn rank_ties_singletons_and_frames() {
    for version in PROFILES {
        let mut db = fixture(version);
        let sql = "SELECT id, PERCENT_RANK() OVER w AS p, CUME_DIST() OVER w AS c,
            NTH_VALUE(x,2) OVER (w ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS v
            FROM sales WINDOW base AS (PARTITION BY team), w AS (base ORDER BY x,id) ORDER BY id";
        assert_eq!(rows(&mut db,sql),json!([
            {"id":1,"p":0.0,"c":0.5,"v":null},{"id":2,"p":1.0,"c":1.0,"v":4},
            {"id":3,"p":0.0,"c":1.0,"v":null},{"id":4,"p":0.0,"c":0.5,"v":null},
            {"id":5,"p":1.0,"c":1.0,"v":5},{"id":6,"p":0.0,"c":1.0,"v":null}
        ]));
        assert_eq!(rows(&mut db,"SELECT CUME_DIST() OVER (ORDER BY x) AS c,
            PERCENT_RANK() OVER (ORDER BY x) AS p FROM sales WHERE team=3"),
            json!([{"c":1.0,"p":0.0},{"c":1.0,"p":0.0}]));
        for expr in ["NTILE(0)", "NTILE(-1)", "NTH_VALUE(x,0)", "NTILE(NULL)"] {
            assert!(db.execute(&format!("SELECT {expr} OVER (ORDER BY id) FROM sales"),&[]).is_err());
        }
        assert!(db.execute("SELECT COUNT(*) OVER w FROM sales WINDOW w AS (v), v AS (w)",&[]).is_err());
    }
}

#[test]
fn tile_matrix_matches_bucket_construction() {
    for version in PROFILES {
        let mut db = fixture(version);
        let stmt = db.prepare("SELECT NTILE(?) OVER (ORDER BY id) AS tile
            FROM sales WHERE id<=? ORDER BY id").unwrap();
        for n in 0..=6 {
            for buckets in 1..=9 {
                let mut expected = Vec::new();
                for bucket in 1..=buckets {
                    let size = n / buckets + i32::from(bucket <= n % buckets);
                    for _ in 0..size {
                        expected.push(json!({"tile":bucket}));
                    }
                }
                let args = [json!(buckets),json!(n)];
                assert_eq!(db.execute_prepared(stmt,&args,false).unwrap()["rows"],json!(expected));
            }
        }
    }
}

#[test]
fn numeric_range_matches_inclusive_filter() {
    for version in PROFILES {
        let mut db = fixture(version);
        let values = [Some(2i32),Some(4),Some(9),Some(5),Some(5),None];
        for direction in ["ASC","DESC"] {
            let stmt = db.prepare(&format!("SELECT COUNT(*) OVER (ORDER BY x {direction}
                RANGE BETWEEN ? PRECEDING AND ? FOLLOWING) AS n FROM sales ORDER BY id")).unwrap();
            for left in 0..=8 {
                for right in 0..=8 {
                    let expected: Vec<_> = values.iter().map(|x| {
                        let n = values.iter().filter(|y| match (x,**y) {
                            (Some(a),Some(b)) => {
                                let diff = if direction=="ASC" { b-a } else { a-b };
                                (-left..=right).contains(&diff)
                            }
                            (None,None) => true,
                            _ => false,
                        }).count();
                        json!({"n":n})
                    }).collect();
                    let args = [json!(left),json!(right)];
                    assert_eq!(db.execute_prepared(stmt,&args,false).unwrap()["rows"],json!(expected));
                }
            }
        }
    }
}

#[test]
fn adjacent_large_values_keep_their_variance() {
    for version in PROFILES {
        let mut db = fixture(version);
        db.exec("CREATE TABLE large_values(x BIGINT);
            INSERT INTO large_values VALUES (9007199254740992),(9007199254740993),(NULL)", false).unwrap();
        assert_eq!(rows(&mut db,"SELECT VAR_POP(x) AS v, STDDEV(x) AS sd FROM large_values"),
            json!([{"v":0.25,"sd":0.5}]));
    }
}

#[test]
fn grouped_rank_matrix_counts_only_surviving_groups() {
    for version in PROFILES {
        let mut db = fixture(version);
        let data: Vec<_> = (1..=60).map(|i| (i, (i*i+3*i)%13, (i*7)%11-5)).collect();
        let tuples = data.iter().map(|(i,t,x)| format!("({i},{t},{x})")).collect::<Vec<_>>().join(",");
        db.exec(&format!("DELETE FROM sales; INSERT INTO sales VALUES {tuples}"),false).unwrap();
        let stmt = db.prepare("SELECT team, SUM(x) AS s, COUNT(*) OVER () AS groups_n,
            RANK() OVER (ORDER BY SUM(x) DESC) AS pos,
            DENSE_RANK() OVER (ORDER BY SUM(x) DESC) AS dense_pos
            FROM sales WHERE id<=? GROUP BY team HAVING COUNT(*)>=?
            ORDER BY s+? DESC, team LIMIT ?").unwrap();
        for size in [0,1,3,6,12,27,41,60] {
            for min in [1,2,4,6] {
                let mut groups: Vec<_> = (0..13).filter_map(|team| {
                    let values: Vec<_> = data.iter().filter(|(id,t,_)| *id<=size && *t==team)
                        .map(|(_,_,x)| *x).collect();
                    (values.len()>=min).then(|| (team,values.iter().sum::<i32>()))
                }).collect();
                groups.sort_by_key(|(t,s)| (-s,*t));
                for limit in [1,3,10] {
                    let expected: Vec<_> = groups.iter().take(limit).map(|(t,s)| {
                        let above: Vec<_> = groups.iter().map(|(_,v)| v).filter(|v| *v>s).collect();
                        let rank = above.len()+1;
                        let dense = above.into_iter().collect::<std::collections::BTreeSet<_>>().len()+1;
                        json!({"team":t,"s":s.to_string(),"groups_n":groups.len(),"pos":rank,"dense_pos":dense})
                    }).collect();
                    let args = [json!(size),json!(min),json!(-2),json!(limit)];
                    assert_eq!(db.execute_prepared(stmt,&args,false).unwrap()["rows"],json!(expected));
                }
            }
        }
    }
}

#[test]
fn shared_frame_binds_once_after_having_and_before_order_and_limit() {
    for version in PROFILES {
        let mut db = fixture(version);
        let sql = "SELECT team, SUM(SUM(x)+?) OVER w AS rolling, COUNT(*) OVER w AS n
            FROM sales WHERE id>? GROUP BY team HAVING COUNT(*)>=?
            WINDOW w AS (ORDER BY team ROWS ? PRECEDING)
            ORDER BY RANK() OVER (ORDER BY SUM(x)+? DESC) LIMIT ?";
        let stmt = db.prepare(sql).unwrap();
        let args = [1,0,2,1,0,2].map(|x| json!(x));
        assert_eq!(db.execute_prepared(stmt,&args,false).unwrap()["rows"],json!([
            {"team":3,"rolling":"18","n":2},{"team":1,"rolling":"7","n":1}
        ]));
        let args = [2,0,2,0,-1,1].map(|x| json!(x));
        assert_eq!(db.execute_prepared(stmt,&args,false).unwrap()["rows"],
            json!([{"team":3,"rolling":"12","n":1}]));
        assert_eq!(rows(&mut db, "SELECT id FROM sales WINDOW w AS (ORDER BY x DESC)
             ORDER BY RANK() OVER w, id LIMIT 3"), json!([{"id":3},{"id":4},{"id":5}]));
    }
}
