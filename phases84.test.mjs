import { randomBytes } from "node:crypto";
import { test } from "node:test";
import assert from "node:assert/strict";
import { withServer } from "mylitedb/testing";
import { setTimeout as sleep } from "node:timers/promises";
const executable = process.env.MYLITEDB_TEST_BINARY;
async function follow(r, p, credentials = "", args = []) {
  await r.query(
    "CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1',SOURCE_PORT=?,SOURCE_AUTO_POSITION=1" +
      credentials,
    [p.port, ...args],
  );
  await r.startReplication();
}
async function catchUp(r, p) {
  const [{ g }] = await p.query("SELECT @@global.gtid_executed AS g");
  const [{ ok }] = await r.query(
    "SELECT WAIT_FOR_EXECUTED_GTID_SET(?,4) AS ok",
    [g],
  );
  if (ok !== 0)
    assert.fail(JSON.stringify(await r.query("SHOW REPLICA STATUS")));
}
for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const opts = { version, executable };
  test(version + " replication between independently started processes", () =>
    withServer(
      (p) =>
        withServer(async (r) => {
          assert.notEqual(p.pid, r.pid);
          await p.query(
            "CREATE TABLE t(id INT PRIMARY KEY, n DECIMAL(10,2), label VARCHAR(30) UNIQUE)",
          );
          await p.query("INSERT INTO t VALUES (1,1.25,'first')");
          const pass = randomBytes(16).toString("hex");
          await p.query("CREATE USER 'repl'@'%' IDENTIFIED BY ?", [pass]);
          await p.query("GRANT REPLICATION SLAVE ON *.* TO 'repl'@'%'");
          await follow(r, p, ",SOURCE_USER='repl',SOURCE_PASSWORD=?", [pass]);
          await catchUp(r, p);
          const rows = () => r.query("SELECT * FROM t ORDER BY id");
          assert.deepEqual(
            await rows(),
            await p.query("SELECT * FROM t ORDER BY id"),
          );
          assert.equal((await p.query("SHOW REPLICAS"))[0].Port, r.port);
          await p.query("BEGIN");
          await p.query("INSERT INTO t VALUES(2,2.25,'second')");
          await p.query("ROLLBACK");
          await r.stopReplication();
          await p.query("INSERT INTO t VALUES(3,3.25,'third')");
          assert.equal((await rows()).length, 1);
          await r.startReplication();
          await catchUp(r, p);
          assert.deepEqual(
            (await rows()).map((x) => x.id),
            [1, 3],
          );
          await p.crash();
          await p.restart();
          await p.query("DELETE FROM t WHERE id=1");
          await catchUp(r, p);
          assert.deepEqual(
            (await rows()).map((x) => x.id),
            [3],
          );
          await r.stopReplication();
          await r.query("RESET REPLICA ALL");
          assert.deepEqual(await r.query("SHOW REPLICA STATUS"), []);
        }, opts),
      opts,
    ),
  );
}
test("KILL QUERY interrupts running and suspended queries without closing their sessions", () =>
  withServer(
    async (s) => {
      const c = await s.connect();
      try {
        const [[{ id }]] = await c.query("SELECT CONNECTION_ID() AS id");
        const sleeping = c.query("SELECT SLEEP(5) AS n");
        await sleep(120);
        await s.query("KILL QUERY " + id);
        assert.equal((await sleeping)[0][0].n, 1);
        await c.query("SET SESSION max_execution_time=30");
        assert.equal((await c.execute("SELECT SLEEP(?) AS n", [1]))[0][0].n, 1);
        assert.equal((await c.query("SELECT SLEEP(0) AS n"))[0][0].n, 0);
        await c.query("CREATE TABLE busy(id INT)");
        await c.query(
          "INSERT INTO busy VALUES " + Array(1800).fill("(1)").join(","),
        );
        const sql = "SELECT COUNT(*) AS n FROM busy a JOIN busy b ON a.id=b.id";
        await c.query("SET SESSION max_execution_time=1");
        await assert.rejects(c.query(sql), { errno: 3024 });
        await c.query("SET SESSION max_execution_time=0");
        const running = assert.rejects(c.query(sql), { errno: 1317 });
        await sleep(25);
        await s.query("KILL QUERY " + id);
        await running;
        assert.equal(
          (await c.query("SELECT COUNT(*) AS n FROM busy"))[0][0].n,
          1800,
        );
      } finally {
        await c.end();
      }
    },
    { executable },
  ));
