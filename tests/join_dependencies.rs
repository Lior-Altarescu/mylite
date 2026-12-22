use mylite::Database;
use serde_json::{json, Value};

const PROFILES: [&str;4] = ["8.4","9.7","26.7","26.10"];

fn fixture(profile: &str) -> Database {
    let mut db = Database::for_version(profile).unwrap();
    db.exec("CREATE DATABASE reports; USE reports;
        CREATE TABLE teams(team INT PRIMARY KEY,name VARCHAR(15),region INT);
        CREATE TABLE regions(region INT PRIMARY KEY,title VARCHAR(15));
        CREATE TABLE visits(id INT PRIMARY KEY,team INT,score INT);
        INSERT INTO teams VALUES(1,'red',10),(2,'green',10),(3,'blue',20);
        INSERT INTO regions VALUES (10,'north'),(20,'south');
        INSERT INTO visits VALUES(1,1,2),(2,1,4),(3,2,5),(4,9,7),(5,10,7),(6,NULL,8)",false).unwrap();
    db
}

fn rows(db: &mut Database, sql: &str) -> Value {
    db.execute(sql,&[]).unwrap_or_else(|e|panic!("{sql}: {e}"))["rows"].take()
}

#[test]
fn inner_chain_and_grouped_having() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        for source in [
            "visits v JOIN teams t ON v.team=t.team JOIN regions r ON r.region=t.region",
            "visits v JOIN teams t USING(team) JOIN regions r USING(region)",
            "visits v NATURAL JOIN teams t NATURAL JOIN regions r",
            "visits v,teams t,regions r WHERE v.team=t.team AND t.region=r.region"
        ] {
            let sql = format!("SELECT v.team,t.name,r.title,SUM(v.score) AS total,
                RANK() OVER (ORDER BY SUM(v.score) DESC) AS pos FROM {source}
                GROUP BY v.team HAVING t.team>0 AND r.title='north' ORDER BY v.team");
            assert_eq!(rows(&mut db,&sql),json!([
                {"team":1,"name":"red","title":"north","total":"6","pos":1},
                {"team":2,"name":"green","title":"north","total":"5","pos":2}
            ]));
        }
        assert_eq!(rows(&mut db,"SELECT v.team AS grp,COUNT(*) AS n FROM visits v JOIN teams t
            ON t.team=v.team GROUP BY v.team HAVING v.team=t.team AND t.name='red'"),json!([{"grp":1,"n":2}]));
    }
}

#[test]
fn outer_joins_preserve_only_the_safe_direction() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        for source in ["visits v LEFT JOIN teams t ON t.team=v.team",
                       "teams t RIGHT JOIN visits v ON t.team=v.team",
                       "visits v LEFT JOIN teams t USING(team)"] {
            let sql = format!("SELECT v.team,t.name,COUNT(*) AS n FROM {source} GROUP BY v.team ORDER BY v.team");
            assert_eq!(rows(&mut db,&sql),json!([
                {"team":null,"name":null,"n":1},{"team":1,"name":"red","n":2},
                {"team":2,"name":"green","n":1},{"team":9,"name":null,"n":1},
                {"team":10,"name":null,"n":1}
            ]));
            let bad = format!("SELECT v.team,t.name FROM {source} GROUP BY t.team");
            assert!(db.execute(&bad,&[]).unwrap_err().starts_with("1055"),"{bad}");
        }
        assert_eq!(rows(&mut db,"SELECT t.team,t.name,COUNT(v.id) AS n FROM teams t
            LEFT JOIN visits v ON v.team=t.team GROUP BY t.team ORDER BY t.team"),json!([
            {"team":1,"name":"red","n":2},{"team":2,"name":"green","n":1},
            {"team":3,"name":"blue","n":0}
        ]));
        assert_eq!(rows(&mut db,"SELECT v.team,r.title FROM visits v LEFT JOIN teams t USING(team)
            LEFT JOIN regions r ON t.region=r.region GROUP BY v.team HAVING r.title IS NULL ORDER BY v.team"),
            json!([{"team":null,"title":null},{"team":9,"title":null},{"team":10,"title":null}]));
    }
}

