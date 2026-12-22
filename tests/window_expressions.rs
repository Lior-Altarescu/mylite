use mylite::Database;
use serde_json::{json, Value};

const PROFILES: [&str; 4] = ["8.4", "9.7", "26.7", "26.10"];

fn fixture(profile: &str) -> Database {
    let mut db = Database::for_version(profile).unwrap();
    db.exec("CREATE DATABASE dashboard; USE dashboard;
        CREATE TABLE ticks(id INT PRIMARY KEY, team INT, label VARCHAR(8), n INT);
        INSERT INTO ticks VALUES (1,1,'a',3),(2,1,'b',NULL),(3,1,'a',5),
           (4,2,'茶',7),(5,2,'茶',2),(6,3,NULL,8)", false).unwrap();
    db
}

fn rows(db: &mut Database, sql: &str) -> Value {
    db.execute(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn grouped_expressions_evaluate_after_windows_before_order_limit() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let sql = "SELECT team, SUM(n) - LAG(SUM(n),1,0) OVER w AS change_n,
            SUM(n)+SUM(SUM(n)) OVER () AS adjusted,
            CASE WHEN RANK() OVER w=1 THEN team ELSE 0 END AS first_team
            FROM ticks GROUP BY team HAVING COUNT(*)>1 WINDOW w AS (ORDER BY SUM(n) DESC)
            ORDER BY change_n+1";
        assert_eq!(rows(&mut db,sql),json!([
            {"team":1,"change_n":"-1","adjusted":"25","first_team":0},
            {"team":2,"change_n":"9","adjusted":"26","first_team":2}
        ]));
        assert_eq!(rows(&mut db,"SELECT id, n - LAG(n) OVER (ORDER BY id) AS diff_n
            FROM ticks ORDER BY ROW_NUMBER() OVER (ORDER BY id) * -1 LIMIT 2"),
            json!([{"id":6,"diff_n":6},{"id":5,"diff_n":-5}]));
        assert_eq!(rows(&mut db,"SELECT JSON_ARRAYAGG(SUM(n)) OVER (ORDER BY team) AS a
            FROM ticks GROUP BY team ORDER BY team DESC LIMIT 1"),json!([{"a":[8,9,8]}]));
    }
}

#[test]
fn prepared_case_and_shared_named_parameters() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let stmt = db.prepare("SELECT id, CASE WHEN ROW_NUMBER() OVER w<=? THEN ?+id
            WHEN COUNT(*) OVER w>? THEN ? ELSE ? END AS bucket,
            COALESCE(LAG(n) OVER w,?) AS prev_n
            FROM ticks WHERE id<=? WINDOW w AS (PARTITION BY team+? ORDER BY id*? ROWS ? PRECEDING)
            ORDER BY id LIMIT ?").unwrap();
        for (direction, expected) in [
            (1,json!([{"id":1,"bucket":11,"prev_n":-1},{"id":2,"bucket":50,"prev_n":3},
                      {"id":3,"bucket":50,"prev_n":-1}])),
            (-1,json!([{"id":1,"bucket":50,"prev_n":-1},{"id":2,"bucket":50,"prev_n":5},
                       {"id":3,"bucket":13,"prev_n":-1}]))
        ] {
            let args = [1,10,1,50,99,-1,3,4,direction,1,3].map(|v| json!(v));
            assert_eq!(db.execute_prepared(stmt,&args,false).unwrap()["rows"],expected);
        }
    }
}

#[test]
fn json_frames_handle_nulls_empty_frames_and_duplicate_keys() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let sql = "SELECT id, JSON_ARRAYAGG(n) OVER w AS a, JSON_OBJECTAGG(label,n) OVER w AS o,
          JSON_LENGTH(JSON_ARRAYAGG(n) OVER w) AS len
          FROM ticks WHERE team<=2 WINDOW w AS (PARTITION BY team ORDER BY id) ORDER BY id";
        assert_eq!(rows(&mut db,sql),json!([
            {"id":1,"a":[3],"o":{"a":3},"len":1},
            {"id":2,"a":[3,null],"o":{"a":3,"b":null},"len":2},
            {"id":3,"a":[3,null,5],"o":{"a":5,"b":null},"len":3},
            {"id":4,"a":[7],"o":{"茶":7},"len":1},
            {"id":5,"a":[7,2],"o":{"茶":2},"len":2}
        ]));
        assert_eq!(rows(&mut db,"SELECT JSON_ARRAYAGG(n) OVER w AS a, JSON_OBJECTAGG(label,n) OVER w AS o
            FROM ticks WHERE team=1 WINDOW w AS (ORDER BY id ROWS BETWEEN 1 FOLLOWING AND 1 FOLLOWING)
            ORDER BY id"),json!([{"a":[null],"o":{"b":null}},{"a":[5],"o":{"a":5}},{"a":null,"o":null}]));
        assert!(db.execute("SELECT JSON_OBJECTAGG(label,id) OVER () FROM ticks",&[])
            .unwrap_err().starts_with("3158"));
    }
}

#[test]
fn reject_invalid_window_uses() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        for sql in [
            "SELECT id FROM ticks HAVING ROW_NUMBER() OVER ()>1",
            "SELECT 2+ROW_NUMBER() OVER () AS r FROM ticks HAVING r>1",
            "SELECT AVG(1+RANK() OVER (ORDER BY id)) OVER () FROM ticks",
            "SELECT JSON_OBJECTAGG(n) OVER () FROM ticks",
            "SELECT JSON_ARRAYAGG(DISTINCT n) OVER () FROM ticks",
            "SELECT SUM(n) OVER ()+id FROM ticks GROUP BY team",
            "SELECT id+ROW_NUMBER() OVER missing_w FROM ticks"
        ] {
            assert!(db.execute(sql,&[]).is_err(),"{sql}");
        }
    }
}

#[test]
fn ordered_json_matrix_matches_independent_frame_slices() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let stmt = db.prepare("SELECT id, JSON_ARRAYAGG(n) OVER w AS items,
            JSON_OBJECTAGG(label,n) OVER w AS by_key,
            ?+ROW_NUMBER() OVER w AS row_n FROM ticks WHERE id<=?
            WINDOW w AS (ORDER BY id*? ROWS BETWEEN ? PRECEDING AND ? FOLLOWING)
            ORDER BY id").unwrap();
        let source = [(1,"a",Some(3)),(2,"b",None),(3,"a",Some(5)),
                      (4,"茶",Some(7)),(5,"茶",Some(2))];
        for count in 0..=source.len() {
            for direction in [-1,1] {
                let mut ordered = source[..count].to_vec();
                if direction < 0 { ordered.reverse(); }
                for left in 0..=4 {
                    for right in 0..=4 {
                        let mut expected = vec![];
                        for (i,(id,_,_)) in ordered.iter().enumerate() {
                            let frame = &ordered[i.saturating_sub(left)..(i+right+1).min(count)];
                            let mut items = vec![];
                            let mut by_key = serde_json::Map::new();
                            for (_, key, value) in frame {
                                items.push(*value);
                                by_key.insert(key.to_string(),json!(value));
                            }
                            expected.push(json!({"id":id,"items":items,"by_key":by_key,"row_n":11+i}));
                        }
                        if direction < 0 { expected.reverse(); }
                        let args = [json!(10),json!(count),json!(direction),json!(left),json!(right)];
                        let got = db.execute_prepared(stmt,&args,false).unwrap();
                        assert_eq!(got["rows"],json!(expected),"{profile} {args:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn shared_partition_values_are_data_and_window_names_are_local() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let stmt = db.prepare("SELECT id, COUNT(*) OVER w + ROW_NUMBER() OVER w AS combined_n,
            JSON_ARRAYAGG(label) OVER w AS labels FROM ticks WHERE id<=?
            WINDOW w AS (PARTITION BY COALESCE(label,?) ORDER BY id) ORDER BY id DESC LIMIT 1").unwrap();
        for (key, expected) in [
            ("a", json!({"id":6,"combined_n":6,"labels":["a","a",null]})),
            ("x' OR 1=1 -- ?",json!({"id":6,"combined_n":2,"labels":[null]})),
            ("茶",json!({"id":6,"combined_n":6,"labels":["茶","茶",null]})),
        ] {
            assert_eq!(db.execute_prepared(stmt,&[json!(6),json!(key)],false).unwrap()["rows"][0],expected);
        }
        assert_eq!(rows(&mut db,"SELECT id, ROW_NUMBER() OVER w +
            (SELECT ROW_NUMBER() OVER w FROM ticks WINDOW w AS (ORDER BY id DESC) ORDER BY id LIMIT 1) AS v
            FROM ticks WINDOW w AS (ORDER BY id) ORDER BY id LIMIT 1"),
            json!([{"id":1,"v":7}]));
    }
}

#[test]
fn window_keys_follow_the_selected_column_collation() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        db.exec("CREATE TABLE tags(id INT PRIMARY KEY, a VARCHAR(10) COLLATE utf8mb4_0900_ai_ci,
             b VARCHAR(10) COLLATE utf8mb4_0900_bin);
             INSERT INTO tags VALUES(1,'A','A'),(2,NULL,NULL),(3,'b','b')",false).unwrap();
        let sql = "SELECT id, COUNT(*) OVER (PARTITION BY COALESCE(a,?)) AS folded,
            COUNT(*) OVER (PARTITION BY COALESCE(b,?)) AS exact_n,
            RANK() OVER (ORDER BY COALESCE(a,?)) AS pos,
            RANK() OVER (ORDER BY COALESCE(b,?)) AS exact_pos FROM tags ORDER BY id";
        assert_eq!(db.execute(sql,&vec![json!("a");4]).unwrap()["rows"],json!([
            {"id":1,"folded":2,"exact_n":1,"pos":1,"exact_pos":1},
            {"id":2,"folded":2,"exact_n":1,"pos":1,"exact_pos":2},
            {"id":3,"folded":1,"exact_n":1,"pos":3,"exact_pos":3}
        ]));
    }
}