import { mkdtemp, rm, writeFile, readFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
test("settings survive a fresh process, reset removes values and sessions keep independent settings", async () => {
  const dir = await mkdtemp(join(tmpdir(), "settings-"));
  const settingsFile = join(dir, "server.json");
  const opts = { settingsFile, executable };
  try {
    await withServer(async (s) => {
      await s.query("SET PERSIST_ONLY max_connections=443");
      await s.query("SET PERSIST wait_timeout=123");
      assert.equal(
        (await s.query("SELECT @@session.wait_timeout AS n"))[0].n,
        28800,
      );
      const c = await s.connect();
      try {
        assert.equal(
          (await c.query("SELECT @@session.wait_timeout AS n"))[0][0].n,
          123,
        );
        await c.query("SET SESSION wait_timeout=42");
        assert.equal(
          (await c.query("SELECT @@session.wait_timeout AS n"))[0][0].n,
          42,
        );
      } finally {
        await c.end();
      }
    }, opts);
    await withServer(async (s) => {
      assert.deepEqual(
        await s.query("SELECT @@max_connections AS n,@@wait_timeout AS w"),
        [{ n: 443, w: 123 }],
      );
      await s.query("RESET PERSIST");
    }, opts);
    await withServer(
      async (s) =>
        assert.deepEqual(
          await s.query("SELECT @@max_connections AS n,@@wait_timeout AS w"),
          [{ n: 151, w: 28800 }],
        ),
      opts,
    );
    await writeFile(settingsFile, "unrelated file");
    await assert.rejects(withServer(async () => {}, opts));
    assert.equal(await readFile(settingsFile, "utf8"), "unrelated file");
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
test("metadata lock acquisition, cancellation, release and commit", () =>
  withServer(
    async (s) => {
      await s.query("CREATE TABLE items(id INT)");
      const c = await s.connect(),
        d = await s.connect();
      try {
        await c.beginTransaction();
        await c.query("SELECT * FROM items");
        const [[{ id }]] = await d.query("SELECT CONNECTION_ID() AS id");
        const query = "ALTER TABLE items ADD COLUMN price INT";
        const pending = assert.rejects(d.query(query), { errno: 1317 });
        await sleep(100);
        const locks = await s.query(
          "SELECT LOCK_STATUS FROM performance_schema.metadata_locks WHERE OBJECT_NAME='items' ORDER BY LOCK_STATUS",
        );
        assert.deepEqual(locks, [
          { LOCK_STATUS: "GRANTED" },
          { LOCK_STATUS: "PENDING" },
        ]);
        await s.query("KILL QUERY " + id);
        await pending;
        const ddl = d.query(query);
        await sleep(50);
        await c.commit();
        await ddl;
        assert.deepEqual(await s.query("SELECT price FROM items"), []);
      } finally {
        c.destroy();
        d.destroy();
      }
    },
    { executable },
  ));
import { withClusterTestkit } from "mylitedb/testing";
for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(
    version + " reusable cluster testkit restores the topology and the fixture",
    () =>
      withClusterTestkit(
        async (kit) => {
          const {
            masterTestkit: p,
            replicaTestkit: r,
            coMasterTestkit: b,
          } = kit;
          assert.equal(kit.slaveTestkit, r);
          assert.equal(r.getContainerName(), "mysql-replica");
          const port = r.port;
          const pool = await p.createPool({ multipleStatements: true });
          await r.pause();
          await pool.query(
            "USE ddl_test;SET SESSION max_execution_time=20000;INSERT INTO t VALUES (2)",
          );
          await b.query("INSERT INTO t VALUES(3)");
          assert.deepEqual(await r.query("SELECT * FROM t"), [{ id: 1 }]);
          await kit.resetReplications();
          assert.equal((await r.query("SELECT * FROM t")).length, 3);
          await b.crash();
          await kit.reset();
          assert.equal(r.port, port);
          await assert.rejects(pool.query("SELECT 1"));
          for (const n of kit.cluster.nodes)
            assert.deepEqual(await n.query("SELECT * FROM t"), [{ id: 1 }]);
          await b.query("INSERT INTO t VALUES (8)");
          await kit.cluster.waitForReplication();
          assert.equal((await r.query("SELECT * FROM t")).length, 2);
        },
        {
          initSql: "CREATE TABLE t(id INT PRIMARY KEY);INSERT INTO t VALUES(1)",
          executable,
          version,
        },
      ),
  );
}
async function replicaError(r, errno) {
  for (let i = 0; i < 120; i++) {
    const [row] = await r.query("SHOW REPLICA STATUS");
    if (row.Last_Errno === errno) return row;
    await sleep(40);
  }
  assert.fail("Missing replication error " + errno);
}
test("independent aliases, rejected credentials and divergent writes", () =>
  withServer(
    (p) =>
      withServer(
        async (r) => {
          await p.query("CREATE TABLE a(id INT)");
          await r.query(
            "CHANGE REPLICATION SOURCE TO SOURCE_HOST='mysql-master',SOURCE_PORT=3306,SOURCE_USER='missing',SOURCE_PASSWORD=?",
            [randomBytes(12).toString("hex")],
          );
          await r.startReplication();
          assert.equal(
            (await replicaError(r, 1045)).Source_Host,
            "mysql-master",
          );
          await r.stopReplication();
          await r.query("RESET REPLICA ALL");
          await r.query(
            "CHANGE REPLICATION SOURCE TO SOURCE_HOST='mysql-master',SOURCE_PORT=3306",
          );
          await r.query("CHANGE REPLICATION SOURCE TO SOURCE_DELAY=0");
          await r.startReplication();
          await catchUp(r, p);
          await r.stopReplication();
          await r.query("INSERT INTO a VALUES(7)");
          await p.query("INSERT INTO a VALUES(8)");
          await r.startReplication();
          const row = await replicaError(r, 1236);
          assert.equal(row.Source_Port, 3306);
          assert.match(row.Last_Error, /diverged/);
          assert.deepEqual(await r.query("SELECT * FROM a"), [{ id: 7 }]);
        },
        { name: "mysql-replica", executable },
      ),
    { name: "mysql-master", executable },
  ));
test("max_user_connections releases the slot at disconnect", () =>
  withServer(
    async (s) => {
      const password = randomBytes(12).toString("hex");
      await s.query("CREATE USER 'reader'@'%' IDENTIFIED BY ?", [password]);
      await s.query("GRANT SELECT ON ddl_test.* TO 'reader'@'%'");
      await s.query("SET GLOBAL max_user_connections=1");
      const open = () => s.connect({ user: "reader", password });
      const c = await open();
      try {
        await assert.rejects(open(), { errno: 1203 });
      } finally {
        await c.end();
      }
      await sleep(50);
      await (await open()).end();
    },
    { executable },
  ));
