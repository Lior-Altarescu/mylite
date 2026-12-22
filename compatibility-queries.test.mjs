import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";
import { test } from "node:test";
import { withServer } from "mylitedb/testing";

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " application queries and procedure state", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      const other = await s.connect();
      try {
        await c.query(`
          CREATE TABLE account(id INT AUTO_INCREMENT PRIMARY KEY, team INT);
          INSERT INTO account(team) VALUES (4),(4),(7)`);
        const status = "SELECT LAST_INSERT_ID() AS id, ROW_COUNT() AS n";
        assert.deepEqual((await c.query(status))[0], [{ id: 1, n: 3 }]);
        assert.deepEqual((await other.query("SELECT LAST_INSERT_ID() AS id"))[0], [{ id: 0 }]);
        const lock = "SELECT GET_LOCK('report',?) AS n";
        assert.deepEqual((await c.execute(lock, [0]))[0], [{ n: 1 }]);
        assert.deepEqual((await other.execute(lock, [0.05]))[0], [{ n: 0 }]);
        const waiting = other.execute(lock, [5]);
        await delay(50);
        assert.deepEqual((await c.query("SELECT RELEASE_ALL_LOCKS() AS n"))[0], [{ n: 1 }]);
        assert.deepEqual((await waiting)[0], [{ n: 1 }]);
        const sql = `SELECT a.id, COALESCE((SELECT b.id + ? FROM account b
          WHERE b.team=a.team AND b.id>a.id AND b.id<=?), ?) AS next_id
          FROM account a ORDER BY 1`;
        for (const max of [2, 1, 3]) {
          assert.deepEqual((await c.execute(sql, [10, max, -1]))[0], [
            { id: 1, next_id: max === 1 ? -1 : 12 },
            { id: 2, next_id: -1 },
            { id: 3, next_id: -1 },
          ]);
        }
        assert.deepEqual((await c.query(`SELECT team AS t, COUNT(*) AS n
          FROM account GROUP BY t ORDER BY 2 DESC`))[0],
          [{ t: 4, n: 2 }, { t: 7, n: 1 }]);
        assert.deepEqual((await c.execute(`SELECT team FROM account
          EXCEPT ALL SELECT team FROM account WHERE id=? ORDER BY 1`, [1]))[0],
          [{ team: 4 }, { team: 7 }]);
        await c.query(`CREATE PROCEDURE count_up(OUT n INT) BEGIN
          DECLARE finished CONDITION FOR SQLSTATE '45000';
          DECLARE CONTINUE HANDLER FOR finished SET n=n+10;
          SET n=0;
          REPEAT SET n=n+1; UNTIL n=3 END REPEAT;
          SIGNAL finished;
        END; CALL count_up(@r)`);
        assert.deepEqual((await c.query("SELECT @r AS n"))[0], [{ n: 13 }]);
      } finally {
        await other.end();
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " lock cancellation, reset and session reuse", () =>
    withServer(async (s) => {
      const holder = await s.connect();
      const waiter = await s.connect();
      try {
        const sql = "SELECT GET_LOCK(?, ?) AS acquired";
        const args = ["fixture", 0];
        const yes = [{ acquired: 1 }];
        const no = [{ acquired: 0 }];
        assert.deepEqual((await holder.execute(sql, args))[0], yes);
        assert.deepEqual((await holder.execute(sql, args))[0], yes);
        const [[{ id }]] = await waiter.query("SELECT CONNECTION_ID() AS id");
        const pending = assert.rejects(waiter.execute(sql, ["fixture", 5]), {
          errno: 1317,
        });
        await delay(100);
        await holder.query("KILL QUERY " + id);
        await pending;
        assert.deepEqual((await waiter.execute(sql, args))[0], no);
        await holder.query("SELECT RELEASE_LOCK('fixture')");
        assert.deepEqual((await waiter.execute(sql, args))[0], no);
        await holder.reset();
        assert.deepEqual((await waiter.execute(sql, args))[0], yes);
        await waiter.reset();
        assert.deepEqual((await holder.execute(sql, args))[0], yes);
      } finally {
        await waiter.end();
        await holder.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " mixed comparisons and nullable predicates over mysql2", () =>
    withServer(async (s) => {
      const c = await s.connect();
      try {
        const sql = `SELECT CASE ? WHEN 125 THEN 'matched' ELSE 'other' END AS label,
          ? IN (125, NULL) AS membership, ? IS NOT TRUE AS inactive,
          NULLIF(?,125) IS NULL AS nulled, ? IS UNKNOWN AS missing`;
        for (const [value, label, membership, inactive, nulled, missing] of [
          ["1.25e2kg", "matched", 1, 0, 1, 0],
          [125, "matched", 1, 0, 1, 0],
          ["", "other", null, 1, 0, 0],
          [null, "other", null, 1, 1, 1],
          ["125", "matched", 1, 0, 1, 0],
        ]) {
          const params = Array(5).fill(value);
          const expected = [{ label, membership, inactive, nulled, missing }];
          assert.deepEqual((await c.execute(sql, params))[0], expected);
          assert.deepEqual((await c.query(sql, params))[0], expected);
        }
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " common set types across prepared executions", () =>
    withServer(async (s) => {
      const c = await s.connect();
      try {
        const sql = "SELECT ? AS v UNION ALL SELECT ? ORDER BY 1";
        for (const [left, right, first, second] of [
          [2, "10", "10", "2"],
          [2, 10, 2, 10],
          ["10", 2, "10", "2"],
          [null, 2, null, 2],
        ]) {
          assert.deepEqual((await c.execute(sql, [left, right]))[0],
            [{ v: first }, { v: second }]);
        }
        assert.deepEqual((await c.query("SELECT 1 AS v INTERSECT SELECT 1.00"))[0],
          [{ v: "1.00" }]);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " unqualified correlated columns and prepared schema changes", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      try {
        await c.query(`CREATE TABLE accounts(id INT PRIMARY KEY, minimum_n INT);
          CREATE TABLE events(account_id INT, amount INT);
          INSERT INTO accounts VALUES(1,10),(2,20),(3,NULL);
          INSERT INTO events VALUES(1,12),(2,15)`);
        const sql = `SELECT id, (SELECT amount+? FROM events
          WHERE account_id=id AND amount>minimum_n) AS v
          FROM accounts ORDER BY 1`;
        const before = [{ id: 1, v: 13 }, { id: 2, v: null }, { id: 3, v: null }];
        assert.deepEqual((await c.query(sql, [1]))[0], before);
        assert.deepEqual((await c.execute(sql, [1]))[0], before);
        await c.query("ALTER TABLE events ADD COLUMN id INT DEFAULT 2");
        assert.deepEqual((await c.execute(sql, [3]))[0],
          [{ id: 1, v: 18 }, { id: 2, v: null }, { id: 3, v: null }]);
        await c.query("ALTER TABLE events DROP COLUMN id");
        assert.deepEqual((await c.execute(sql, [1]))[0], before);
        await assert.rejects(c.query(`SELECT (SELECT id) FROM accounts a
          JOIN accounts b ON a.id=b.id`), { errno: 1052 });
        assert.deepEqual((await c.query(`SELECT id FROM accounts WHERE NOT EXISTS
          (SELECT 1 FROM events WHERE account_id=id)`))[0], [{ id: 3 }]);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " correlated writes honor grants, rollback and atomic errors", () =>
    withServer(async (s) => {
      await s.query("CREATE TABLE dest(id INT PRIMARY KEY,n INT)");
      await s.query("CREATE TABLE src(pid INT,v INT)");
      await s.query("INSERT INTO dest VALUES(1,0),(2,0),(3,0)");
      await s.query("INSERT INTO src VALUES(1,7),(2,9)");
      await s.query("CREATE USER 'writer'@'%'");
      await s.query("GRANT SELECT, UPDATE, DELETE ON ddl_test.dest TO 'writer'@'%'");
      const c = await s.connect({ user: "writer", password: "" });
      try {
        const sql = "UPDATE dest SET n=(SELECT v+? FROM src WHERE pid=id)";
        const remove = "DELETE FROM dest WHERE NOT EXISTS(SELECT 1 FROM src WHERE pid=id)";
        const read = "SELECT id,n FROM dest ORDER BY 1";
        const baseline = (await c.query(read))[0];
        await assert.rejects(c.execute(sql, [1]), { errno: 1142 });
        await s.query("GRANT SELECT ON ddl_test.src TO 'writer'@'%'");
        await c.beginTransaction();
        await c.execute(sql, [3]);
        await c.query(remove);
        assert.deepEqual((await c.query(read))[0], [{ id: 1, n: 10 }, { id: 2, n: 12 }]);
        await c.rollback();
        assert.deepEqual((await c.query(read))[0], baseline);
        await s.query("INSERT INTO src VALUES(2,10)");
        await assert.rejects(c.execute(sql, [1]), { errno: 1242 });
        assert.deepEqual((await c.query(read))[0], baseline);
        await s.query("REVOKE SELECT ON ddl_test.src FROM 'writer'@'%'");
        await assert.rejects(c.execute(sql, [2]), { errno: 1142 });
        await assert.rejects(c.query(remove), { errno: 1142 });
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " prepared top rows per parent with LEFT JOIN LATERAL", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      try {
        await c.query(`CREATE TABLE teams(id INT PRIMARY KEY);
          CREATE TABLE events(seq INT PRIMARY KEY, team_id INT, INDEX by_team(team_id));
          INSERT INTO teams VALUES (1),(2),(3);
          INSERT INTO events VALUES (1,1),(2,1),(3,1),(4,2)`);
        const sql = `SELECT ? AS tag,t.id,r.seq FROM teams t LEFT JOIN LATERAL
          (SELECT seq FROM events e WHERE e.team_id=t.id AND seq>?
           ORDER BY seq DESC LIMIT ?) AS r ON r.seq<=?
          WHERE t.id>=? ORDER BY t.id,r.seq DESC`;
        const two = [
          { tag: "a", id: 1, seq: 3 }, { tag: "a", id: 1, seq: 2 },
          { tag: "a", id: 2, seq: null }, { tag: "a", id: 3, seq: null },
        ];
        assert.deepEqual((await c.execute(sql, ["a", 0, 2, 3, 1]))[0], two);
        assert.deepEqual((await c.execute(sql, ["b", 2, 1, 5, 2]))[0],
          [{ tag: "b", id: 2, seq: 4 }, { tag: "b", id: 3, seq: null }]);
        assert.deepEqual((await c.execute(sql, ["a", 0, 2, 3, 1]))[0], two);
        await c.beginTransaction();
        await c.query("DELETE FROM teams");
        const [empty, fields] = await c.execute(sql, ["a", 0, 2, 3, 1]);
        assert.deepEqual(empty, []);
        assert.deepEqual(fields.map((f) => f.name), ["tag", "id", "seq"]);
        await c.rollback();
        assert.deepEqual((await c.execute(sql, ["a", 0, 2, 3, 1]))[0], two);
        await assert.rejects(c.query("SELECT r.x FROM teams t JOIN (SELECT t.id AS x) r ON TRUE"),
          { errno: 1054 });
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " common join columns and right-side preservation", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true, rowsAsArray: true });
      try {
        await c.query(`CREATE TABLE region(title VARCHAR(10), id INT PRIMARY KEY);
          CREATE TABLE counts(id INT, total INT);
          INSERT INTO region VALUES('one',1),('two',2);
          INSERT INTO counts VALUES(2,20),(3,30)`);
        const [left, fields] = await c.query("SELECT * FROM region NATURAL LEFT JOIN counts ORDER BY id");
        assert.deepEqual(fields.map((f) => f.name), ["id", "title", "total"]);
        assert.deepEqual(left, [[1, "one", null], [2, "two", 20]]);
        const [right] = await c.execute(`SELECT id, a.id, b.id, title, total
          FROM region a RIGHT JOIN counts b USING(id) WHERE id>? ORDER BY id`, [1]);
        assert.deepEqual(right, [[2, 2, 2, "two", 20], [3, null, 3, null, 30]]);
        const [compound] = await c.execute(`SELECT a.id,b.id FROM region a
          RIGHT JOIN counts b ON a.id=b.id AND b.total>? ORDER BY b.id`, [22]);
        assert.deepEqual(compound, [[null, 2], [null, 3]]);
        await assert.rejects(c.query("SELECT * FROM region JOIN counts USING(absent_column)"),
          { errno: 1054 });
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " ordered write batches, parameter reuse and row counts", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true, rowsAsArray: true });
      const other = await s.connect({ flags: "-FOUND_ROWS" });
      try {
        await c.query(`CREATE TABLE queue_items(id INT PRIMARY KEY, n INT);
          INSERT INTO queue_items VALUES(1,2),(2,5),(3,2),(4,7)`);
        const sql = "UPDATE queue_items SET n=n+? WHERE id>? ORDER BY ABS(n-?), id DESC LIMIT ?";
        await c.beginTransaction();
        assert.equal((await c.execute(sql, [10, 0, 2, 1]))[0].affectedRows, 1);
        assert.equal((await c.execute(sql, [1, 1, 7, 0]))[0].affectedRows, 0);
        assert.equal((await c.execute(sql, [0, 1, 7, 2]))[0].affectedRows, 2);
        assert.deepEqual((await c.query("SELECT ROW_COUNT()"))[0], [[2]]);
        assert.deepEqual((await c.query("SELECT n FROM queue_items ORDER BY id"))[0], [[2],[5],[12],[7]]);
        await assert.rejects(c.execute("DELETE FROM queue_items ORDER BY id LIMIT ?", [-1]), { errno: 1210 });
        assert.equal((await c.execute("DELETE FROM queue_items ORDER BY id LIMIT ?", [2]))[0].affectedRows, 2);
        assert.deepEqual((await c.query("SELECT id FROM queue_items ORDER BY id"))[0], [[3],[4]]);
        await c.rollback();
        assert.equal((await other.execute(sql, [0, 0, 2, 2]))[0].affectedRows, 0);
        assert.deepEqual((await other.query("SELECT ROW_COUNT() AS n"))[0], [{ n: 0 }]);
        await c.beginTransaction();
        await c.query("UPDATE queue_items SET n=9 ORDER BY id LIMIT 1");
        await other.query("SET SESSION innodb_lock_wait_timeout=1");
        await other.query("UPDATE queue_items SET n=11 WHERE id=4");
        await c.rollback();
        assert.deepEqual((await c.query("SELECT n FROM queue_items ORDER BY id"))[0], [[2],[5],[2],[11]]);
      } finally {
        await Promise.all([c.end(), other.end()]);
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " INSERT SET, REPLACE and assignment defaults", () =>
    withServer(async (s) => {
      const c = await s.connect({ rowsAsArray: true });
      try {
        await c.query("CREATE TABLE marker(id INT PRIMARY KEY, score INT DEFAULT 7, tag VARCHAR(20))");
        const sql = `INSERT INTO marker SET id=?,score=id+?,tag=CONCAT(?,',',?)
          ON DUPLICATE KEY UPDATE score=DEFAULT,tag=?`;
        assert.equal((await c.execute(sql, [1, 3, "a", "b", "repeat"]))[0].affectedRows, 1);
        assert.deepEqual((await c.query("SELECT * FROM marker"))[0], [[1, 4, "a,b"]]);
        assert.equal((await c.execute(sql, [1, 5, "c", "d", "repeat"]))[0].affectedRows, 2);
        assert.deepEqual((await c.query("SELECT * FROM marker"))[0], [[1, 7, "repeat"]]);
        await c.execute("REPLACE INTO marker SET id=?,score=?", [1, 10]);
        await c.execute("UPDATE marker SET score=DEFAULT ORDER BY id LIMIT ?", [1]);
        assert.deepEqual((await c.query("SELECT * FROM marker"))[0], [[1, 7, null]]);
        await assert.rejects(c.query("INSERT INTO marker SET id=2,id=3"), { errno: 1110 });
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const options = { version, executable: process.env.MYLITEDB_TEST_BINARY };
  test(version + " independent replica retains procedure and trigger write limits", () =>
    withServer(async (primary) => {
      await primary.query("CREATE TABLE jobs(id INT PRIMARY KEY, n INT DEFAULT 0)");
      await primary.query("CREATE TABLE pending(id INT PRIMARY KEY)");
      await primary.query("INSERT INTO jobs(id) VALUES(1),(2),(3)");
      await primary.query("INSERT INTO pending VALUES(1),(2),(3)");
      await primary.query(`CREATE TRIGGER pop_pending AFTER UPDATE ON jobs FOR EACH ROW
        DELETE FROM pending WHERE id<=NEW.id ORDER BY id ASC LIMIT 1`);
      await primary.query(`CREATE PROCEDURE mark_jobs(IN amount INT) BEGIN
        UPDATE jobs SET n=1 ORDER BY id DESC LIMIT amount;
      END`);
      const [{ g }] = await primary.query("SELECT @@global.gtid_executed AS g");
      await withServer(async (replica) => {
        await replica.query(
          "CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1',SOURCE_PORT=?,SOURCE_AUTO_POSITION=1",
          [primary.port],
        );
        await replica.startReplication();
        assert.deepEqual(await replica.query("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,5) AS ready", [g]),
          [{ ready: 0 }]);
        await replica.stopReplication();
        await replica.query("RESET REPLICA ALL");
        await replica.query("CALL mark_jobs(1)");
        assert.deepEqual(await replica.query("SELECT id FROM jobs WHERE n=1"), [{ id: 3 }]);
        assert.deepEqual(await replica.query("SELECT id FROM pending ORDER BY id"), [{ id: 2 }, { id: 3 }]);
        assert.deepEqual(await primary.query("SELECT id FROM jobs WHERE n=1"), []);
      }, options);
    }, options));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " grouped collections, session limits and JSON metadata", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      const other = await s.connect();
      try {
        await c.query(`CREATE TABLE colors(id INT PRIMARY KEY, k VARCHAR(20), v INT);
          INSERT INTO colors VALUES(1,'red',3),(2,'blue',4),(3,'red',3),(4,'green',NULL)`);
        const sql = `SELECT COUNT(DISTINCT k,v) AS pairs,
          GROUP_CONCAT(DISTINCT k ORDER BY k DESC SEPARATOR '|') AS names,
          JSON_ARRAYAGG(v) AS vals, JSON_OBJECTAGG(k,v) AS colors FROM colors WHERE id>=?`;
        const [data, fields] = await c.execute(sql, [1]);
        assert.deepEqual(data, [{ pairs: 2, names: "red|green|blue", vals: [3,4,3,null],
          colors: { red: 3, blue: 4, green: null } }]);
        assert.deepEqual(fields.map((f) => f.columnType), [8, 253, 245, 245]);
        assert.deepEqual((await c.execute(sql, [5]))[0],
          [{ pairs: 0, names: null, vals: null, colors: null }]);
        await c.query("SET SESSION group_concat_max_len=5");
        const short = await c.execute(sql, [1]);
        assert.equal(short[0][0].names, "red|g");
        assert.deepEqual((await c.query("SHOW WARNINGS"))[0],
          [{ Level: "Warning", Code: 1260, Message: "Row 2 was cut by GROUP_CONCAT()" }]);
        assert.equal((await other.execute(sql, [1]))[0][0].names, "red|green|blue");
        await assert.rejects(c.query("SELECT JSON_OBJECTAGG(v,k) FROM colors"), { errno: 3158 });
      } finally {
        await Promise.all([c.end(), other.end()]);
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " repeated timer cancellation leaves the connection usable", () =>
    withServer(async (s) => {
      const c = await s.connect();
      const killer = await s.connect();
      try {
        const [[{ id }]] = await c.query("SELECT CONNECTION_ID() AS id");
        for (let i = 0; i < 10; i++) {
          const sleeper = i % 2 ? c.query("SELECT SLEEP(2) AS n") : c.execute("SELECT SLEEP(?) AS n", [2]);
          const kill = delay(45 + i).then(() => killer.query("KILL QUERY " + id));
          const [[rows]] = await Promise.all([sleeper, kill]);
          assert.deepEqual(rows, [{ n: 1 }]);
          assert.deepEqual((await c.query("SELECT SLEEP(0) AS n"))[0], [{ n: 0 }]);
        }
      } finally {
        await Promise.all([c.end(), killer.end()]);
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " tuple parameters, correlated membership and atomic writes", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true, rowsAsArray: true });
      try {
        await c.query(`CREATE TABLE event_log(id INT PRIMARY KEY, k INT, v INT);
          CREATE TABLE keys_seen(k INT,v INT);
          INSERT INTO event_log VALUES(1,1,3),(2,2,NULL),(3,2,4),(4,3,5);
          INSERT INTO keys_seen VALUES(1,3),(2,4),(3,NULL)`);
        const page = "SELECT id FROM event_log WHERE (k,id)>(?,?) ORDER BY k,id LIMIT ?";
        assert.deepEqual((await c.execute(page, [1, 1, 2]))[0], [[2],[3]]);
        assert.deepEqual((await c.execute(page, [2, 3, 2]))[0], [[4]]);
        const sql = `SELECT id,ROW(e.k,e.v) IN (SELECT k,v FROM keys_seen WHERE k=e.k AND k>?) AS hit,
          (k,v)<=>(?,?) AS same FROM event_log e ORDER BY id`;
        assert.deepEqual((await c.execute(sql, [0,2,null]))[0], [[1,1,0],[2,null,1],[3,1,0],[4,null,0]]);
        assert.deepEqual((await c.execute(sql, [2,3,5]))[0], [[1,0,0],[2,0,0],[3,0,0],[4,null,1]]);
        await c.beginTransaction();
        const [r] = await c.execute("UPDATE event_log SET v=v+? WHERE (k,v) IN (SELECT k,v FROM keys_seen)", [1]);
        assert.equal(r.affectedRows, 2);
        assert.equal((await c.execute("DELETE FROM event_log WHERE (k,v) IN ((?,?),(?,?))", [1,4,2,5]))[0].affectedRows, 2);
        await c.rollback();
        await assert.rejects(c.query("DELETE FROM event_log WHERE (k,v) IN (SELECT k FROM keys_seen)"),
          { errno: 1241, sqlState: "21000" });
        await assert.rejects(c.query("UPDATE event_log SET v=0 WHERE (k,v)=(SELECT k,v FROM keys_seen)"),
          { errno: 1242, sqlState: "21000" });
        assert.deepEqual((await c.query("SELECT v FROM event_log ORDER BY id"))[0], [[3],[null],[4],[5]]);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " joined update, anti-join delete and source immutability", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true, rowsAsArray: true });
      try {
        await c.query(`CREATE TABLE stock(id INT PRIMARY KEY, qty INT);
          CREATE TABLE changes(id INT, delta INT);
          INSERT INTO stock VALUES(1,10),(2,20),(3,30);
          INSERT INTO changes VALUES(1,5),(1,5),(3,-1)`);
        const change = `UPDATE stock s JOIN changes c ON s.id=c.id AND c.delta>?
          SET s.qty=s.qty+c.delta+? WHERE s.id>=?`;
        await c.beginTransaction();
        assert.equal((await c.execute(change, [-2, 1, 1]))[0].affectedRows, 2);
        assert.deepEqual((await c.query("SELECT qty FROM stock ORDER BY id"))[0], [[16],[20],[30]]);
        const remove = "DELETE s FROM stock s LEFT JOIN changes c ON s.id=c.id WHERE c.id IS NULL AND s.id>?";
        assert.equal((await c.execute(remove, [0]))[0].affectedRows, 1);
        assert.deepEqual((await c.query("SELECT id FROM stock ORDER BY id"))[0], [[1],[3]]);
        await c.rollback();
        assert.equal((await c.execute(change, [0, 0, 1]))[0].affectedRows, 1);
        await assert.rejects(c.query("UPDATE stock s JOIN changes c ON c.id=s.id SET s.qty=0 LIMIT 1"),
          { errno: 1221 });
        await assert.rejects(c.query("UPDATE stock s JOIN changes c ON c.id=s.id SET s.id=8"),
          { errno: 1062 });
        assert.deepEqual((await c.query("SELECT * FROM stock ORDER BY id"))[0], [[1,15],[2,20],[3,30]]);
        assert.equal((await c.execute("DELETE FROM c USING changes c JOIN stock s USING(id) WHERE s.qty<?",
          [20]))[0].affectedRows, 2);
        assert.deepEqual((await c.query("SELECT * FROM changes"))[0], [[3,-1]]);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " numeric and text join keys use SQL comparisons", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true, rowsAsArray: true });
      try {
        await c.query(`CREATE TABLE items(id INT PRIMARY KEY, qty INT);
          CREATE TABLE codes(k VARCHAR(10), rate INT, INDEX key_code(k));
          INSERT INTO items VALUES (1,10),(2,20),(3,30);
          INSERT INTO codes VALUES('01',3),('2.0',5),(NULL,0)`);
        const sql = "SELECT i.id,c.rate FROM items i LEFT JOIN codes c ON i.id=c.k";
        assert.deepEqual((await c.query(sql + " ORDER BY i.id"))[0], [[1,3],[2,5],[3,null]]);
        assert.deepEqual((await c.execute(sql + " AND ? ORDER BY i.id", [1]))[0], [[1,3],[2,5],[3,null]]);
        await c.execute("UPDATE items i JOIN codes c ON c.k=i.id SET i.qty=i.qty+c.rate WHERE i.id>=?", [1]);
        assert.deepEqual((await c.query("SELECT qty FROM items ORDER BY id"))[0], [[13],[25],[30]]);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " quantified subqueries, parameter order and NULL groups", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true, rowsAsArray: true });
      try {
        await c.query(`CREATE TABLE items(id INT PRIMARY KEY, n INT);
          CREATE TABLE ratings(pid INT,v INT);
          INSERT INTO items VALUES(1,2),(2,5),(3,NULL);
          INSERT INTO ratings VALUES(1,NULL),(1,2),(2,3),(2,4)`);
        const sql = `SELECT i.id, i.n+? = SOME(SELECT v+? FROM ratings WHERE pid=i.id) AS hit,
          i.n > ALL(SELECT v FROM ratings WHERE pid=i.id AND pid>?) AS bigger
          FROM items i WHERE i.id>=? ORDER BY i.id`;
        assert.deepEqual((await c.execute(sql, [1,1,0,1]))[0], [[1,1,0],[2,0,1],[3,0,1]]);
        assert.deepEqual((await c.execute(sql, [0,2,1,1]))[0], [[1,null,1],[2,1,1],[3,0,1]]);
        await c.beginTransaction();
        assert.equal((await c.execute("DELETE FROM items WHERE n=ANY(SELECT v FROM ratings WHERE pid=?)",
          [1]))[0].affectedRows, 1);
        await c.rollback();
        await assert.rejects(c.query("DELETE FROM items WHERE n=ANY(SELECT v FROM ratings LIMIT 1)"),
          { errno: 1235, sqlState: "42000" });
        await assert.rejects(c.query("SELECT 2>ALL(SELECT pid,v FROM ratings)"),
          { errno: 1241, sqlState: "21000" });
        assert.deepEqual((await c.query("SELECT id FROM items ORDER BY id"))[0], [[1],[2],[3]]);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " multiple targets, prepared counts and later-table rollback", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true, rowsAsArray: true });
      try {
        await c.query(`CREATE TABLE inventory(id INT PRIMARY KEY, qty INT);
          CREATE TABLE prices(id INT PRIMARY KEY, amount INT);
          INSERT INTO inventory VALUES(1,10),(2,20),(3,30);
          INSERT INTO prices VALUES(1,3),(2,5)`);
        const change = `UPDATE inventory i JOIN prices p ON p.id=i.id AND p.amount>=?
          SET p.amount=i.qty+?,i.qty=p.amount+? WHERE i.id<=?`;
        await c.beginTransaction();
        assert.equal((await c.execute(change, [3, 2, 1, 2]))[0].affectedRows, 4);
        assert.deepEqual((await c.query("SELECT qty,amount FROM inventory JOIN prices USING(id) ORDER BY id"))[0],
          [[4,12],[6,22]]);
        await c.rollback();
        await assert.rejects(c.execute(
          "UPDATE inventory i JOIN prices p USING(id) SET i.qty=?,p.id=?", [1, 10]), { errno: 1062 });
        assert.deepEqual((await c.query("SELECT qty,amount FROM inventory JOIN prices USING(id) ORDER BY id"))[0],
          [[10,3],[20,5]]);
        assert.equal((await c.execute("DELETE i,p FROM inventory i JOIN prices p USING(id) WHERE p.id=?",
          [1]))[0].affectedRows, 2);
        assert.equal((await c.query("DELETE FROM p USING inventory i JOIN prices p USING(id)"))[0].affectedRows, 1);
        assert.deepEqual((await c.query("SELECT id FROM inventory ORDER BY id"))[0], [[2],[3]]);
        assert.deepEqual((await c.query("SELECT id FROM prices"))[0], []);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " multi-target writes check locks on every table", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true, rowsAsArray: true });
      try {
        await c.query(`CREATE TABLE products(id INT PRIMARY KEY, qty INT);
          CREATE TABLE orders(id INT PRIMARY KEY, n INT);
          CREATE TABLE fees(id INT PRIMARY KEY, amount INT);
          INSERT INTO products VALUES(1,3),(2,5);
          INSERT INTO orders VALUES(1,10),(2,20);
          INSERT INTO fees VALUES(1,1);
          LOCK TABLES products READ, orders WRITE, fees WRITE`);
        await c.query(`UPDATE products JOIN orders USING(id) LEFT JOIN fees USING(id)
          SET orders.n=products.qty,fees.amount=orders.n`);
        await assert.rejects(c.query(`UPDATE products JOIN orders USING(id)
          SET orders.n=99, products.qty=99`), { errno: 1099 });
        await c.query("UNLOCK TABLES");
        assert.deepEqual((await c.query("SELECT n FROM orders ORDER BY id"))[0], [[3],[5]]);
        assert.deepEqual((await c.query("SELECT amount FROM fees"))[0], [[10]]);
        const [removed] = await c.execute(`DELETE products,orders,fees FROM products
          JOIN orders USING(id) LEFT JOIN fees USING(id) WHERE products.id>=?`, [1]);
        assert.equal(removed.affectedRows, 5);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " rollup includes real NULL keys, subtotals and a grand total", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true, rowsAsArray: true });
      try {
        await c.query(`CREATE TABLE sales(region INT,shop INT,amount INT);
          INSERT INTO sales VALUES(1,NULL,5),(1,2,3),(1,2,7),(2,2,9)`);
        const sql = `SELECT region,shop,GROUPING(region,shop) AS mask,COUNT(*) AS n,
          ROUND(AVG(amount),?) AS mean_n, SUM(amount)+? AS adjusted
          FROM sales WHERE region>=? GROUP BY region,shop WITH ROLLUP
          HAVING SUM(amount) IS NOT NULL AND COUNT(*)>=?
          ORDER BY mask,region,shop`;
        const [all, fields] = await c.execute(sql, [1, 2, 1, 1]);
        assert.deepEqual(fields.map(f => f.name), ["region","shop","mask","n","mean_n","adjusted"]);
        assert.deepEqual(all, [
          [1,null,0,1,"5.0","7"],[1,2,0,2,"5.0","12"],[2,2,0,1,"9.0","11"],
          [1,null,1,3,"5.0","17"],[2,null,1,1,"9.0","11"],[null,null,3,4,"6.0","26"],
        ]);
        assert.deepEqual((await c.execute(sql, [2,0,2,1]))[0], [
          [2,2,0,1,"9.00","9"],[2,null,1,1,"9.00","9"],[null,null,3,1,"9.00","9"],
        ]);
        assert.deepEqual((await c.query(`SELECT SUM(amount) AS total FROM sales
          GROUP BY region WITH ROLLUP HAVING GROUPING(region)=1`))[0], [["24"]]);
        await assert.rejects(c.query("SELECT GROUPING(shop) FROM sales GROUP BY region WITH ROLLUP"),
          { errno: 3580 });
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " LAST_INSERT_ID setter, counter and unchanged upsert", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true, flags: "-FOUND_ROWS" });
      const other = await s.connect();
      const readId = async conn => (await conn.query("SELECT LAST_INSERT_ID() AS id"))[0][0].id;
      try {
        await c.query(`CREATE TABLE metrics(id INT AUTO_INCREMENT PRIMARY KEY, label VARCHAR(16) UNIQUE, n INT);
          INSERT INTO metrics VALUES(12,'existing',3)`);
        assert.deepEqual((await c.execute("SELECT LAST_INSERT_ID(?) AS id", [77]))[0], [{ id: 77 }]);
        assert.equal(await readId(c), 77);
        assert.equal(await readId(other), 0);
        const upsert = `INSERT INTO metrics(label,n) VALUES(?,?)
          ON DUPLICATE KEY UPDATE id=LAST_INSERT_ID(id), n=?`;
        for (const [qty, expected] of [[3,0],[7,2],[7,0]]) {
          const [result] = await c.execute(upsert, ["existing",1,qty]);
          assert.equal(result.insertId, 12);
          assert.equal(result.affectedRows, expected);
          assert.equal(await readId(c), 12);
        }
        await c.beginTransaction();
        const [result] = await c.execute("UPDATE metrics SET n=LAST_INSERT_ID(n+?) WHERE id=?", [2,12]);
        assert.equal(result.insertId, 9);
        await c.rollback();
        assert.equal(await readId(c), 9);
        assert.equal(await readId(other), 0);
        assert.deepEqual((await other.query("SELECT n FROM metrics WHERE id=12"))[0], [{ n: 7 }]);
        const [added] = await c.execute(upsert, ["new",2,3]);
        assert.ok(added.insertId > 12);
        assert.equal(await readId(c), added.insertId);
        await assert.rejects(c.query("SELECT LAST_INSERT_ID(1,2)"), { errno: 1582 });
      } finally {
        await Promise.all([c.end(), other.end()]);
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " grouped analytics and prepared window frames", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      try {
        await c.query(`CREATE TABLE report(id INT PRIMARY KEY, team INT, x INT);
          INSERT INTO report VALUES (1,1,2),(2,1,4),(3,2,10),(4,3,5),(5,3,5)`);
        const sql = `SELECT team, SUM(x) AS total, RANK() OVER (ORDER BY SUM(x) DESC) AS r,
          SUM(COUNT(*)) OVER () AS n, STDDEV_POP(x) AS sd
          FROM report GROUP BY team HAVING COUNT(*)>? ORDER BY total+? DESC`;
        assert.deepEqual((await c.execute(sql, [1, 0]))[0], [
          { team: 3, total: "10", r: 1, n: "4", sd: 0 },
          { team: 1, total: "6", r: 2, n: "4", sd: 1 },
        ]);
        const shared = `SELECT id, SUM(x) OVER w AS rolling, COUNT(*) OVER w AS n
          FROM report WHERE id>? WINDOW w AS (ORDER BY id ROWS ? PRECEDING)
          ORDER BY ROW_NUMBER() OVER (ORDER BY id DESC) LIMIT ?`;
        assert.deepEqual((await c.execute(shared, [1, 1, 2]))[0], [
          { id: 5, rolling: "10", n: 2 }, { id: 4, rolling: "15", n: 2 },
        ]);
        assert.deepEqual((await c.execute(shared, [2, 0, 1]))[0],
          [{ id: 5, rolling: "5", n: 1 }]);
        const frame = `SELECT NTILE(?) OVER w AS bucket,
          COUNT(*) OVER (w RANGE BETWEEN ? PRECEDING AND CURRENT ROW) AS n
          FROM report WINDOW w AS (ORDER BY x,id) ORDER BY id`;
        await assert.rejects(c.execute(frame, [2, 2]), { errno: 3587 });
        const valid = frame.replace("x,id", "id");
        assert.deepEqual((await c.execute(valid, [2, 1]))[0], [
          { bucket: 1, n: 1 }, { bucket: 1, n: 2 }, { bucket: 1, n: 2 },
          { bucket: 2, n: 2 }, { bucket: 2, n: 2 },
        ]);
        await assert.rejects(c.execute(valid, [0, 1]), { errno: 1210 });
        assert.equal((await c.execute(valid, [9, 0]))[0][4].bucket, 5);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " prepared JSON frames and window arithmetic", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      try {
        await c.query(`CREATE TABLE ticks(id INT PRIMARY KEY,k VARCHAR(8),n INT);
          INSERT INTO ticks VALUES(1,'a',3),(2,'b',NULL),(3,'a',5),(4,NULL,6)`);
        const folded = `SELECT id, COUNT(*) OVER w AS peers FROM ticks
          WINDOW w AS (PARTITION BY COALESCE(k,?)) ORDER BY id`;
        assert.deepEqual((await c.execute(folded, ["A"]))[0], [
          { id: 1, peers: 3 }, { id: 2, peers: 1 }, { id: 3, peers: 3 }, { id: 4, peers: 3 },
        ]);
        const sql = `SELECT id, JSON_ARRAYAGG(n) OVER w AS items, JSON_OBJECTAGG(k,n) OVER w AS obj,
          ?+ROW_NUMBER() OVER w AS seq_n FROM ticks WHERE id<=?
          WINDOW w AS (ORDER BY id*? ROWS BETWEEN ? FOLLOWING AND ? FOLLOWING) ORDER BY id`;
        assert.deepEqual((await c.execute(sql, [10,3,1,1,1]))[0], [
          { id: 1, items: [null], obj: { b: null }, seq_n: 11 },
          { id: 2, items: [5], obj: { a: 5 }, seq_n: 12 },
          { id: 3, items: null, obj: null, seq_n: 13 },
        ]);
        await assert.rejects(c.execute(sql, [10,4,1,0,0]), { errno: 3158 });
        assert.deepEqual((await c.execute(sql, [0,3,-1,0,2]))[0][2],
          { id: 3, items: [5,null,3], obj: { a: 3, b: null }, seq_n: 1 });
        assert.deepEqual((await c.query(`SELECT id, COALESCE(n-LAG(n) OVER (ORDER BY id),0) AS diff_n
          FROM ticks ORDER BY ROW_NUMBER() OVER (ORDER BY id)*-1 LIMIT 1`))[0], [{ id: 4, diff_n: 1 }]);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " prepared temporal and decimal RANGE frames", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      try {
        await c.query(`CREATE TABLE reading(id INT, t DATETIME(6), p DECIMAL(6,2));
          INSERT INTO reading VALUES(1,'2024-02-29 23:59:59.999999',0.10),
           (2,'2024-03-01 00:00:00',0.30),(3,'2024-03-01 00:00:00.000001',0.31)`);
        const sql = `SELECT id, COUNT(*) OVER (ORDER BY p RANGE ? PRECEDING) AS prices,
          COUNT(*) OVER w AS nearby, SUM(id) OVER w AS total FROM reading WHERE id>=?
          WINDOW w AS (ORDER BY t RANGE INTERVAL ? MICROSECOND PRECEDING)
          ORDER BY id LIMIT ?`;
        assert.deepEqual((await c.execute(sql, [0.20, 1, 1, 3]))[0], [
          { id: 1, prices: 1, nearby: 1, total: "1" },
          { id: 2, prices: 2, nearby: 2, total: "3" },
          { id: 3, prices: 2, nearby: 2, total: "5" },
        ]);
        await assert.rejects(c.execute(sql, [-1,1,1,3]), { errno: 1210 });
        assert.deepEqual((await c.execute(sql, [0.21,1,2,3]))[0][2],
          { id: 3, prices: 3, nearby: 3, total: "6" });
        assert.deepEqual((await c.query(`SELECT COUNT(*) OVER (ORDER BY t DESC
          RANGE INTERVAL 1 MICROSECOND PRECEDING) AS n FROM reading ORDER BY id`))[0],
          [{ n: 2 }, { n: 2 }, { n: 1 }]);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " grouped predicates and sliding statistics", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      try {
        await c.query(`CREATE TABLE scores(team INT NOT NULL,id INT NOT NULL,x INT,
          UNIQUE(team,id)); INSERT INTO scores VALUES(1,1,2),(1,2,4),(1,3,8),(2,1,5)`);
        const sql = `SELECT id,x,VAR_POP(x) OVER w AS variance_n,STDDEV_POP(x) OVER w AS deviation_n
          FROM scores WHERE team=? GROUP BY id HAVING x>=?
          WINDOW w AS (ORDER BY id ROWS ? PRECEDING) ORDER BY id`;
        assert.deepEqual((await c.execute(sql,[1,2,1]))[0], [
          { id: 1, x: 2, variance_n: 0, deviation_n: 0 },
          { id: 2, x: 4, variance_n: 1, deviation_n: 1 },
          { id: 3, x: 8, variance_n: 4, deviation_n: 2 },
        ]);
        assert.deepEqual((await c.execute(sql,[2,0,2]))[0],
          [{ id: 1, x: 5, variance_n: 0, deviation_n: 0 }]);
        await assert.rejects(c.query("SELECT x,COUNT(*) FROM scores GROUP BY id"), { errno: 1055 });
        await assert.rejects(c.query("SELECT team,SUM(x) FROM scores"), { errno: 1140 });
        assert.deepEqual((await c.query("SELECT team,SUM(x) AS total FROM scores WHERE team=1"))[0],
          [{ team: 1, total: "14" }]);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " nested rows and correlated subquery pairs", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      try {
        await c.query(`CREATE TABLE triples(id INT PRIMARY KEY,a INT,b INT);
          INSERT INTO triples VALUES (1,1,2),(2,1,NULL),(3,3,4);
          CREATE TABLE refs(id INT,a INT,b INT);
          INSERT INTO refs VALUES (1,1,2),(2,1,NULL),(3,2,4)`);
        const sql = `SELECT t.id, (t.id,(t.a,t.b)) IN ((?,(?,?)),(3,(3,4))) AS hit,
          (SELECT t.a+?,t.b)=(SELECT a+?,b FROM refs WHERE id=t.id) AS same_n
          FROM triples t ORDER BY t.id`;
        assert.deepEqual((await c.execute(sql,[1,1,2,3,3]))[0], [
          { id: 1, hit: 1, same_n: 1 }, { id: 2, hit: 0, same_n: null }, { id: 3, hit: 1, same_n: 0 },
        ]);
        await assert.rejects(c.query("SELECT ((1,2),3)=(1,(2,3))"), { errno: 1241 });
        await assert.rejects(c.query(`UPDATE triples AS t SET b=10 WHERE
          (SELECT t.a,t.b)=(SELECT a,b FROM refs WHERE id<=t.id)`), { errno: 1242 });
        assert.deepEqual((await c.query("SELECT b FROM triples WHERE id=1"))[0], [{ b: 2 }]);
        assert.deepEqual((await c.execute(sql,[2,1,2,1,2]))[0][1], { id: 2, hit: null, same_n: 0 });
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " grouped joins and outer dependency direction", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      try {
        await c.query(`CREATE TABLE teams(team INT PRIMARY KEY, name VARCHAR(10));
          CREATE TABLE visits(team INT, score INT);
          INSERT INTO teams VALUES(1,'red'),(2,'green');
          INSERT INTO visits VALUES(1,3),(1,4),(2,5),(9,1),(10,2)`);
        const sql = `SELECT v.team,t.name,SUM(v.score) AS total
          FROM visits v LEFT JOIN teams t USING(team) WHERE v.score>=?
          GROUP BY v.team ORDER BY v.team`;
        assert.deepEqual((await c.execute(sql,[0]))[0], [
          { team: 1, name: "red", total: "7" }, { team: 2, name: "green", total: "5" },
          { team: 9, name: null, total: "1" }, { team: 10, name: null, total: "2" },
        ]);
        await assert.rejects(c.query(`SELECT v.team FROM visits v LEFT JOIN teams t USING(team)
          GROUP BY t.team`), { errno: 1055 });
        assert.deepEqual((await c.execute(sql,[5]))[0], [{ team: 2, name: "green", total: "5" }]);
        assert.deepEqual((await c.query(`SELECT v.team,COUNT(*) AS n FROM visits v JOIN teams t
          ON v.team=t.team GROUP BY v.team HAVING t.team=1 AND t.name='red'`))[0],
          [{ team: 1, n: 2 }]);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " compound interval arithmetic and window bounds", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      try {
        await c.query(`CREATE TABLE clocks(id INT,d DATETIME(6));
          INSERT INTO clocks VALUES(1,'2024-02-29 23:00:00'),
            (2,'2024-03-01 00:00:00'),(3,'2024-03-01 00:00:00.000001')`);
        const sql = `SELECT id,COUNT(*) OVER w AS n FROM clocks WHERE id<=?
          WINDOW w AS (ORDER BY d RANGE BETWEEN INTERVAL ? HOUR_MINUTE PRECEDING
            AND INTERVAL ? SECOND_MICROSECOND FOLLOWING) ORDER BY id`;
        assert.deepEqual((await c.execute(sql,[3,"1:00","0.000001"]))[0], [
          { id: 1, n: 1 }, { id: 2, n: 3 }, { id: 3, n: 2 },
        ]);
        await assert.rejects(c.execute(sql,[3,"-1:00","0.000001"]),{ errno: 3586 });
        assert.deepEqual((await c.execute(sql,[2,"0:59","0.000001"]))[0],
          [{ id: 1, n: 1 }, { id: 2, n: 1 }]);
        const arithmetic = `SELECT DATE_ADD(?,INTERVAL ? YEAR_MONTH) AS calendar_n,
          INTERVAL ? MINUTE_SECOND + ? AS shifted`;
        assert.deepEqual((await c.execute(arithmetic,["2024-01-31","0-1","1:30","2024-02-29 23:59:00"]))[0],
          [{ calendar_n: "2024-02-29", shifted: "2024-03-01 00:00:30" }]);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " empty lateral projection retains derived column labels", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      try {
        await c.query("CREATE TABLE teams(id INT); CREATE TABLE events(seq INT,n INT); INSERT INTO events VALUES(1,5)");
        const sql = `SELECT r.x,r.k FROM teams t LEFT JOIN LATERAL
          (SELECT a.* FROM (SELECT n+? AS x,seq AS k FROM events) a WHERE a.k=t.id) r ON r.x>?`;
        const [empty, fields] = await c.execute(sql, [2, 1]);
        assert.deepEqual(empty, []);
        assert.deepEqual(fields.map(f => f.name), ["x", "k"]);
        await c.query("INSERT INTO teams VALUES(1)");
        assert.deepEqual((await c.execute(sql,[3,1]))[0], [{ x: 8, k: 1 }]);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " nested row subqueries retain shape across prepared executions", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      try {
        await c.query("CREATE TABLE pairs(id INT,a INT,b INT); INSERT INTO pairs VALUES(1,1,2),(2,1,NULL)");
        const sql = `SELECT e.id, ROW(?,(SELECT e.a,e.b)) <=>
          ROW(?,(SELECT a,b FROM pairs WHERE id<=e.id AND id>=?)) AS matched
          FROM pairs e ORDER BY e.id`;
        await assert.rejects(c.execute(sql,[1,1,1]), { errno: 1242, sqlState: "21000" });
        assert.deepEqual((await c.execute(sql,[1,1,2]))[0], [{id:1,matched:0},{id:2,matched:1}]);
        assert.deepEqual((await c.execute(sql,[1,2,2]))[0], [{id:1,matched:0},{id:2,matched:0}]);
        await assert.rejects(c.query("SELECT ((SELECT 1,2),3)=(1,(2,3)) AS bad"),
          { errno: 1241, sqlState: "21000" });
        assert.deepEqual((await c.query("SELECT ((SELECT 1,2),3) IN (((1,2),3),((2,3),4)) AS ok_n"))[0],
          [{ok_n:1}]);
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " empty lateral CTEs and views preserve wire labels", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      try {
        await c.query(`CREATE TABLE parent_rows(id INT);
          CREATE TABLE child_rows(k INT,v INT);
          INSERT INTO child_rows VALUES(1,40);
          CREATE VIEW child_v AS SELECT k,v FROM child_rows`);
        for (const [body,errno,sqlState] of [
          ["WITH c AS (SELECT 1),c AS (SELECT 2) SELECT * FROM c",1066,"42000"],
          ["WITH c(x,x) AS (SELECT 1,2) SELECT * FROM c",1060,"42S21"],
          ["WITH c(x) AS (SELECT 1,2) SELECT * FROM c",1353,"HY000"],
        ]) {
          await assert.rejects(c.query(body), {errno,sqlState});
          await assert.rejects(c.query(`SELECT r.* FROM parent_rows p CROSS JOIN LATERAL (${body}) r`),
            {errno,sqlState});
        }
        assert.deepEqual((await c.execute("WITH c(x,y) AS (SELECT ? AS a,? AS a) SELECT * FROM c",
          [1,2]))[0], [{x:1,y:2}]);
        const sql = `SELECT r.* FROM parent_rows p LEFT JOIN LATERAL
          (WITH chosen(id,score) AS (SELECT k,v+? FROM child_v),
           copied AS (SELECT * FROM chosen)
           SELECT a.* FROM copied a WHERE a.id=p.id) r ON r.score>?`;
        for (const populated of [false, true]) {
          if (populated) await c.query("INSERT INTO parent_rows VALUES(1)");
          for (const method of ["query", "execute"]) {
            const [rows, fields] = await c[method](sql,[2,41]);
            assert.deepEqual(fields.map(f => f.name), ["id","score"]);
            assert.deepEqual(rows, populated ? [{id:1,score:42}] : []);
            const [viewRows, viewFields] = await c[method](
              "SELECT r.* FROM parent_rows p CROSS JOIN LATERAL (SELECT * FROM child_v) r");
            assert.deepEqual(viewFields.map(f => f.name), ["k","v"]);
            assert.deepEqual(viewRows, populated ? [{k:1,v:40}] : []);
          }
        }
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " empty and NULL projections preserve declared numeric wire types", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true, dateStrings: true });
      try {
        await c.query(`CREATE TABLE readings(a TINYINT,b SMALLINT,c MEDIUMINT,d INT,
          e DOUBLE,f DECIMAL(6,2),g VARCHAR(10),h DATE)`);
        const sql = "SELECT r.*,r.d AS other FROM readings r WHERE ?=1 ORDER BY d";
        const expected = [];
        for (const row of [null, Array(8).fill(null),
          [-128,-32768,-8388608,-2147483648,1.5,"-12.75","first","2024-02-29"],
          [127,32767,8388607,2147483647,2.25,"0.25","last","2025-01-01"]]) {
          if (row) {
            await c.query("INSERT INTO readings VALUES(?,?,?,?,?,?,?,?)",row);
            const [a,b,cValue,d,e,f,g,h] = row;
            expected.push({a,b,c:cValue,d,e,f,g,h,other:d});
          }
          for (const method of ["query","execute"]) {
            for (const flag of [0,1]) {
              const [data, fields] = await c[method](sql,[flag]);
              assert.deepEqual(fields.map(f => f.columnType), [1,2,9,3,5,246,253,10,3]);
              assert.deepEqual(fields.map(f => f.name), ["a","b","c","d","e","f","g","h","other"]);
              assert.deepEqual(data, flag ? expected : []);
            }
          }
        }
      } finally {
        await c.end();
      }
    }, { version, executable: process.env.MYLITEDB_TEST_BINARY }));

  test(version + " empty lateral name validation and connection recovery", () =>
    withServer(async (s) => {
      const c = await s.connect({multipleStatements:true});
      try {
        await c.query("CREATE TABLE parents(id INT); CREATE TABLE facts(k INT); INSERT INTO facts VALUES(1)");
        for (const populated of [false,true]) {
          if (populated) await c.query("INSERT INTO parents VALUES(1)");
          for (const method of ["query","execute"]) {
            for (const body of ["SELECT p.bad AS x","SELECT f.bad AS x FROM facts f",
              "SELECT k AS x FROM facts WHERE k=p.bad", "SELECT p.id AS x FROM facts p"]) {
              await assert.rejects(c[method](`SELECT r.x FROM parents p CROSS JOIN LATERAL (${body}) r`),
                {errno:1054,sqlState:"42S22"});
            }
            const [rows] = await c[method](`SELECT r.x FROM parents p CROSS JOIN LATERAL
              (SELECT f.k+? AS x FROM facts f WHERE f.k=p.id) r`,[1]);
            assert.deepEqual(rows,populated ? [{x:2}] : []);
          }
        }
      } finally {
        await c.end();
      }
    }, {version,executable: process.env.MYLITEDB_TEST_BINARY}));
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " unsigned widths, BIGINT endpoints and decimal scale survive prepare and execution", () =>
    withServer(async (s) => {
      const c = await s.connect({ supportBigNumbers: true, bigNumberStrings: true });
      try {
        await c.query(`CREATE TABLE widths(t TINYINT UNSIGNED,s SMALLINT UNSIGNED,
          m MEDIUMINT UNSIGNED,i INT UNSIGNED,b BIGINT,u BIGINT UNSIGNED,
          price DECIMAL(20,6),whole DECIMAL(8))`);
        const sql = "SELECT w.*,w.u AS again FROM widths w WHERE ?=1 ORDER BY t";
        const spec = [
          ["t",1,32,3,0],["s",2,32,5,0],["m",9,32,8,0],["i",3,32,10,0],
          ["b",8,0,20,0],["u",8,32,20,0],["price",246,0,22,6],["whole",246,0,9,0],
          ["again",8,32,20,0],
        ];
        const describe = fields => fields.map(f => [f.name,f.columnType,f.flags & 32,f.columnLength,f.decimals]);
        const stmt = await c.prepare(sql);
        try {
          assert.deepEqual(describe(stmt.statement.columns),spec);
          const expected = [];
          const cases = [
            null, Array(8).fill(null),
            [0,0,0,0,"-9223372036854775808","0","-123.000001","-23"],
            [1,1,1,1,"-9007199254740993","9007199254740993","0.000000","0"],
            [2,2,2,2,"9007199254740993","9223372036854775808","0.250000","1"],
            [255,65535,16777215,4294967295,"9223372036854775807","18446744073709551615","99999999999999.999999","99999999"],
          ];
          for (const row of cases) {
            if (row) {
              await c.query("INSERT INTO widths VALUES(?,?,?,?,?,?,?,?)",row);
              const [t,s,m,i,b,u,price,whole] = row;
              expected.push({t,s,m,i,b,u,price,whole,again:u});
            }
            for (const flag of [0,1]) {
              for (const [rows, fields] of [await c.query(sql,[flag]),await stmt.execute([flag])]) {
                assert.deepEqual(describe(fields),spec);
                assert.deepEqual(rows,flag ? expected : []);
              }
            }
          }
          for (const bad of ["-1","18446744073709551616"]) {
            await assert.rejects(c.execute("INSERT INTO widths(u) VALUES(?)",[bad]),{errno:1264,sqlState:"22003"});
          }
          assert.deepEqual((await stmt.execute([1]))[0],expected);
        } finally {
          await stmt.close();
        }
      } finally {
        await c.end();
      }
    }, {version, executable:process.env.MYLITEDB_TEST_BINARY}));
}

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version + " joined numeric metadata survives null extension, CTEs and derived aliases", () =>
    withServer(async (s) => {
      const c = await s.connect({multipleStatements:true,supportBigNumbers:true,bigNumberStrings:true});
      try {
        await c.query(`CREATE TABLE l(v FLOAT,id INT UNSIGNED);
          CREATE TABLE r(p DECIMAL(8,3),id INT UNSIGNED,u BIGINT UNSIGNED);
          CREATE VIEW details AS SELECT id,p,u FROM r`);
        const queries = [
          "SELECT * FROM l LEFT JOIN r USING(id) ORDER BY id",
          "SELECT l.id,v,d.* FROM l LEFT JOIN (SELECT p,u FROM details) d(p,u) ON l.id=1 ORDER BY l.id",
          "WITH a(k,cost,n) AS (SELECT * FROM details),b AS (SELECT * FROM a) SELECT l.id,v,cost AS p,n AS u FROM l LEFT JOIN b ON b.k=l.id ORDER BY l.id",
          "SELECT l.id,v,d.* FROM l LEFT JOIN LATERAL (SELECT p,u FROM r WHERE r.id=l.id) d ON TRUE ORDER BY l.id",
        ];
        const fields = [["id",3,32,10,0],["v",4,0,12,31],["p",246,0,10,3],["u",8,32,20,0]];
        const describe = list => list.map(f=>[f.name,f.columnType,f.flags&32,f.columnLength,f.decimals]);
        const stmts = [];
        for (const sql of queries) {
          const stmt = await c.prepare(sql);
          assert.deepEqual(describe(stmt.statement.columns),fields);
          stmts.push(stmt);
        }
        const expected = [];
        for (const step of [0,1,2]) {
          if (step===1) {
            await c.query("INSERT INTO l VALUES(16777217,1),(-1.25,2)");
            expected.push({id:1,v:16777216,p:null,u:null},{id:2,v:-1.25,p:null,u:null});
          } else if (step===2) {
            await c.query("INSERT INTO r VALUES(42.125,1,18446744073709551615)");
            Object.assign(expected[0],{p:"42.125",u:"18446744073709551615"});
          }
          for (const [i,sql] of queries.entries()) {
            for (const [rows,defs] of [await c.query(sql),await stmts[i].execute([])]) {
              assert.deepEqual(describe(defs),fields,sql);
              assert.deepEqual(rows,expected,sql);
            }
          }
        }
        for (const stmt of stmts) await stmt.close();
      } finally {
        await c.end();
      }
    }, {version,executable:process.env.MYLITEDB_TEST_BINARY}));

  test(version + " FLOAT precision and binary row alignment", () =>
    withServer(async (s) => {
      const c = await s.connect();
      try {
        await c.query("CREATE TABLE samples(id INT,f FLOAT,g FLOAT(24),h FLOAT(25),j FLOAT(53),marker SMALLINT)");
        const sql = "SELECT * FROM samples ORDER BY id";
        const values = [16777217,16777219,-16777217,0.125,0.1,null];
        for (const [id,n] of values.entries()) {
          await c.execute("INSERT INTO samples VALUES(?,?,?,?,?,?)",[id,n,n,n,n,-321]);
        }
        for (const method of ["query","execute"]) {
          const [rows,fields] = await c[method](sql);
          assert.deepEqual(fields.map(f=>f.columnType),[3,4,4,5,5,2]);
          assert.deepEqual(rows,values.map((n,id)=>{
            const rounded = n===null ? null : method==="query" && n===0.1 ? 0.1 : Math.fround(n);
            return {id,f:rounded,g:rounded,h:n,j:n,marker:-321};
          }));
        }
      } finally {
        await c.end();
      }
    }, {version,executable:process.env.MYLITEDB_TEST_BINARY}));
}

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version + " set metadata stays stable across empty, NULL and populated branches", () =>
    withServer(async (s) => {
      const c = await s.connect({multipleStatements:true});
      try {
        await c.query(`CREATE TABLE ints_n(id INT,v INT);
          CREATE TABLE prices_n(id INT,v DECIMAL(8,2));
          INSERT INTO ints_n VALUES(1,NULL),(2,7);
          INSERT INTO prices_n VALUES(1,NULL),(2,7.00)`);
        const describe = fields => fields.map(f=>[f.name,f.columnType,f.columnLength,f.decimals]);
        for (const op of ["UNION","INTERSECT","EXCEPT"]) {
          for (const [lhs,rhs] of [["ints_n","prices_n"],["prices_n","ints_n"]]) {
            const sql = `SELECT v AS n FROM ${lhs} WHERE id<=? ${op}
              SELECT v FROM ${rhs} WHERE id<=? ORDER BY 1`;
            const stmt = await c.prepare(sql);
            try {
              const spec = [["n",246,14,2]];
              assert.deepEqual(describe(stmt.statement.columns),spec);
              for (const [i,j] of [[0,0],[2,0],[0,2],[1,1],[2,1],[2,2]]) {
                const expected = [null,"7.00"].filter((_,k) => op==="UNION" ? k<i || k<j :
                  op==="INTERSECT" ? k<i && k<j : k<i && k>=j).map(n=>({n}));
                for (const [rows,fields] of [await c.query(sql,[i,j]), await stmt.execute([i,j])]) {
                  assert.deepEqual(describe(fields),spec);
                  assert.deepEqual(rows,expected,sql);
                }
              }
            } finally {
              await stmt.close();
            }
          }
        }
        for (const method of ["query","execute"]) {
          const [rows,fields] = await c[method]("SELECT 10 AS n UNION ALL SELECT 2 UNION ALL SELECT 'a' WHERE FALSE ORDER BY 1");
          assert.deepEqual(rows,[{n:"10"},{n:"2"}]);
          assert.equal(fields[0].columnType,253);
          const [nulls,defs] = await c[method]("SELECT NULL AS v UNION SELECT NULL");
          assert.deepEqual(nulls,[{v:null}]);
          assert.equal(defs[0].columnType,6);
        }
      } finally {
        await c.end();
      }
    }, {version,executable:process.env.MYLITEDB_TEST_BINARY}));
}
