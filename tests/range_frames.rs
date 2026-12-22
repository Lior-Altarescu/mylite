use mylite::Database;
use serde_json::{json, Value};

const PROFILES: [&str; 4] = ["8.4","9.7","26.7","26.10"];

fn fixture(profile: &str) -> Database {
    let mut db = Database::for_version(profile).unwrap();
    db.exec("CREATE DATABASE ranges_test; USE ranges_test;
        CREATE TABLE samples(id INT PRIMARY KEY, d DATE, price DECIMAL(9,2));
        INSERT INTO samples VALUES (1,NULL,NULL),(2,'2024-01-31',-0.10),
            (3,'2024-02-28',0.10),(4,'2024-02-29',0.30),(5,'2024-02-29',0.30),
            (6,'2024-03-01',0.31),(7,'2024-03-31',1.01),(8,NULL,NULL)",false).unwrap();
    db
}

fn rows(db: &mut Database, sql: &str) -> Value {
    db.execute(sql,&[]).unwrap_or_else(|e| panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn exact_decimal_and_day_ranges_match_inclusive_distances() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        for (key, values, bounds, scale) in [
            ("price",[None,Some(-10),Some(10),Some(30),Some(30),Some(31),Some(101),None],
                "? PRECEDING AND ? FOLLOWING",100),
            ("d",[None,Some(0),Some(28),Some(29),Some(29),Some(30),Some(60),None],
                "INTERVAL ? DAY PRECEDING AND INTERVAL ? DAY FOLLOWING",1)
        ] {
            for direction in [-1,1] {
                let order = if direction==1 {"ASC"} else {"DESC"};
                let stmt = db.prepare(&format!("SELECT id, COUNT(*) OVER w AS c,
                    MIN(id) OVER w AS lo, MAX(id) OVER w AS hi, SUM(id) OVER w AS total
                    FROM samples WINDOW w AS (ORDER BY {key} {order} RANGE BETWEEN {bounds})
                    ORDER BY id")).unwrap();
                for left in [0,1,19,20,28,29,30,31,100] {
                    for right in [0,1,10,20,29,30,31,60,71] {
                        let args = [left,right].map(|v| if scale==1 {json!(v)} else {json!(v as f64 / 100.0)});
                        let expected: Vec<_> = values.iter().enumerate().map(|(i,current)| {
                            let ids: Vec<_> = values.iter().enumerate().filter(|(_,other)| match (current,other) {
                                (Some(a),Some(b)) => (-left..=right).contains(&((b-a)*direction)),
                                (None,None) => true,
                                _ => false
                            }).map(|(j,_)| j+1).collect();
                            json!({"id":i+1,"c":ids.len(),"lo":ids.first(),"hi":ids.last(),
                                "total":ids.iter().sum::<usize>().to_string()})
                        }).collect();
                        let got = db.execute_prepared(stmt,&args,false).unwrap();
                        assert_eq!(got["rows"],json!(expected),"{profile} {key} {order} {args:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn calendar_month_boundaries_and_quoted_intervals() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let sql = "SELECT id,COUNT(*) OVER (ORDER BY d RANGE INTERVAL '1' MONTH PRECEDING) AS c,
            COUNT(*) OVER (ORDER BY d DESC RANGE INTERVAL 1 MONTH PRECEDING) AS f
            FROM samples WHERE d IS NOT NULL ORDER BY id";
        assert_eq!(rows(&mut db,sql),json!([
            {"id":2,"c":1,"f":4},{"id":3,"c":2,"f":4},{"id":4,"c":4,"f":3},
            {"id":5,"c":4,"f":3},{"id":6,"c":4,"f":2},{"id":7,"c":4,"f":1}
        ]));
        let sql = "SELECT id,COUNT(*) OVER (ORDER BY price RANGE 0.20 PRECEDING) AS c
            FROM samples WHERE id BETWEEN 2 AND 6 ORDER BY id";
        assert_eq!(rows(&mut db,sql),json!([
            {"id":2,"c":1},{"id":3,"c":2},{"id":4,"c":3},{"id":5,"c":3},{"id":6,"c":3}
        ]));
    }
}

#[test]
fn microseconds_and_signed_time_cross_day_boundaries() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        db.exec("CREATE TABLE log_times(id INT, dt DATETIME(6), t TIME(6));
            INSERT INTO log_times VALUES
             (1,'2024-02-29 23:59:59.999999','-00:00:00.000001'),
             (2,'2024-03-01 00:00:00','00:00:00'),
             (3,'2024-03-01 00:00:00.000001','00:00:00.000001'),
             (4,'2024-03-02 01:00:00','25:00:00')",false).unwrap();
        for key in ["dt","t"] {
            let sql = format!("SELECT id,COUNT(*) OVER (ORDER BY {key} RANGE INTERVAL 1 MICROSECOND PRECEDING) AS c,
                COUNT(*) OVER (ORDER BY {key} RANGE INTERVAL 25 HOUR PRECEDING) AS h
                FROM log_times ORDER BY id");
            assert_eq!(rows(&mut db,&sql),json!([
                {"id":1,"c":1,"h":1},{"id":2,"c":2,"h":2},{"id":3,"c":2,"h":3},{"id":4,"c":1,"h":3}
            ]));
        }
    }
}

#[test]
fn parameter_order_and_invalid_ranges() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let stmt = db.prepare("SELECT id,COUNT(*) OVER (ORDER BY d RANGE INTERVAL ? DAY PRECEDING) AS days_n,
            COUNT(*) OVER w AS prices FROM samples WHERE id>=?
            WINDOW w AS (ORDER BY price RANGE ? PRECEDING) ORDER BY id LIMIT ?").unwrap();
        let args = [json!(1),json!(3),json!(0.20),json!(2)];
        assert_eq!(db.execute_prepared(stmt,&args,false).unwrap()["rows"],
            json!([{"id":3,"days_n":1,"prices":1},{"id":4,"days_n":3,"prices":3}]));
        for bad in [json!(-1),json!(null),json!(0.5)] {
            let mut invalid = args.clone();
            invalid[0] = bad;
            assert!(db.execute_prepared(stmt,&invalid,false).is_err());
        }
        for frame in ["price ROWS 1.5 PRECEDING","price ROWS INTERVAL 1 DAY PRECEDING",
            "price RANGE INTERVAL 1 DAY PRECEDING","d RANGE 1.2 PRECEDING",
            "d,id RANGE INTERVAL 1 DAY PRECEDING","price RANGE -1 PRECEDING"] {
            let sql = format!("SELECT COUNT(*) OVER (ORDER BY {frame}) FROM samples");
            assert!(db.execute(&sql,&[]).is_err(),"{sql}");
        }
    }
}

#[test]
fn timestamp_shifts_and_empty_forward_frames() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        db.exec("SET time_zone='+00:00'; CREATE TABLE ts(id INT, t TIMESTAMP(6));
            INSERT INTO ts VALUES (1,'2024-02-29 23:30:00'),(2,'2024-03-01 00:00:00'),
                (3,'2024-03-01 00:30:00'),(4,'2024-03-01 01:31:00')",false).unwrap();
        for zone in ["+05:30","-08:00","+00:00"] {
            db.execute(&format!("SET time_zone='{zone}'"),&[]).unwrap();
            let sql = "SELECT id,COUNT(*) OVER w AS c, FIRST_VALUE(id) OVER w AS first_id,
                MIN(id) OVER w AS min_id, SUM(id) OVER w AS total
                FROM ts WINDOW w AS (ORDER BY t RANGE BETWEEN INTERVAL 30 MINUTE FOLLOWING
                  AND INTERVAL 1 HOUR FOLLOWING) ORDER BY id";
            assert_eq!(rows(&mut db,sql),json!([
                {"id":1,"c":2,"first_id":2,"min_id":2,"total":"5"},
                {"id":2,"c":1,"first_id":3,"min_id":3,"total":"3"},
                {"id":3,"c":0,"first_id":null,"min_id":null,"total":null},
                {"id":4,"c":0,"first_id":null,"min_id":null,"total":null}
            ]));
        }
    }
}
