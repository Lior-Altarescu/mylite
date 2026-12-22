use mylite::Database;
use serde_json::{json, Value};

const PROFILES: [&str; 4] = ["8.4", "9.7", "26.7", "26.10"];

fn fixture(version: &str) -> Database {
    let mut db = Database::for_version(version).unwrap();
    db.exec("CREATE DATABASE collection_test; USE collection_test;
        CREATE TABLE events(id INT PRIMARY KEY, team INT, label VARCHAR(12), score INT);
        INSERT INTO events VALUES (1,1,'a',3),(2,1,'b',2),(3,1,'a',3),
          (4,1,'c',NULL),(5,2,NULL,7),(6,2,NULL,NULL)", false).unwrap();
    db
}

fn rows(db: &mut Database, sql: &str) -> Value {
    db.execute(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn tuples_skip_null_components_and_keep_distinct_boundaries() {
    for version in PROFILES {
        let mut db = fixture(version);
        assert_eq!(rows(&mut db, "SELECT team, COUNT(DISTINCT label, score) AS n,
            GROUP_CONCAT(DISTINCT label, ':', score ORDER BY score DESC SEPARATOR ' / ') AS items
            FROM events GROUP BY team ORDER BY team"), json!([
                {"team":1,"n":2,"items":"a:3 / b:2"},{"team":2,"n":0,"items":null}
            ]));
        assert_eq!(rows(&mut db, "SELECT team FROM events GROUP BY team
            HAVING COUNT(DISTINCT score,label)>1 ORDER BY GROUP_CONCAT(label)"), json!([{"team":1}]));
        assert_eq!(rows(&mut db, "SELECT GROUP_CONCAT(label ORDER BY 1 DESC) AS labels FROM events"),
            json!([{"labels":"c,b,a,a"}]));
        db.exec("DELETE FROM events; INSERT INTO events VALUES(1,1,'12',3),(2,1,'1',23)", false).unwrap();
        assert_eq!(rows(&mut db, "SELECT COUNT(DISTINCT label,score) AS n,
            GROUP_CONCAT(DISTINCT label,score ORDER BY id) AS labels FROM events"),
            json!([{"n":2,"labels":"123,123"}]));
    }
}

#[test]
fn json_empty_inputs_nulls_and_duplicate_keys() {
    for version in PROFILES {
        let mut db = fixture(version);
        assert_eq!(rows(&mut db, "SELECT JSON_ARRAYAGG(score) AS vals,
            JSON_OBJECTAGG(label,score) AS obj FROM events WHERE team=1"),
            json!([{"vals":[3,2,3,null],"obj":{"a":3,"b":2,"c":null}}]));
        assert_eq!(rows(&mut db, "SELECT JSON_OBJECTAGG(team,id) AS obj FROM events"),
            json!([{"obj":{"1":4,"2":6}}]));
        assert!(db.execute("SELECT JSON_OBJECTAGG(label,id) FROM events", &[]).unwrap_err().starts_with("3158"));
        assert_eq!(rows(&mut db, "SELECT JSON_ARRAYAGG(label) AS a,JSON_OBJECTAGG(label,id) AS o,
            GROUP_CONCAT(id) AS g,COUNT(DISTINCT label,id) AS n FROM events WHERE id<0"),
            json!([{"a":null,"o":null,"g":null,"n":0}]));
    }
}

#[test]
fn prepared_sort_parameters_session_byte_limit_and_invalid_calls() {
    for version in PROFILES {
        let mut db = fixture(version);
        let id = db.prepare("SELECT GROUP_CONCAT(CONCAT(?,label) ORDER BY ABS(id-?),id SEPARATOR '|')
            AS labels FROM events WHERE team=?").unwrap();
        for (tag, center, expected) in [("x",2,"xb|xa|xa|xc"),("y",4,"yc|ya|yb|ya")] {
            let r = db.execute_prepared(id, &[json!(tag), json!(center), json!(1)], false).unwrap();
            assert_eq!(r["rows"], json!([{"labels":expected}]));
        }
        db.execute("SET SESSION group_concat_max_len=5", &[]).unwrap();
        assert_eq!(rows(&mut db, "SELECT GROUP_CONCAT('茶' ORDER BY id) AS s FROM events"),
            json!([{"s":"茶,"}]));
        assert_eq!(rows(&mut db, "SHOW WARNINGS"), json!([
            {"Level":"Warning","Code":1260,"Message":"Row 2 was cut by GROUP_CONCAT()"}
        ]));
        assert_eq!(rows(&mut db, "SELECT GROUP_CONCAT('12345') AS exact FROM events WHERE id=1"),
            json!([{"exact":"12345"}]));
        assert_eq!(rows(&mut db, "SHOW WARNINGS"), json!([]));
        for query in ["COUNT(id,score)", "GROUP_CONCAT(*)", "JSON_ARRAYAGG(DISTINCT id)",
            "GROUP_CONCAT(label ORDER BY 2)", "JSON_OBJECTAGG(label)"] {
            assert!(db.execute(&format!("SELECT {query} FROM events"), &[]).is_err(), "{query}");
        }
    }
}

#[test]
fn independent_grouped_results_over_reused_parameters() {
    for version in PROFILES {
        let mut db = fixture(version);
        db.execute("DELETE FROM events", &[]).unwrap();
        let mut data = vec![];
        for id in 1..=60 {
            let team = id % 4;
            let label = (id % 5 != 0).then(|| format!("c{}", id % 3));
            let score = (id % 7 != 0).then_some(id % 6);
            db.execute("INSERT INTO events VALUES(?,?,?,?)",
                &[json!(id), json!(team), json!(label), json!(score)]).unwrap();
            data.push((id, team, label, score));
        }
        let stmt = db.prepare("SELECT team, COUNT(DISTINCT label,score) AS n,
            GROUP_CONCAT(label,score ORDER BY score DESC,id SEPARATOR '|') AS s
            FROM events WHERE id>=? GROUP BY team ORDER BY team").unwrap();
        for min in 1..=61 {
            let mut expected = vec![];
            for team in 0..4 {
                let group: Vec<_> = data.iter().filter(|(i,t,_,_)| *i >= min && *t == team).collect();
                if group.is_empty() {
                    continue;
                }
                let mut valid: Vec<_> = group.iter().filter_map(|(id,_,label,score)| {
                    Some((*id, label.as_ref()?, (*score)?))
                }).collect();
                valid.sort_by_key(|(id,_,score)| (std::cmp::Reverse(*score), *id));
                let distinct: std::collections::HashSet<_> = valid.iter().map(|(_,l,s)| (l,s)).collect();
                let text = (!valid.is_empty()).then(|| valid.iter().map(|(_,l,s)| format!("{l}{s}"))
                    .collect::<Vec<_>>().join("|"));
                expected.push(json!({"team":team, "n":distinct.len(), "s":text}));
            }
            let actual = db.execute_prepared(stmt, &[json!(min)], false).unwrap();
            assert_eq!(actual["rows"], json!(expected), "{version} min={min}");
        }
    }
}
