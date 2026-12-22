import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { MyLiteDB } from "mylitedb";
import { initMyLiteDB } from "mylitedb/browser";

const WebDB = await initMyLiteDB({
  module_or_path: readFileSync(new URL("./web/mylite_bg.wasm", import.meta.url)),
});
for (const Database of [MyLiteDB, WebDB]) {
  for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
    const db = new Database({ version });
    try {
      db.exec("CREATE DATABASE reports; USE reports");
      db.exec("CREATE TABLE approx(f FLOAT,g FLOAT(25)); INSERT INTO approx VALUES(16777217,16777217)");
      assert.deepEqual(db.query("SELECT f,g FROM approx").rows,[{f:16777216,g:16777217}]);
      db.exec("CREATE TABLE empty_team(id INT)");
      assert.deepEqual(db.query(`SELECT r.x FROM empty_team t CROSS JOIN LATERAL
        (SELECT a.* FROM (SELECT ? AS x) a WHERE a.x=t.id) r`, [1]).rows, []);
      assert.throws(() => db.query(`SELECT r.x FROM empty_team t CROSS JOIN LATERAL
        (SELECT t.missing AS x) r`), /Unknown column/);
      db.exec("CREATE VIEW empty_view AS SELECT id AS k FROM empty_team");
      assert.deepEqual(db.query(`SELECT r.v FROM empty_team t LEFT JOIN LATERAL
        (WITH names_v(v) AS (SELECT * FROM empty_view) SELECT * FROM names_v) r ON r.v=t.id`).rows, []);
      db.exec("CREATE TABLE hits(id INT AUTO_INCREMENT PRIMARY KEY, n INT); INSERT INTO hits(n) VALUES(1),(1),(2)");
      assert.deepEqual(db.query("SELECT LAST_INSERT_ID() AS id, ROW_COUNT() AS n").rows,
        [{ id: 1, n: 3 }]);
      assert.deepEqual(db.query(`SELECT h.id, ROW(?,(SELECT h.id,h.n)) <=>
        ROW(?,(SELECT id,n FROM hits WHERE id=h.id AND id<=?)) AS matched
        FROM hits h ORDER BY h.id`, [7,7,2]).rows,
        [{ id: 1, matched: 1 }, { id: 2, matched: 1 }, { id: 3, matched: 0 }]);
      assert.deepEqual(db.query(`SELECT a.id, IFNULL((SELECT b.id + ? FROM hits b
        WHERE a.n=b.n AND b.id>a.id), ?) AS partner FROM hits a ORDER BY 1`, [1, 0]).rows,
        [{ id: 1, partner: 3 }, { id: 2, partner: 0 }, { id: 3, partner: 0 }]);
      assert.deepEqual(db.query("SELECT n FROM hits INTERSECT ALL SELECT n FROM hits WHERE id>1 ORDER BY 1").rows,
        [{ n: 1 }, { n: 2 }]);
      assert.deepEqual(db.query(`SELECT CASE ? WHEN 25 THEN 1 ELSE 0 END AS c,
        ? IS UNKNOWN AS u, ? IS NOT FALSE AS f, NULLIF(?, 25) AS n,
        ? IN (25, NULL) AS m`, ["2.5e1", null, "0", "25", "25"]).rows,
        [{ c: 1, u: 1, f: 0, n: null, m: 1 }]);
      assert.deepEqual(db.query("SELECT 7 AS n EXCEPT SELECT 1.000 WHERE FALSE").rows,[{n:"7.000"}]);
      assert.deepEqual(db.query("SELECT 10 AS n UNION ALL SELECT 2 UNION ALL SELECT 'x' WHERE FALSE ORDER BY 1").rows,
        [{n:"10"},{n:"2"}]);
      assert.deepEqual(db.query("SELECT 1 AS v INTERSECT SELECT 1.00").rows,
        [{ v: "1.00" }]);
      assert.deepEqual(db.query("SELECT ? AS v UNION ALL SELECT ? ORDER BY 1", [2, "10"]).rows,
        [{ v: "10" }, { v: "2" }]);
      db.exec("CREATE TABLE notes(hit_id INT, label VARCHAR(12)); INSERT INTO notes VALUES(2,'second')");
      assert.deepEqual(db.query(`SELECT id,(SELECT label FROM notes WHERE hit_id=id) AS note
        FROM hits WHERE EXISTS(SELECT 1 FROM notes WHERE hit_id=id) ORDER BY id`).rows,
        [{ id: 2, note: "second" }]);
      db.exec("BEGIN; UPDATE hits SET n=(SELECT hit_id FROM notes WHERE hit_id=id); DELETE FROM hits WHERE NOT EXISTS(SELECT 1 FROM notes WHERE hit_id=id)");
      assert.deepEqual(db.query("SELECT id,n FROM hits").rows, [{ id: 2, n: 2 }]);
      db.exec("ROLLBACK");
      assert.deepEqual(db.query("SELECT COUNT(*) AS n FROM hits").rows, [{ n: 3 }]);
      assert.deepEqual(db.query(`SELECT ? AS tag,h.id,r.label FROM hits h LEFT JOIN LATERAL
        (SELECT label FROM notes WHERE hit_id=h.id LIMIT ?) r ON TRUE
        WHERE h.id>? ORDER BY h.id`, ["ok", 1, 1]).rows,
        [{ tag: "ok", id: 2, label: "second" }, { tag: "ok", id: 3, label: null }]);
      db.exec("CREATE TABLE tags(id INT,tag VARCHAR(12)); INSERT INTO tags VALUES(2,'second'),(5,'fifth')");
      assert.deepEqual(db.query("SELECT id,h.id AS source_id,t.tag FROM hits h RIGHT JOIN tags t USING(id) ORDER BY id").rows,
        [{ id: 2, source_id: 2, tag: "second" }, { id: 5, source_id: null, tag: "fifth" }]);
      db.query("CREATE TABLE prefs(id INT PRIMARY KEY, n INT DEFAULT 8)");
      db.query("INSERT INTO prefs SET id=?,n=id+?", [2, 3]);
      assert.deepEqual(db.query("SELECT n FROM prefs").rows, [{ n: 5 }]);
      db.query("UPDATE prefs SET n=DEFAULT");
      assert.deepEqual(db.query("SELECT n FROM prefs").rows, [{ n: 8 }]);
      assert.equal(db.query("REPLACE INTO prefs SET id=2,n=4").affectedRows, 2);
      assert.deepEqual(db.query(`SELECT COUNT(DISTINCT n,id) AS pairs,
        GROUP_CONCAT(id ORDER BY id DESC SEPARATOR '|') AS ids,
        JSON_ARRAYAGG(n) AS nums, JSON_OBJECTAGG(id,n) AS by_id FROM hits`).rows,
        [{ pairs: 3, ids: "3|2|1", nums: [1,1,2], by_id: { 1: 1, 2: 1, 3: 2 } }]);
      assert.deepEqual(db.query("SELECT id FROM hits WHERE (n,id)>(?,?) ORDER BY n,id", [1,1]).rows,
        [{ id: 2 }, { id: 3 }]);
      assert.deepEqual(db.query("SELECT id FROM hits WHERE ROW(id,n) IN (SELECT id,n FROM hits WHERE id>?) ORDER BY id", [1]).rows,
        [{ id: 2 }, { id: 3 }]);
      assert.deepEqual(db.query("SELECT (1,NULL)=(2,NULL) AS neq, (1,NULL)<=>ROW(1,NULL) AS eq").rows,
        [{ neq: 0, eq: 1 }]);
      db.exec("CREATE TABLE marks(id INT, delta INT); INSERT INTO marks VALUES(2,1),(2,1),(7,2)");
      assert.equal(db.query("UPDATE prefs p JOIN marks m ON p.id=m.id SET p.n=p.n+m.delta").affectedRows, 1);
      assert.deepEqual(db.query("SELECT n FROM prefs").rows, [{ n: 5 }]);
      assert.equal(db.query("DELETE m FROM marks m LEFT JOIN prefs p USING(id) WHERE p.id IS NULL").affectedRows, 1);
      assert.deepEqual(db.query("SELECT id FROM marks").rows, [{ id: 2 }, { id: 2 }]);
      assert.deepEqual(db.query(`SELECT ?=SOME(SELECT n FROM hits) AS member,
        ?>ALL(SELECT n FROM hits) AS bigger, NULL<ANY(SELECT id FROM hits WHERE id<0) AS empty_set`,
        [2, 3]).rows, [{ member: 1, bigger: 1, empty_set: 0 }]);
      assert.equal(db.query("UPDATE prefs p JOIN marks m USING(id) SET p.n=m.delta,m.delta=p.n").changedRows, 3);
      assert.deepEqual(db.query("SELECT delta FROM marks").rows, [{ delta: 5 }, { delta: 5 }]);
      assert.equal(db.query("DELETE p,m FROM prefs p JOIN marks m USING(id)").affectedRows, 3);
      assert.deepEqual(db.query("SELECT id FROM prefs").rows, []);
      db.exec("CREATE TABLE first_t(id INT); CREATE TABLE second_t(id INT); CREATE TABLE third_t(id INT);" +
        "INSERT INTO first_t VALUES(1),(2); INSERT INTO second_t VALUES(1),(2); INSERT INTO third_t VALUES(2)");
      assert.equal(db.query("DELETE a,b,c FROM first_t a JOIN second_t b USING(id) LEFT JOIN third_t c USING(id)").affectedRows, 5);
      assert.deepEqual(db.query(`SELECT n,GROUPING(n) AS subtotal,SUM(id)+? AS adjusted,
        ROUND(AVG(id),?) AS mean_n FROM hits GROUP BY n WITH ROLLUP
        HAVING COUNT(*)>=? ORDER BY subtotal,n`, [1,1,1]).rows, [
        { n: 1, subtotal: 0, adjusted: "4", mean_n: "1.5" },
        { n: 2, subtotal: 0, adjusted: "4", mean_n: "3.0" },
        { n: null, subtotal: 1, adjusted: "7", mean_n: "2.0" },
      ]);
      assert.equal(db.query("SELECT LAST_INSERT_ID(?) AS k", [71]).rows[0].k, 71);
      assert.equal(db.query("UPDATE hits SET n=LAST_INSERT_ID(n) WHERE id=3").insertId, 2);
      assert.equal(db.query("SELECT LAST_INSERT_ID() AS k").rows[0].k, 2);
      assert.equal(db.query("INSERT INTO hits VALUES(1,1) ON DUPLICATE KEY UPDATE id=LAST_INSERT_ID(id)").insertId, 1);
      assert.deepEqual(db.query(`SELECT n,COUNT(*) AS c,RANK() OVER (ORDER BY COUNT(*) DESC) AS r,
        SUM(COUNT(*)) OVER () AS total, VAR_POP(id) AS v FROM hits GROUP BY n ORDER BY c+1`).rows, [
        { n: 2, c: 1, r: 2, total: "3", v: 0 },
        { n: 1, c: 2, r: 1, total: "3", v: 0.25 },
      ]);
      assert.deepEqual(db.query(`SELECT NTILE(?) OVER w AS k, NTH_VALUE(n,2) OVER
        (w RANGE BETWEEN 1 PRECEDING AND CURRENT ROW) AS v FROM hits
        WINDOW w AS (ORDER BY id) ORDER BY id`, [2]).rows,
        [{ k: 1, v: null }, { k: 1, v: 1 }, { k: 2, v: 2 }]);
      assert.deepEqual(db.query(`SELECT id, SUM(n) OVER w AS rolling, COUNT(*) OVER w AS c
        FROM hits WHERE id>? WINDOW w AS (ORDER BY id ROWS ? PRECEDING)
        ORDER BY RANK() OVER (ORDER BY id DESC) LIMIT ?`, [0, 1, 2]).rows,
        [{ id: 3, rolling: "3", c: 2 }, { id: 2, rolling: "2", c: 2 }]);
      assert.deepEqual(db.query(`SELECT JSON_ARRAYAGG(NULLIF(id,2)) OVER w AS items,
        JSON_OBJECTAGG(n,id) OVER w AS obj, ?+ROW_NUMBER() OVER w AS pos
        FROM hits WINDOW w AS (ORDER BY id*? ROWS BETWEEN 1 FOLLOWING AND 1 FOLLOWING)
        ORDER BY id`, [5,1]).rows, [
        { items: [null], obj: { "1": 2 }, pos: 6 },
        { items: [3], obj: { "2": 3 }, pos: 7 },
        { items: null, obj: null, pos: 8 },
      ]);
      db.exec("CREATE TABLE window_tags(k VARCHAR(8)); INSERT INTO window_tags VALUES('A'),('b'),(NULL)");
      assert.deepEqual(db.query(`SELECT COUNT(*) OVER w AS peers FROM window_tags
        WINDOW w AS (PARTITION BY COALESCE(k,?)) ORDER BY peers`, ["a"]).rows,
        [{ peers: 1 }, { peers: 2 }, { peers: 2 }]);
      db.exec(`CREATE TABLE readings(id INT, d DATE, price DECIMAL(6,2));
        INSERT INTO readings VALUES (1,'2024-01-31',0.10),(2,'2024-02-29',0.30),(3,'2024-03-31',0.31)`);
      assert.deepEqual(db.query(`SELECT id, COUNT(*) OVER (ORDER BY price RANGE ? PRECEDING) AS p,
        COUNT(*) OVER (ORDER BY d RANGE INTERVAL ? MONTH PRECEDING) AS c
        FROM readings ORDER BY id`, [0.2,1]).rows, [
        { id: 1, p: 1, c: 1 }, { id: 2, p: 2, c: 2 }, { id: 3, p: 2, c: 2 },
      ]);
      assert.deepEqual(db.query("SELECT n,SUM(id) AS total FROM hits WHERE n=?", [1]).rows,
        [{ n: 1, total: "3" }]);
      assert.deepEqual(db.query(`SELECT id,VAR_POP(id) OVER w AS v, STDDEV_POP(id) OVER w AS sd
        FROM hits WINDOW w AS (ORDER BY id ROWS 1 PRECEDING) ORDER BY id`).rows, [
        { id: 1, v: 0, sd: 0 }, { id: 2, v: 0.25, sd: 0.5 }, { id: 3, v: 0.25, sd: 0.5 },
      ]);
      assert.deepEqual(db.query(`SELECT h.id, (h.id,(h.n,NULL))<=>(?,(?,NULL)) AS hit,
        (SELECT h.id,h.n)=(SELECT id,n FROM hits WHERE id=h.id) AS same_n
        FROM hits h ORDER BY h.id`, [1,1]).rows, [
        { id: 1, hit: 1, same_n: 1 }, { id: 2, hit: 0, same_n: 1 }, { id: 3, hit: 0, same_n: 1 },
      ]);
      assert.throws(() => db.query("SELECT ((1,2),3)=(1,(2,3))"));
      db.exec("CREATE TABLE hit_names(n INT PRIMARY KEY, label VARCHAR(10)); INSERT INTO hit_names VALUES(1,'first')");
      assert.deepEqual(db.query(`SELECT h.n,t.label,COUNT(*) AS c FROM hits h
        LEFT JOIN hit_names t USING(n) GROUP BY h.n ORDER BY h.n`).rows,
        [{ n: 1, label: "first", c: 2 }, { n: 2, label: null, c: 1 }]);
      assert.throws(() => db.query(`SELECT h.n FROM hits h LEFT JOIN hit_names t USING(n)
        GROUP BY t.n`));
      assert.deepEqual(db.query(`SELECT id,COUNT(*) OVER (ORDER BY d RANGE INTERVAL ? YEAR_MONTH PRECEDING) AS n
        FROM readings ORDER BY id`, ["0-1"]).rows,
        [{ id: 1, n: 1 }, { id: 2, n: 2 }, { id: 3, n: 2 }]);
      assert.deepEqual(db.query(`SELECT ?+INTERVAL ? DAY_MICROSECOND AS shifted,
        DATE_SUB(?,INTERVAL ? YEAR_MONTH) AS previous_d`,
        ["2024-02-29", "1 01:02:03.4", "2024-03-31", "0-1"]).rows,
        [{ shifted: "2024-03-01 01:02:03.400000", previous_d: "2024-02-29" }]);
      const batch = db.prepare("UPDATE hits SET n=n+? ORDER BY n DESC,id LIMIT ?");
      try {
        assert.equal(batch.execute([4, 1]).changedRows, 1);
        assert.equal(batch.execute([2, 0]).affectedRows, 0);
        assert.deepEqual(db.query("SELECT n FROM hits ORDER BY id").rows, [{ n: 1 }, { n: 1 }, { n: 6 }]);
        assert.throws(() => db.query("DELETE FROM hits LIMIT ALL"));
        assert.equal(db.query("DELETE FROM hits ORDER BY id DESC LIMIT ?", [2]).affectedRows, 2);
        assert.deepEqual(db.query("SELECT id FROM hits").rows, [{ id: 1 }]);
      } finally {
        batch.close();
      }
      const plan = db.prepare(`
        WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq LIMIT ?)
        SELECT n, LAG(n, ?, ?) OVER w AS prev, SUM(n) OVER w AS rolling
        FROM seq WINDOW w AS (ORDER BY n ROWS BETWEEN 1 PRECEDING AND CURRENT ROW)
        ORDER BY n`);
      try {
        assert.equal(plan.parameterCount, 3);
        assert.deepEqual(plan.execute([0, 1, -1]).rows, []);
        assert.deepEqual(plan.execute([3, 2, -1]).rows, [
          { n: 1, prev: -1, rolling: "1" },
          { n: 2, prev: -1, rolling: "3" },
          { n: 3, prev: 1, rolling: "5" },
        ]);
      } finally {
        plan.close();
      }
      assert.deepEqual(
        db.query("SELECT JSON_OVERLAPS(?, ?) AS hit, SEC_TO_TIME(0.125) AS t",
          ['["茶",2]', '["茶"]']).rows,
        [{ hit: 1, t: "00:00:00.125" }],
      );
    } finally {
      db.close();
    }
  }
}
console.log("Node and web WASM window, JSON and time queries passed on four profiles");