#[test]
fn incomplete_keys_and_varying_outer_conditions_fail() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        db.exec("CREATE TABLE translations(team INT NOT NULL,locale INT NOT NULL,label VARCHAR(15),
            UNIQUE(team,locale)); INSERT INTO translations VALUES(1,1,'one'),(1,2,'uno')",false).unwrap();
        let stmt = db.prepare("SELECT v.team,t.label FROM visits v LEFT JOIN translations t
            ON t.team=v.team AND t.locale=? WHERE v.team=1 GROUP BY v.team").unwrap();
        for (locale,label) in [(1,json!("one")),(2,json!("uno")),(3,json!(null))] {
            assert_eq!(db.execute_prepared(stmt,&[json!(locale)],false).unwrap()["rows"],
                json!([{"team":1,"label":label}]));
        }
        for sql in [
            "SELECT v.score FROM teams t JOIN visits v ON v.team=t.team GROUP BY t.team",
            "SELECT t.name FROM visits v LEFT JOIN teams t ON t.team=v.team AND v.score>3 GROUP BY v.team",
            "SELECT t.label FROM visits v JOIN translations t ON t.team=v.team GROUP BY v.team",
            "SELECT t.name FROM visits v JOIN teams t ON t.team=v.team OR t.team=3 GROUP BY v.team",
            "SELECT t.name FROM visits v LEFT JOIN teams t ON t.team=v.team GROUP BY v.team WITH ROLLUP"
        ] {
            assert!(db.execute(sql,&[]).unwrap_err().starts_with("1055"),"{sql}");
        }
    }
}

#[test]
fn grouped_join_matrix_matches_independent_lookup() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        let data = [(1,Some(1),2),(2,Some(1),4),(3,Some(2),5),(4,Some(9),7),(5,Some(10),7),(6,None,8)];
        for source in ["visits v LEFT JOIN teams t ON t.team=v.team",
                       "teams t RIGHT JOIN visits v USING(team)",
                       "visits v INNER JOIN teams t USING(team)"] {
            let sql = format!("SELECT v.team,t.name,COUNT(*) AS n,SUM(v.score) AS s FROM {source}
                WHERE v.id<=? AND v.score>=? GROUP BY v.team ORDER BY v.team");
            let stmt = db.prepare(&sql).unwrap();
            for bound in 0..=6 {
                for min in 0..=9 {
                    let mut groups = std::collections::BTreeMap::new();
                    for (id,key,score) in data {
                        if id>bound || score<min {continue;}
                        let name = match key {
                            Some(1)=>Some("red"),Some(2)=>Some("green"),
                            _ if source.contains("INNER")=>continue,
                            _=>None,
                        };
                        let g = groups.entry(key).or_insert((name,0,0));
                        g.1+=1;
                        g.2+=score;
                    }
                    let expected: Vec<_> = groups.into_iter().map(|(key,(name,n,sum))|
                        json!({"team":key,"name":name,"n":n,"s":sum.to_string()})).collect();
                    assert_eq!(db.execute_prepared(stmt,&[json!(bound),json!(min)],false).unwrap()["rows"],
                        json!(expected),"{profile} {source} {bound} {min}");
                }
            }
        }
    }
}

#[test]
fn aliases_are_independent_and_coercion_does_not_imply_uniqueness() {
    for profile in PROFILES {
        let mut db = fixture(profile);
        db.exec("CREATE TABLE staff(id INT PRIMARY KEY,manager INT,person VARCHAR(16));
            INSERT INTO staff VALUES (1,NULL,'Ada'),(2,1,'Ben'),(3,1,'Chen');
            CREATE TABLE codes(code VARCHAR(8) NOT NULL UNIQUE,display_name VARCHAR(16));
            INSERT INTO codes VALUES('1','first'),('01','second')",false).unwrap();
        assert_eq!(rows(&mut db,"SELECT s.manager,m.person,COUNT(*) AS n FROM staff s
            LEFT JOIN staff m ON s.manager=m.id GROUP BY s.manager ORDER BY s.manager"),
            json!([{"manager":null,"person":null,"n":1},{"manager":1,"person":"Ada","n":2}]));
        for sql in [
            "SELECT s.person FROM staff s JOIN staff m ON s.manager=m.id GROUP BY m.id",
            "SELECT c.display_name FROM staff s JOIN codes c ON s.id=c.code GROUP BY s.id",
        ] {
            assert!(db.execute(sql,&[]).unwrap_err().starts_with("1055"),"{sql}");
        }
        assert_eq!(rows(&mut db,"SELECT s.id,COUNT(*) AS n FROM staff s JOIN codes c
            ON s.id=c.code GROUP BY s.id"),json!([{"id":1,"n":2}]));
    }
}
