use mylite::Database;
use serde_json::{json,Value};

const PROFILES: [&str;4] = ["8.4","9.7","26.7","26.10"];

fn fixture(version: &str) -> Database {
    let mut db = Database::for_version(version).unwrap();
    db.exec("CREATE DATABASE ids; USE ids;
        CREATE TABLE counter(id INT PRIMARY KEY, n INT);
        INSERT INTO counter VALUES(1,40);
        CREATE TABLE items(id INT AUTO_INCREMENT PRIMARY KEY, tag VARCHAR(20) UNIQUE, qty INT);
        INSERT INTO items VALUES(12,'old',3)",false).unwrap();
    db
}

fn id(db: &mut Database) -> Value {
    db.execute("SELECT LAST_INSERT_ID() AS n",&[]).unwrap()["rows"][0]["n"].take()
}

#[test]
fn setters_are_evaluated_lazily_and_sessions_are_independent() {
    for version in PROFILES {
        let mut db = fixture(version);
        let mut other = db.session().unwrap();
        assert_eq!(id(&mut db),0);
        let stmt = db.prepare("SELECT IF(?,LAST_INSERT_ID(?),0) AS chosen").unwrap();
        for (flag,value,expected) in [(1,77,77),(0,80,77),(1,42,42)] {
            let r = db.execute_prepared(stmt,&[json!(flag),json!(value)],false).unwrap();
            assert_eq!(r["rows"][0]["chosen"],flag*value);
            assert_eq!(id(&mut db),expected);
            assert_eq!(id(&mut other),0);
        }
        assert_eq!(db.execute("SELECT LAST_INSERT_ID(NULL) AS x",&[]).unwrap()["rows"],json!([{"x":null}]));
        assert_eq!(id(&mut db),0);
        db.execute("SELECT LAST_INSERT_ID(-1)",&[]).unwrap();
        assert_eq!(id(&mut db),json!("18446744073709551615"));
        db.reset_connection();
        assert_eq!(id(&mut db),0);
    }
}

#[test]
fn counter_update_sets_id_only_on_matching_rows() {
    for version in PROFILES {
        let mut db = fixture(version);
        let stmt = db.prepare("UPDATE counter SET n=LAST_INSERT_ID(n+?) WHERE id=?").unwrap();
        db.execute("START TRANSACTION",&[]).unwrap();
        let r = db.execute_prepared(stmt,&[json!(2),json!(1)],false).unwrap();
        assert_eq!(r["insertId"],42);
        assert_eq!(r["changedRows"],1);
        db.execute("ROLLBACK",&[]).unwrap();
        assert_eq!(id(&mut db),42);
        assert_eq!(db.execute("SELECT n FROM counter",&[]).unwrap()["rows"],json!([{"n":40}]));
        let r = db.execute_prepared(stmt,&[json!(1),json!(2)],false).unwrap();
        assert_eq!(r["affectedRows"],0);
        assert_eq!(id(&mut db),42);
        assert!(db.execute("SELECT LAST_INSERT_ID(1,2)", &[]).unwrap_err().starts_with("1582"));
        assert_eq!(id(&mut db),42);
    }
}

#[test]
fn duplicate_key_setter_returns_existing_id_even_without_a_change() {
    for version in PROFILES {
        let mut db = fixture(version);
        let sql = "INSERT INTO items(tag,qty) VALUES (?,?) ON DUPLICATE KEY UPDATE
            id=LAST_INSERT_ID(id),qty=?";
        let stmt = db.prepare(sql).unwrap();
        for (qty,affected) in [(3,0),(4,2),(4,0)] {
            db.execute("SELECT LAST_INSERT_ID(88)",&[]).unwrap();
            let r = db.execute_prepared(stmt,&[json!("old"),json!(1),json!(qty)],false).unwrap();
            assert_eq!(r["affectedRows"],affected);
            assert_eq!(r["insertId"],12);
            assert_eq!(id(&mut db),12);
        }
        let r = db.execute_prepared(stmt,&[json!("new"),json!(5),json!(0)],false).unwrap();
        assert_eq!(r["affectedRows"],1);
        assert_ne!(r["insertId"],12);
        assert_eq!(r["insertId"],id(&mut db));
    }
}

#[test]
fn trigger_setters_restore_the_callers_state() {
    for version in PROFILES {
        let mut db = fixture(version);
        db.exec("CREATE TABLE audit(n INT);
            CREATE TRIGGER record AFTER UPDATE ON counter FOR EACH ROW
                INSERT INTO audit VALUES(LAST_INSERT_ID(NEW.n+100));
            SELECT LAST_INSERT_ID(9);
            UPDATE counter SET n=41",false).unwrap();
        assert_eq!(id(&mut db),9);
        db.execute("UPDATE counter SET n=LAST_INSERT_ID(n+1)",&[]).unwrap();
        assert_eq!(id(&mut db),42);
        assert_eq!(db.execute("SELECT n FROM audit ORDER BY n",&[]).unwrap()["rows"],
            json!([{"n":141},{"n":142}]));
    }
}
