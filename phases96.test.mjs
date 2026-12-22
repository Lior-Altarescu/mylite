import assert from "node:assert/strict";
import { test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { withCluster, withServer } from "mylitedb/testing";

const executable = process.env.MYLITEDB_TEST_BINARY;

async function sync(primary, replica) {
  const [{ g }] = await primary.query("SELECT @@global.gtid_executed AS g");
  assert.deepEqual(
    await replica.query("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,5) AS ready", [g]),
    [{ ready: 0 }],
  );
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const options = { version, executable };
  test(version + " prepared recursive windows and cursor batches", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      try {
        const [rows] = await c.execute(
          `WITH RECURSIVE seq(n) AS (SELECT ? UNION ALL SELECT n+? FROM seq LIMIT ?)
           SELECT n, LAG(n,?,?) OVER w AS prev, SUM(n) OVER w AS total
           FROM seq WINDOW w AS (ORDER BY n ROWS BETWEEN 1 PRECEDING AND CURRENT ROW)
           ORDER BY n`,
          [1, 2, 3, 2, -1],
        );
        assert.deepEqual(rows, [
          { n: 1, prev: -1, total: "1" },
          { n: 3, prev: -1, total: "4" },
          { n: 5, prev: 1, total: "8" },
        ]);
        const [results] = await c.query(`
          CREATE TABLE queue(n INT);
          INSERT INTO queue VALUES(5),(6);
          CREATE PROCEDURE sum_queue(OUT total INT) BEGIN
            DECLARE done INT DEFAULT 0;
            DECLARE v INT;
            DECLARE cur CURSOR FOR SELECT n FROM queue;
            DECLARE CONTINUE HANDLER FOR NOT FOUND SET done=1;
            SET total=0;
            OPEN cur;
            scan_rows: LOOP
              FETCH FROM cur INTO v;
              IF done=1 THEN LEAVE scan_rows; END IF;
              SET total=total+v;
            END LOOP;
            CLOSE cur;
          END;
          CALL sum_queue(@total);
          SELECT @total AS n`);
        assert.deepEqual(results.at(-1), [{ n: 11 }]);
        const [data] = await c.execute(
          "SELECT JSON_CONTAINS_PATH(?, 'all', '$.tea[*].id') AS ok, TIME_TO_SEC(?) AS seconds",
          ['{"tea":[{"id":null}]}', "-00:01:02.125"],
        );
        assert.deepEqual(data, [{ ok: 1, seconds: "-62.125" }]);
      } finally {
        await c.end();
      }
    }, { ...options, database: "reporting" }));

  test(version + " migration and cascades remain atomic across failover", () =>
    withCluster(async (cluster) => {
      const { primary: p, replicas: [r] } = cluster;
      await p.query("CREATE TABLE parent(id INT PRIMARY KEY)");
      await p.query(`CREATE TABLE child(id INT PRIMARY KEY, pid INT, n INT, doubled INT,
        FOREIGN KEY(pid) REFERENCES parent(id) ON UPDATE CASCADE ON DELETE CASCADE)`);
      await p.query(`CREATE TRIGGER calc BEFORE INSERT ON child FOR EACH ROW
        SET NEW.n=NEW.n+1, NEW.doubled=NEW.n*2`);
      await p.query("INSERT INTO parent VALUES(1)");
      await p.query("INSERT INTO child VALUES(5,1,3,0)");
      await p.query("ALTER TABLE parent RENAME COLUMN id TO pk");
      await p.query("RENAME TABLE parent TO roots");
      await p.query("BEGIN");
      await p.query("UPDATE roots SET pk=2 WHERE pk=1");
      await p.query("SAVEPOINT keep");
      await p.query("DELETE FROM roots");
      await p.query("ROLLBACK TO SAVEPOINT keep");
      assert.deepEqual(await r.query("SELECT pid FROM child"), [{ pid: 1 }]);
      await p.query("COMMIT");
      await cluster.waitForReplication();
      await cluster.promote(0);
      assert.deepEqual(await r.query("SELECT pid,doubled FROM child"), [{ pid: 2, doubled: 8 }]);
      await r.query("INSERT INTO child VALUES(6,2,7,0)");
      assert.deepEqual(await p.query("SELECT doubled FROM child WHERE id=6"), [{ doubled: 16 }]);
      await r.query("DELETE FROM roots");
      await cluster.waitForReplication();
      assert.deepEqual(await p.query("SELECT * FROM child"), []);
      await assert.rejects(p.query("INSERT INTO roots VALUES(3)"), { errno: 1290 });
    }, options));

  test(version + " a reset log requires reseeding before promotion", () =>
    withCluster(async (cluster) => {
      const { primary: p, replicas: [r] } = cluster;
      await p.query("CREATE TABLE events(id INT PRIMARY KEY)");
      await cluster.waitForReplication();
      await r.stopReplication();
      await p.query("RESET BINARY LOGS AND GTIDS");
      await p.query("INSERT INTO events VALUES(1)");
      await assert.rejects(cluster.promote(0), /stale|divergent/);
      await r.startReplication();
      await assert.rejects(cluster.waitForReplication(), /diverged/);
      assert.deepEqual(await r.query("SELECT * FROM events"), []);
      await r.crash();
      await cluster.reseed(0);
      await r.restart();
      await cluster.waitForReplication();
      await cluster.promote(0);
      await r.query("INSERT INTO events VALUES(2)");
      await cluster.waitForReplication();
      assert.deepEqual(await p.query("SELECT id FROM events ORDER BY id"), [{ id: 1 }, { id: 2 }]);
    }, options));

  test(version + " independent replicas reject reused GTIDs after log reset", () =>
    withServer((p) => withServer(async (r) => {
      await p.query("CREATE TABLE events(id INT PRIMARY KEY)");
      await r.query(
        "CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1',SOURCE_PORT=?,SOURCE_AUTO_POSITION=1",
        [p.port],
      );
      await r.startReplication();
      await sync(p, r);
      await r.stopReplication();
      await p.query("RESET BINARY LOGS AND GTIDS");
      await p.query("INSERT INTO events VALUES(2)");
      await r.startReplication();
      for (let i = 0; i < 200; i++) {
        const [status] = await r.query("SHOW REPLICA STATUS");
        if (status.Last_Errno) {
          assert.equal(status.Last_Errno, 1236);
          assert.match(status.Last_Error, /diverged/);
          assert.equal(status.Replica_SQL_Running, "No");
          assert.deepEqual(await r.query("SELECT * FROM events"), []);
          return;
        }
        await sleep(20);
      }
      assert.fail("Receiver did not report the incompatible history");
    }, options), options));

  test(version + " fresh process follows the new log and receives trigger definitions", () =>
    withServer(async (p) => {
      await p.query("CREATE TABLE jobs(id INT PRIMARY KEY,n INT, doubled INT)");
      await p.query("RESET BINARY LOGS AND GTIDS");
      await p.query("CREATE TRIGGER calc BEFORE INSERT ON jobs FOR EACH ROW SET NEW.n=NEW.n+1, NEW.doubled=NEW.n*2");
      await p.query("INSERT INTO jobs VALUES(1,4,0)");
      await withServer(async (r) => {
        await r.query(
          "CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1',SOURCE_PORT=?,SOURCE_AUTO_POSITION=1",
          [p.port],
        );
        await r.startReplication();
        await sync(p, r);
        await p.query("INSERT INTO jobs VALUES(2,5,0)");
        await sync(p, r);
        await r.stopReplication();
        await r.query("RESET REPLICA ALL");
        await r.query("INSERT INTO jobs VALUES(3,6,0)");
        assert.deepEqual(await r.query("SELECT doubled FROM jobs ORDER BY id"), [
          { doubled: 10 }, { doubled: 12 }, { doubled: 14 },
        ]);
        assert.deepEqual(await p.query("SELECT id FROM jobs ORDER BY id"), [{ id: 1 }, { id: 2 }]);
      }, options);
    }, options));
}
