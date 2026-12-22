use mylite::Database;
use serde_json::{json, Value};

const PROFILES: [&str; 4] = ["8.4", "9.7", "26.7", "26.10"];

fn fixture(version: &str) -> Database {
    let mut db = Database::for_version(version).unwrap();
    db.exec("CREATE DATABASE warehouse; USE warehouse;
        CREATE TABLE stock(id INT PRIMARY KEY, qty INT);
        CREATE TABLE changes(id INT, delta INT);
        INSERT INTO stock VALUES (1,10),(2,20),(3,30),(4,40);
        INSERT INTO changes VALUES (1,5),(1,5),(3,-2),(5,7)", false).unwrap();
    db
}

fn rows(db: &mut Database, sql: &str) -> Value {
    db.execute(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn apply_once_per_target_with_ordered_parameters_and_rollback() {
    for version in PROFILES {
        let mut db = fixture(version);
        db.exec("CREATE TABLE audit(k INT);
            CREATE TRIGGER record_change AFTER UPDATE ON stock FOR EACH ROW INSERT INTO audit SET k=NEW.id",
            false).unwrap();
        let before = rows(&mut db, "SELECT * FROM stock ORDER BY id");
        let id = db.prepare("UPDATE stock s JOIN changes c ON s.id=c.id AND c.delta>?
            SET s.qty=s.qty+c.delta+? WHERE s.id<=?").unwrap();
        db.execute("START TRANSACTION", &[]).unwrap();
        let result = db.execute_prepared(id, &[json!(-3),json!(1),json!(3)], false).unwrap();
        assert_eq!(result["affectedRows"],2);
        assert_eq!(result["changedRows"],2);
        assert_eq!(rows(&mut db,"SELECT qty FROM stock ORDER BY id"),
            json!([{"qty":16},{"qty":20},{"qty":29},{"qty":40}]));
        assert_eq!(rows(&mut db,"SELECT k FROM audit ORDER BY k"),json!([{"k":1},{"k":3}]));
        db.execute("ROLLBACK", &[]).unwrap();
        assert_eq!(rows(&mut db,"SELECT * FROM stock ORDER BY id"),before);
        assert_eq!(rows(&mut db,"SELECT k FROM audit"),json!([]));
        let result = db.execute_prepared(id, &[json!(0),json!(-5),json!(1)], false).unwrap();
        assert_eq!(result["affectedRows"],1);
        assert_eq!(result["changedRows"],0);
    }
}

#[test]
fn outer_join_delete_and_duplicate_target_rows() {
    for version in PROFILES {
        let mut db = fixture(version);
        let r = db.execute("DELETE s FROM stock AS s LEFT JOIN changes AS c ON c.id=s.id WHERE c.id IS NULL", &[]).unwrap();
        assert_eq!(r["affectedRows"],2);
        assert_eq!(rows(&mut db, "SELECT id FROM stock ORDER BY id"),json!([{"id":1},{"id":3}]));
        let r = db.execute("DELETE FROM c USING changes c INNER JOIN stock s USING(id) WHERE s.qty<?", &[json!(20)]).unwrap();
        assert_eq!(r["affectedRows"],2);
        assert_eq!(rows(&mut db,"SELECT id FROM changes ORDER BY id"),json!([{"id":3},{"id":5}]));
        let r = db.execute("UPDATE stock s RIGHT JOIN changes c ON c.id=s.id SET s.qty=c.delta", &[]).unwrap();
        assert_eq!(r["affectedRows"],1);
        assert_eq!(rows(&mut db,"SELECT qty FROM stock ORDER BY id"), json!([{"qty":10},{"qty":-2}]));
    }
}

#[test]
fn self_join_and_derived_source_see_original_rows() {
    for version in PROFILES {
        let mut db = fixture(version);
        db.execute("UPDATE stock a JOIN stock b ON b.id=a.id-1 SET a.qty=b.qty", &[]).unwrap();
        assert_eq!(rows(&mut db, "SELECT qty FROM stock ORDER BY id"),
            json!([{"qty":10},{"qty":10},{"qty":20},{"qty":30}]));
        db.execute("UPDATE stock s JOIN (SELECT id, SUM(delta) AS total FROM changes WHERE id>? GROUP BY id) d
            ON s.id=d.id SET s.qty=s.qty+d.total+? WHERE s.id<?", &[json!(0),json!(1),json!(4)]).unwrap();
        assert_eq!(rows(&mut db, "SELECT qty FROM stock ORDER BY id"),
            json!([{"qty":21},{"qty":10},{"qty":19},{"qty":30}]));
    }
}

#[test]
fn invalid_targets_and_partial_key_collisions_never_leak() {
    for version in PROFILES {
        let mut db = fixture(version);
        let before = rows(&mut db, "SELECT * FROM stock ORDER BY id");
        for sql in [
            "UPDATE stock s JOIN changes c ON s.id=c.id SET unknown_table.delta=99",
            "UPDATE stock s JOIN changes c ON s.id=c.id SET s.id=9",
            "UPDATE stock s JOIN changes c ON s.id=c.id SET s.qty=0 LIMIT 1",
            "DELETE missing FROM stock s JOIN changes c ON c.id=s.id",
            "DELETE s,missing FROM stock s JOIN changes c ON c.id=s.id",
            "DELETE s FROM stock s JOIN changes c ON c.id=s.id ORDER BY s.id",
            "DELETE FROM stock s JOIN changes c ON c.id=s.id",
        ] {
            assert!(db.execute(sql,&[]).is_err(), "{sql}");
            assert_eq!(rows(&mut db, "SELECT * FROM stock ORDER BY id"), before);
        }
        assert_eq!(rows(&mut db, "SELECT COUNT(*) AS n FROM changes WHERE delta=99"),json!([{"n":0}]));
    }
}

#[test]
fn prepared_join_rechecks_source_and_target_grants() {
    let mut root = Database::new();
    root.configure_server("root","",3306,1);
    root.exec("CREATE TABLE dst(id INT PRIMARY KEY, n INT);
        CREATE TABLE src(pid INT, v INT);
        INSERT INTO dst VALUES (1,0),(2,0); INSERT INTO src VALUES(1,7);
        CREATE USER 'writer'@'%' IDENTIFIED BY '';
        GRANT SELECT,UPDATE,DELETE ON ddl_test.dst TO 'writer'@'%'", false).unwrap();
    let mut c = root.session().unwrap();
    c.login("writer",&[],&[]).unwrap();
    let update = c.prepare("UPDATE dst d JOIN src s ON d.id=s.pid SET d.n=s.v").unwrap();
    let delete = c.prepare("DELETE d FROM dst d JOIN src s ON d.id=s.pid").unwrap();
    for stmt in [update,delete] {
        assert!(c.execute_prepared(stmt,&[],false).unwrap_err().starts_with("1142"));
    }
    root.execute("GRANT SELECT ON ddl_test.src TO 'writer'@'%'", &[]).unwrap();
    c.execute_prepared(update,&[],false).unwrap();
    assert_eq!(rows(&mut c,"SELECT n FROM dst WHERE id=1"),json!([{"n":7}]));
    root.execute("REVOKE SELECT ON ddl_test.src FROM 'writer'@'%'", &[]).unwrap();
    assert!(c.execute_prepared(delete,&[],false).unwrap_err().starts_with("1142"));
    root.execute("GRANT SELECT ON ddl_test.src TO 'writer'@'%'", &[]).unwrap();
    c.execute_prepared(delete,&[],false).unwrap();
    assert_eq!(rows(&mut c,"SELECT id FROM dst"),json!([{"id":2}]));
}

#[test]
fn joined_write_matrix() {
    for version in PROFILES {
        let mut db = fixture(version);
        db.exec("CREATE TABLE units(k INT, amount INT);
            CREATE TABLE prices(k INT, delta INT, enabled INT);
            CREATE INDEX by_k ON prices(k)", false).unwrap();
        let mut data = vec![];
        for id in 0..36 {
            let key = (id % 7 != 0).then_some(id % 9);
            let amount = id % 6;
            data.push((key, amount));
            db.execute("INSERT INTO units VALUES(?,?)", &[json!(key),json!(amount)]).unwrap();
        }
        for key in 0..7 {
            for enabled in [0, 1, 1] {
                db.execute("INSERT INTO prices VALUES(?,?,?)",
                    &[json!(key),json!(key+10),json!(enabled)]).unwrap();
            }
        }
        for threshold in 0..=7 {
            for min in 0..=6 {
                for delete in [false, true] {
                    let mut branch = db.clone();
                    let sql = if delete {
                        "DELETE u FROM units u LEFT JOIN prices p
                            ON u.k=p.k AND p.enabled=1 AND p.k>=? WHERE p.k IS NULL AND u.amount>=?"
                    } else {
                        "UPDATE units u JOIN prices p ON u.k=p.k AND p.enabled=1 AND p.k>=?
                            SET u.amount=u.amount+p.delta WHERE u.amount>=?"
                    };
                    let result = branch.execute(sql,&[json!(threshold),json!(min)]).unwrap();
                    let mut expected = vec![];
                    let mut count = 0;
                    for &(key, amount) in &data {
                        let hit = key.is_some_and(|k| k >= threshold && k < 7);
                        if hit != delete && amount >= min {
                            count += 1;
                            if !delete {
                                expected.push((key, amount + key.unwrap() + 10));
                            }
                        } else {
                            expected.push((key, amount));
                        }
                    }
                    expected.sort();
                    let expected: Vec<_> = expected.into_iter().map(|(k,n)| json!({"k":k,"amount":n})).collect();
                    assert_eq!(result["affectedRows"],count);
                    assert_eq!(rows(&mut branch,"SELECT k,amount FROM units ORDER BY k,amount"),json!(expected),
                        "{version} {delete} {threshold} {min}");
                }
            }
        }
    }
}

#[test]
fn source_read_locks_and_joined_trigger_failure() {
    let mut db = fixture("26.10");
    db.execute("LOCK TABLES stock WRITE, changes READ", &[]).unwrap();
    db.execute("UPDATE stock JOIN changes USING(id) SET qty=qty+delta", &[]).unwrap();
    db.execute("UNLOCK TABLES", &[]).unwrap();
    let original = rows(&mut db,"SELECT * FROM stock ORDER BY id");
    db.exec("CREATE TABLE deleted(k INT PRIMARY KEY); INSERT INTO deleted VALUES(3);
        CREATE TRIGGER record_deleted AFTER DELETE ON stock FOR EACH ROW INSERT INTO deleted VALUES(OLD.id)",
        false).unwrap();
    let e = db.execute("DELETE stock FROM stock JOIN changes USING(id)", &[]).unwrap_err();
    assert!(e.starts_with("1062"), "{e}");
    assert_eq!(rows(&mut db,"SELECT * FROM stock ORDER BY id"), original);
    assert_eq!(rows(&mut db,"SELECT k FROM deleted"), json!([{"k":3}]));
}

#[test]
fn mixed_key_joins_follow_scalar_comparisons_with_and_without_indexes() {
    for version in PROFILES {
        for indexed in [false, true] {
            let mut db = fixture(version);
            db.exec("CREATE TABLE codes(k VARCHAR(12), rate INT);
                INSERT INTO codes VALUES('01',10),('2',20),('2.00',20),('3e0',30),('05',50),(NULL,60);
                CREATE TABLE amounts(k DECIMAL(10,2));
                INSERT INTO amounts VALUES (1.00),(4.00),(NULL)",false).unwrap();
            if indexed {
                db.exec("CREATE INDEX key_code ON codes(k); CREATE INDEX key_amount ON amounts(k)",false).unwrap();
            }
            for from in ["stock s JOIN codes c", "codes c JOIN stock s"] {
                let sql = format!("SELECT s.id,c.rate FROM {from} ON s.id=c.k");
                let fast = rows(&mut db,&format!("{sql} ORDER BY s.id"));
                assert_eq!(fast, rows(&mut db,&format!("{sql} AND TRUE ORDER BY s.id")));
                assert_eq!(fast, json!([{"id":1,"rate":10},{"id":2,"rate":20},{"id":2,"rate":20},{"id":3,"rate":30}]));
            }
            assert_eq!(rows(&mut db,"SELECT s.id FROM stock s JOIN amounts a ON s.id=a.k ORDER BY s.id"),
                json!([{"id":1},{"id":4}]));
            let result = db.execute("UPDATE stock s JOIN codes c ON s.id=c.k SET s.qty=s.qty+c.rate", &[]).unwrap();
            assert_eq!(result["changedRows"],3);
            assert_eq!(rows(&mut db,"SELECT qty FROM stock ORDER BY id"),
                json!([{"qty":20},{"qty":40},{"qty":60},{"qty":40}]));
            db.execute("DELETE s FROM stock s LEFT JOIN codes c ON s.id=c.k WHERE c.k IS NULL",&[]).unwrap();
            assert_eq!(rows(&mut db,"SELECT id FROM stock ORDER BY id"),json!([{"id":1},{"id":2},{"id":3}]));
        }
    }
}

#[test]
fn later_target_and_multiple_targets_share_one_snapshot() {
    for version in PROFILES {
        let mut db = fixture(version);
        let original = rows(&mut db,"SELECT * FROM changes ORDER BY id");
        db.execute("START TRANSACTION", &[]).unwrap();
        let r = db.execute("UPDATE stock s JOIN changes c ON c.id=s.id SET c.delta=s.qty WHERE s.id=1", &[]).unwrap();
        assert_eq!(r["affectedRows"], 2);
        assert_eq!(rows(&mut db,"SELECT delta FROM changes WHERE id=1"), json!([{"delta":10},{"delta":10}]));
        let stmt = db.prepare("UPDATE stock s JOIN changes c ON s.id=c.id AND s.id>=?
            SET c.delta=s.qty+?, s.qty=c.delta+? WHERE c.id<=?").unwrap();
        let result = db.execute_prepared(stmt, &[json!(1),json!(2),json!(3),json!(3)],false).unwrap();
        assert_eq!(result["affectedRows"],5);
        assert_eq!(result["changedRows"],5);
        assert_eq!(rows(&mut db,"SELECT qty FROM stock ORDER BY id"),
            json!([{"qty":13},{"qty":20},{"qty":1},{"qty":40}]));
        assert_eq!(rows(&mut db,"SELECT delta FROM changes ORDER BY id"),
            json!([{"delta":12},{"delta":12},{"delta":32},{"delta":7}]));
        db.execute("ROLLBACK", &[]).unwrap();
        assert_eq!(rows(&mut db,"SELECT * FROM changes ORDER BY id"),original);
        let r = db.execute("DELETE c FROM stock s JOIN changes c ON c.id=s.id WHERE s.id=1",&[]).unwrap();
        assert_eq!(r["affectedRows"],2);
        assert_eq!(rows(&mut db,"SELECT COUNT(*) AS n FROM stock"),json!([{"n":4}]));
    }
}

#[test]
fn delete_alias_lists_and_outer_join_missing_sides() {
    for version in PROFILES {
        for sql in ["DELETE s,c FROM stock s LEFT JOIN changes c ON c.id=s.id WHERE s.id<=2",
            "DELETE FROM c,s USING stock s LEFT JOIN changes c ON c.id=s.id WHERE s.id<=2"] {
            let mut db = fixture(version);
            assert_eq!(db.execute(sql,&[]).unwrap()["affectedRows"],4);
            assert_eq!(rows(&mut db,"SELECT id FROM stock ORDER BY id"),json!([{"id":3},{"id":4}]));
            assert_eq!(rows(&mut db,"SELECT id FROM changes ORDER BY id"),json!([{"id":3},{"id":5}]));
        }
    }
}

#[test]
fn later_failure_rolls_back_every_target_and_trigger() {
    for version in PROFILES {
        let mut db = fixture(version);
        db.exec("CREATE TABLE limits_table(id INT PRIMARY KEY, n INT DEFAULT 3);
            INSERT INTO limits_table VALUES(1,10),(2,20);
            CREATE TABLE audit(k INT);
            CREATE TRIGGER log_change AFTER UPDATE ON stock FOR EACH ROW INSERT INTO audit SET k=NEW.id",
            false).unwrap();
        let before = rows(&mut db, "SELECT * FROM stock ORDER BY id");
        let err = db.execute("UPDATE stock s JOIN limits_table l ON s.id=l.id SET s.qty=0,l.id=10", &[]).unwrap_err();
        assert!(err.starts_with("1062"),"{err}");
        assert_eq!(rows(&mut db,"SELECT * FROM stock ORDER BY id"), before);
        assert_eq!(rows(&mut db,"SELECT k FROM audit"),json!([]));
        assert_eq!(rows(&mut db,"SELECT id FROM limits_table ORDER BY id"),json!([{"id":1},{"id":2}]));
        db.execute("UPDATE stock s JOIN limits_table l ON s.id=l.id SET l.n=DEFAULT,s.qty=l.n+1", &[]).unwrap();
        assert_eq!(rows(&mut db,"SELECT n FROM limits_table ORDER BY id"),json!([{"n":3},{"n":3}]));
        assert_eq!(rows(&mut db,"SELECT k FROM audit ORDER BY k"),json!([{"k":1},{"k":2}]));
    }
}

#[test]
fn every_target_requires_its_own_write_grant() {
    let mut db = Database::new();
    db.configure_server("root","",3306,1);
    db.exec("CREATE TABLE a(id INT PRIMARY KEY, n INT); CREATE TABLE b(id INT PRIMARY KEY, n INT);
        INSERT INTO a VALUES(1,1); INSERT INTO b VALUES(1,2);
        CREATE USER 'editor'@'%' IDENTIFIED BY '';
        GRANT SELECT,UPDATE,DELETE ON ddl_test.a TO 'editor'@'%';
        GRANT SELECT ON ddl_test.b TO 'editor'@'%'",false).unwrap();
    let mut editor = db.session().unwrap();
    editor.login("editor",&[],&[]).unwrap();
    let change = editor.prepare("UPDATE a x JOIN b y ON x.id=y.id SET x.n=3,y.n=4").unwrap();
    let remove = editor.prepare("DELETE x,y FROM a x JOIN b y ON x.id=y.id").unwrap();
    for stmt in [change,remove] {
        assert!(editor.execute_prepared(stmt,&[],false).unwrap_err().starts_with("1142"));
    }
    assert_eq!(rows(&mut editor,"SELECT a.n AS x,b.n AS y FROM a JOIN b USING(id)"),json!([{"x":1,"y":2}]));
    db.execute("GRANT UPDATE,DELETE ON ddl_test.b TO 'editor'@'%'", &[]).unwrap();
    assert_eq!(editor.execute_prepared(change,&[],false).unwrap()["changedRows"],2);
    db.execute("REVOKE DELETE ON ddl_test.a FROM 'editor'@'%'", &[]).unwrap();
    assert!(editor.execute_prepared(remove,&[],false).unwrap_err().starts_with("1142"));
    db.execute("GRANT DELETE ON ddl_test.a TO 'editor'@'%'", &[]).unwrap();
    assert_eq!(editor.execute_prepared(remove,&[],false).unwrap()["affectedRows"],2);
}

#[test]
fn comma_sources_dont_consume_assignment_or_predicate_commas() {
    for version in PROFILES {
        let mut db = fixture(version);
        let r = db.execute("UPDATE stock s, changes c SET s.qty=COALESCE(c.delta,0),c.delta=s.qty
            WHERE s.id=c.id AND s.id IN (1,3)", &[]).unwrap();
        assert_eq!(r["changedRows"],5);
        assert_eq!(rows(&mut db,"SELECT qty FROM stock ORDER BY id"),
            json!([{"qty":5},{"qty":20},{"qty":-2},{"qty":40}]));
        assert_eq!(db.execute("DELETE s.*,c.* FROM stock s, changes c WHERE s.id=c.id AND s.id IN (1,3)",
            &[]).unwrap()["affectedRows"],5);
    }
}

#[test]
fn later_targets_require_write_locks_and_join_inputs_can_be_read_only() {
    let mut db = fixture("8.4");
    db.execute("LOCK TABLES stock READ, changes WRITE", &[]).unwrap();
    assert_eq!(db.execute("UPDATE stock JOIN changes USING(id) SET changes.delta=stock.qty", &[])
        .unwrap()["changedRows"],3);
    let before = rows(&mut db,"SELECT id,delta FROM changes ORDER BY id");
    let err = db.execute("UPDATE stock JOIN changes USING(id) SET changes.delta=0,stock.qty=0", &[]).unwrap_err();
    assert!(err.starts_with("1099"),"{err}");
    assert_eq!(rows(&mut db,"SELECT id,delta FROM changes ORDER BY id"),before);
    db.execute("UNLOCK TABLES",&[]).unwrap();
}

#[test]
fn three_table_fanout_tracks_only_present_targets() {
    for version in PROFILES {
        let mut db = fixture(version);
        db.exec("CREATE TABLE audit(id INT PRIMARY KEY, v INT);
            INSERT INTO audit VALUES(1,7),(3,9),(5,15)",false).unwrap();
        let result = db.execute("UPDATE stock s LEFT JOIN changes c ON c.id=s.id
            LEFT JOIN audit a ON s.id=a.id SET a.v=s.qty,c.delta=a.v,s.qty=0", &[]).unwrap();
        assert_eq!(result["affectedRows"],9);
        assert_eq!(result["changedRows"],9);
        assert_eq!(rows(&mut db,"SELECT v FROM audit ORDER BY id"),json!([{"v":10},{"v":30},{"v":15}]));
        assert_eq!(rows(&mut db,"SELECT delta FROM changes ORDER BY id"),
            json!([{"delta":7},{"delta":7},{"delta":9},{"delta":7}]));
        let r = db.execute("DELETE a,s,c FROM stock s LEFT JOIN changes c ON c.id=s.id
            LEFT JOIN audit a ON a.id=c.id WHERE s.id<=3", &[]).unwrap();
        assert_eq!(r["affectedRows"],8);
        assert_eq!(rows(&mut db,"SELECT id FROM stock"),json!([{"id":4}]));
        assert_eq!(rows(&mut db,"SELECT id FROM audit"),json!([{"id":5}]));
        assert_eq!(rows(&mut db,"SELECT id FROM changes"),json!([{"id":5}]));
    }
}
