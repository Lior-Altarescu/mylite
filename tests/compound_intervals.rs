use mylite::Database;
use serde_json::{json,Value};

const PROFILES: [&str;4] = ["8.4","9.7","26.7","26.10"];

fn fixture(version: &str) -> Database {
    let mut db = Database::for_version(version).unwrap();
    db.exec("CREATE DATABASE periods; USE periods;
        CREATE TABLE events(id INT PRIMARY KEY,d DATETIME(6),span VARCHAR(32));
        INSERT INTO events VALUES(1,'2024-02-29 23:00:00','1:15'),
          (2,'2024-03-01 00:00:00','2:05'),(3,'2024-03-01 00:00:00.000001','0:00'),
          (4,'2024-03-01 01:00:00','0:12'),(5,'2024-03-02 02:00:00','0:00')",false).unwrap();
    db
}

fn rows(db: &mut Database, sql: &str) -> Value {
    db.execute(sql,&[]).unwrap_or_else(|e|panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn compound_units_and_fractional_seconds() {
    let cases = [
        ("YEAR_MONTH","1-2","2025-03-31"),
        ("DAY_HOUR","1 2","2024-02-01 02:00:00"),
        ("DAY_MINUTE","1 2:03","2024-02-01 02:03:00"),
        ("DAY_SECOND","1 2:03:04","2024-02-01 02:03:04"),
        ("DAY_MICROSECOND","1 2:03:04.005","2024-02-01 02:03:04.005000"),
        ("HOUR_MINUTE","25:02","2024-02-01 01:02:00"),
        ("HOUR_SECOND","1:02:03","2024-01-31 01:02:03"),
        ("HOUR_MICROSECOND","1:02:03.4","2024-01-31 01:02:03.400000"),
        ("MINUTE_SECOND","65:01","2024-01-31 01:05:01"),
        ("MINUTE_MICROSECOND","2:03.004","2024-01-31 00:02:03.004000"),
        ("SECOND_MICROSECOND","3.000001","2024-01-31 00:00:03.000001"),
        ("SECOND","2.25","2024-01-31 00:00:02.250000"),
        ("DAY_SECOND","2:03","2024-01-31 00:02:03"),
        ("DAY","2","2024-02-02"),
    ];
    for profile in PROFILES {
        let mut db = fixture(profile);
        for (unit,amount,expected) in cases {
            let literal = format!("SELECT DATE_ADD('2024-01-31', INTERVAL '{amount}' {unit}) AS v");
            assert_eq!(rows(&mut db,&literal),json!([{"v":expected}]),"{unit}");
            let sql = format!("SELECT DATE_ADD(?,INTERVAL ? {unit}) AS a,
                ? + INTERVAL ? {unit} AS b, INTERVAL ? {unit} + ? AS c");
            let args = ["2024-01-31",amount,"2024-01-31",amount,amount,"2024-01-31"].map(|s|json!(s));
            let stmt = db.prepare(&sql).unwrap();
            let got = db.execute_prepared(stmt,&args,false).unwrap_or_else(|e|panic!("{unit}: {e}"));
            assert_eq!(got["rows"],json!([{"a":expected,"b":expected,"c":expected}]),"{unit}");
        }
    }
}

#[test]
fn signed_calendar_math_and_computed_quantities() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        assert_eq!(rows(&mut db,"SELECT DATE_SUB('2024-03-31',INTERVAL '0-1' YEAR_MONTH) AS a,
            DATE_ADD('2024-02-29',INTERVAL '-1-0' YEAR_MONTH) AS b,
            '2024-03-01' - INTERVAL '0:01' HOUR_MINUTE AS c,
            DATE_SUB('2024-03-01', INTERVAL '-1 02' DAY_HOUR) AS d,
            DATE_ADD('2024-02-29 23:59:59.900000', INTERVAL 0.2 SECOND) AS e"),
            json!([{"a":"2024-02-29","b":"2023-02-28","c":"2024-02-29 23:59:00",
                "d":"2024-03-02 02:00:00","e":"2024-03-01 00:00:00.100000"}]));
        assert_eq!(rows(&mut db,"SELECT DATE_ADD(d,INTERVAL e.span HOUR_MINUTE) AS shifted
            FROM events e WHERE id=1"),json!([{"shifted":"2024-03-01 00:15:00"}]));
        assert_eq!(rows(&mut db,"SELECT DATE_ADD(NULL,INTERVAL '2:30' HOUR_MINUTE) AS a,
            DATE_SUB('2024-01-01',INTERVAL NULL YEAR_MONTH) AS b"),json!([{"a":null,"b":null}]));
    }
}

#[test]
fn frame_membership_matches_integer_microsecond_distances() {
    let times = [-3_600_000_000i64,0,1,3_600_000_000,93_600_000_000];
    for profile in PROFILES {
        let mut db = fixture(profile);
        for direction in [-1i64,1] {
            let order = if direction==1 {"ASC"} else {"DESC"};
            let sql = format!("SELECT id,COUNT(*) OVER w AS n,SUM(id) OVER w AS s FROM events
                WINDOW w AS (ORDER BY d {order} RANGE BETWEEN INTERVAL ? DAY_MINUTE PRECEDING
                AND INTERVAL ? HOUR_MICROSECOND FOLLOWING) ORDER BY id");
            let stmt = db.prepare(&sql).unwrap();
            for minutes in [0,1,59,60,61,120,1440,1500,1560,1620] {
                for us in [0,1,2,3_599_999_999i64,3_600_000_000,3_600_000_001,90_000_000_000,93_600_000_000] {
                    let left = format!("{} {:02}:{:02}", minutes/1440,minutes/60%24,minutes%60);
                    let right = format!("{}:{:02}:{:02}.{:06}",us/3_600_000_000,us/60_000_000%60,
                        us/1_000_000%60,us%1_000_000);
                    let args = [json!(left),json!(right)];
                    let expected: Vec<_> = times.iter().enumerate().map(|(i,t)| {
                        let ids: Vec<_> = times.iter().enumerate().filter(|(_,x)| {
                            let delta = (**x-t)*direction;
                            delta>= -minutes*60_000_000 && delta<=us
                        }).map(|(j,_)|j+1).collect();
                        json!({"id":i+1,"n":ids.len(),"s":ids.iter().sum::<usize>().to_string()})
                    }).collect();
                    let got = db.execute_prepared(stmt,&args,false).unwrap();
                    assert_eq!(got["rows"],json!(expected),"{profile} {order} {args:?}");
                }
            }
        }
    }
}

#[test]
fn invalid_intervals_do_not_poison_prepared_frames() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let sql = "SELECT id,COUNT(*) OVER (ORDER BY d RANGE INTERVAL ? HOUR_MINUTE PRECEDING) AS n
            FROM events WHERE id<=? ORDER BY id";
        let stmt = db.prepare(sql).unwrap();
        for bad in ["-1:00","1:2:3","1::2","x:12","99999999999999999999:00","0:00' OR '1"] {
            assert!(db.execute_prepared(stmt,&[json!(bad),json!(2)],false).is_err(),"{bad}");
        }
        assert_eq!(db.execute_prepared(stmt,&[json!("1:00"),json!(2)],false).unwrap()["rows"],
            json!([{"id":1,"n":1},{"id":2,"n":2}]));
        assert_eq!(rows(&mut db,"SELECT COUNT(*) OVER (ORDER BY d RANGE INTERVAL 0.000001 SECOND PRECEDING)
            AS n FROM events ORDER BY id LIMIT 3"),json!([{"n":1},{"n":1},{"n":2}]));
    }
}

#[test]
fn interval_updates_are_atomic_and_preserve_non_interval_text() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let before = rows(&mut db,"SELECT id,d FROM events ORDER BY id");
        db.execute("UPDATE events SET span='invalid' WHERE id=3",&[]).unwrap();
        let stmt = db.prepare("UPDATE events SET d=d+INTERVAL span HOUR_MINUTE WHERE id<=?").unwrap();
        assert!(db.execute_prepared(stmt,&[json!(4)],false).is_err());
        assert_eq!(rows(&mut db,"SELECT id,d FROM events ORDER BY id"),before);
        db.execute("BEGIN",&[]).unwrap();
        assert_eq!(db.execute_prepared(stmt,&[json!(2)],false).unwrap()["changedRows"],2);
        assert_eq!(rows(&mut db,"SELECT d FROM events WHERE id=1"),json!([{"d":"2024-03-01 00:15:00.000000"}]));
        db.execute("ROLLBACK",&[]).unwrap();
        assert_eq!(rows(&mut db,"SELECT id,d FROM events ORDER BY id"),before);
        assert_eq!(rows(&mut db,"SELECT 'INTERVAL ? DAY_HOUR' AS day_hour,
            DATE_ADD('2024-01-31',INTERVAL '0-1' YEAR_MONTH) AS next_day"),
            json!([{"day_hour":"INTERVAL ? DAY_HOUR","next_day":"2024-02-29"}]));
    }
}
