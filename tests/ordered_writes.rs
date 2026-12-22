use mylite::Database;
use serde_json::{json, Value};

const PROFILES: [&str; 4] = ["8.4", "9.7", "26.7", "26.10"];

fn fixture(version: &str) -> Database {
    let mut db = Database::for_version(version).unwrap();
    db.exec("CREATE DATABASE batches; USE batches;
        CREATE TABLE jobs(id INT PRIMARY KEY, n INT);
        INSERT INTO jobs VALUES(1,2),(2,NULL),(3,2),(4,5)", false).unwrap();
    db
}

fn rows(db: &mut Database) -> Value {
    db.execute("SELECT id,n FROM jobs ORDER BY id", &[]).unwrap()["rows"].take()
}

#[test]
fn ordered_key_changes_and_statement_rollback() {
    for version in PROFILES {
        let mut db = fixture(version);
        let before = rows(&mut db);
        db.execute("START TRANSACTION", &[]).unwrap();
        assert!(db.execute("UPDATE jobs SET id=id+1 ORDER BY id ASC", &[]).is_err());
        assert_eq!(rows(&mut db), before);
        let r = db.execute("UPDATE jobs SET id=id+1 ORDER BY id DESC", &[]).unwrap();
        assert_eq!(r["changedRows"], 4);
        assert_eq!(rows(&mut db), json!([
            {"id":2,"n":2},{"id":3,"n":null},{"id":4,"n":2},{"id":5,"n":5}
        ]));
        db.execute("ROLLBACK", &[]).unwrap();
        assert_eq!(rows(&mut db), before);
        // The first row changes before the second violates the unique key.
        assert!(db.execute("UPDATE jobs SET id=10 ORDER BY n,id LIMIT 2", &[]).is_err());
        assert_eq!(rows(&mut db), before);
    }
}

#[test]
fn matched_limit_and_parameter_order() {
    for version in PROFILES {
        let mut db = fixture(version);
        let r = db.execute("UPDATE jobs SET n=2 WHERE n IS NOT NULL ORDER BY id LIMIT 2", &[]).unwrap();
        assert_eq!(r["affectedRows"], 2);
        assert_eq!(r["changedRows"], 0);
        let r = db.execute("UPDATE jobs AS j SET n=n+? WHERE j.id>? ORDER BY ABS(n-?), j.id DESC LIMIT ?",
            &[json!(10), json!(0), json!(2), json!(2)]).unwrap();
        assert_eq!(r["affectedRows"], 2);
        assert_eq!(r["changedRows"], 1);
        assert_eq!(rows(&mut db), json!([
            {"id":1,"n":2},{"id":2,"n":null},{"id":3,"n":12},{"id":4,"n":5}
        ]));
        assert_eq!(db.execute("DELETE FROM jobs ORDER BY n LIMIT ?", &[json!(0)]).unwrap()["affectedRows"], 0);
        db.execute("DELETE FROM jobs WHERE id>1 ORDER BY n DESC LIMIT 2", &[]).unwrap();
        assert_eq!(rows(&mut db), json!([{"id":1,"n":2},{"id":2,"n":null}]));
        db.execute("DELETE FROM jobs LIMIT 18446744073709551615", &[]).unwrap();
        assert_eq!(rows(&mut db), json!([]));
    }
}

#[test]
fn invalid_bounds_never_expand_the_write() {
    for version in PROFILES {
        let mut db = fixture(version);
        let before = rows(&mut db);
        for prefix in ["UPDATE jobs SET n=0", "DELETE FROM jobs"] {
            for tail in ["LIMIT ALL", "LIMIT -1", "LIMIT 1.5", "LIMIT 1,2", "LIMIT 1 OFFSET 2",
                "LIMIT 2+1", "LIMIT 18446744073709551616", "ORDER BY", "ORDER BY id ORDER BY n",
                "ORDER BY missing LIMIT 0", "ORDER BY id NULLS LAST", "ORDER BY (SELECT n FROM jobs)"] {
                let sql = format!("{prefix} {tail}");
                assert!(db.execute(&sql, &[]).is_err(), "{sql}");
                assert_eq!(rows(&mut db), before);
            }
            for value in [json!(-1), json!(null), json!(1.5), json!("invalid")] {
                assert!(db.execute(&format!("{prefix} ORDER BY id LIMIT ?"), &[value]).is_err());
                assert_eq!(rows(&mut db), before);
            }
        }
    }
}

#[test]
fn nested_bounds_procedures_and_triggers() {
    for version in PROFILES {
        let mut db = fixture(version);
        db.exec("CREATE TABLE ranks(score INT); INSERT INTO ranks VALUES(7),(8),(9);
            CREATE TRIGGER prune AFTER DELETE ON jobs FOR EACH ROW
              DELETE FROM ranks WHERE score>OLD.id ORDER BY score DESC LIMIT 1;
            CREATE PROCEDURE drain(IN batch_size INT) BEGIN
              DELETE FROM jobs ORDER BY n DESC, id ASC LIMIT batch_size;
            END", false).unwrap();
        db.execute("UPDATE jobs SET n=(SELECT score FROM ranks ORDER BY score LIMIT 1)
            ORDER BY n DESC LIMIT 1", &[]).unwrap();
        db.execute("CALL drain(2)", &[]).unwrap();
        assert_eq!(rows(&mut db), json!([{"id":2,"n":null},{"id":3,"n":2}]));
        assert_eq!(db.execute("SELECT score FROM ranks", &[]).unwrap()["rows"],json!([{"score":7}]));
    }
}

#[test]
fn ordered_batch_matrix() {
    for version in PROFILES {
        let db = fixture(version);
        for desc in [false, true] {
            for reverse_ties in [false, true] {
                for min in [0, 1, 4] {
                    for limit in [0, 1, 2, 4, 9] {
                        let direction = |reverse| if reverse { "DESC" } else { "ASC" };
                        let suffix = format!("WHERE id>? ORDER BY n {}, id {} LIMIT ?",
                            direction(desc), direction(reverse_ties));
                        let data = [(1, Some(2)), (2, None), (3, Some(2)), (4, Some(5))];
                        let mut selected: Vec<_> = data.into_iter().filter(|(id, _)| *id > min).collect();
                        selected.sort_by(|(a, x), (b, y)| {
                            let primary = if desc { y.cmp(x) } else { x.cmp(y) };
                            primary.then_with(|| if reverse_ties { b.cmp(a) } else { a.cmp(b) })
                        });
                        selected.truncate(limit);
                        for delete in [false, true] {
                            let mut branch = db.clone();
                            let prefix = if delete { "DELETE FROM jobs" } else { "UPDATE jobs SET n=17" };
                            let sql = format!("{prefix} {suffix}");
                            let result = branch.execute(&sql, &[json!(min), json!(limit)]).unwrap();
                            assert_eq!(result["affectedRows"], selected.len());
                            let mut expected = vec![];
                            for (id, n) in data {
                                let hit = selected.contains(&(id, n));
                                if !delete || !hit {
                                    expected.push(json!({"id": id, "n": if hit { Some(17) } else { n }}));
                                }
                            }
                            assert_eq!(rows(&mut branch), json!(expected), "{version} {sql} {min} {limit}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn insert_replace_and_duplicate_assignments() {
    for version in PROFILES {
        let mut db = fixture(version);
        db.exec("CREATE TABLE flags(id INT PRIMARY KEY, n INT DEFAULT 6, label VARCHAR(30))", false).unwrap();
        let stmt = db.prepare("INSERT INTO batches.flags SET id=?, n=id+?, label=CONCAT(?,',',?)
            ON DUPLICATE KEY UPDATE n=DEFAULT, label=?").unwrap();
        for (id, affected) in [(3,1), (3,2), (4,1)] {
            let args = [json!(id),json!(2),json!("x"),json!("y"),json!("reused")];
            let r = db.execute_prepared(stmt, &args, false).unwrap();
            assert_eq!(r["affectedRows"], affected);
        }
        assert_eq!(db.execute("SELECT * FROM flags ORDER BY id", &[]).unwrap()["rows"],
            json!([{"id":3,"n":6,"label":"reused"},{"id":4,"n":6,"label":"x,y"}]));
        assert_eq!(db.execute("REPLACE INTO flags SET id=4,label='new'", &[]).unwrap()["affectedRows"], 2);
        db.execute("INSERT IGNORE INTO flags SET id=3,n=0", &[]).unwrap();
        db.execute("INSERT flags SET id=5,n=DEFAULT,label='set, on'", &[]).unwrap();
        assert_eq!(db.execute("SELECT * FROM flags ORDER BY id", &[]).unwrap()["rows"], json!([
            {"id":3,"n":6,"label":"reused"},{"id":4,"n":6,"label":"new"},{"id":5,"n":6,"label":"set, on"}
        ]));
        for sql in ["INSERT INTO flags SET id=1,n=2,n=3", "INSERT INTO flags SET id=9,n=",
            "REPLACE INTO flags SET id=4,", "INSERT INTO flags SET id=n,n=1"] {
            assert!(db.execute(sql, &[]).is_err(), "{sql}");
        }
        assert_eq!(db.execute("SELECT id FROM flags ORDER BY id", &[]).unwrap()["rows"],
            json!([{"id":3},{"id":4},{"id":5}]));
    }
}

#[test]
fn update_default_uses_previous_assignments_and_preserves_quoted_names() {
    for version in PROFILES {
        let mut db = fixture(version);
        db.exec("CREATE TABLE opts(id INT PRIMARY KEY, a INT DEFAULT 3, b INT DEFAULT (a+2),
            c INT GENERATED ALWAYS AS (a+b) STORED, `default` INT);
            INSERT INTO opts SET id=1, a=10, b=0, `default`=8;
            UPDATE opts SET a=DEFAULT,b=DEFAULT,c=DEFAULT WHERE id=1", false).unwrap();
        assert_eq!(db.execute("SELECT a,b,c FROM opts", &[]).unwrap()["rows"], json!([{"a":3,"b":5,"c":8}]));
        db.execute("UPDATE opts SET a=`default`, b=DEFAULT", &[]).unwrap();
        assert_eq!(db.execute("SELECT a,b,c FROM opts", &[]).unwrap()["rows"], json!([{"a":8,"b":10,"c":18}]));
        assert!(db.execute("UPDATE opts SET c=42", &[]).is_err());
        db.execute("UPDATE jobs SET n=DEFAULT ORDER BY id LIMIT 1", &[]).unwrap();
        assert_eq!(rows(&mut db)[0], json!({"id":1,"n":null}));
    }
}
