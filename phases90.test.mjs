import assert from "node:assert/strict";
import { test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { withServer, withCluster } from "mylitedb/testing";

const executable = process.env.MYLITEDB_TEST_BINARY;
async function until(check) {
  for (let i = 0; i < 200; i++) {
    if (await check()) return;
    await sleep(20);
  }
  assert.fail("Expected state did not arrive within four seconds");
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const opts = { version, executable };
  const fixture = (name, run) =>
    test(version + " " + name, { timeout: 15000 }, () => withServer(run, opts));

  fixture("85 binary parameters, duplicate labels and pooled reset", async (s) => {
    const pool = await s.createPool({
      connectionLimit: 1, resetOnRelease: true, rowsAsArray: true,
    });
    try {
      const c = await pool.getConnection();
      const id = c.threadId;
      try {
        const sql = "SELECT ? AS x, ? AS x";
        for (const pair of [[1, null], ["a';?", "ß中"], [null, 2.25]]) {
          assert.deepEqual((await c.execute(sql, pair))[0], [pair]);
        }
        assert.deepEqual((await c.query("SELECT 1 AS x, 2 AS x"))[0], [[1, 2]]);
        await assert.rejects(c.execute(sql, []), { errno: 1210 });
        await assert.rejects(c.execute(sql, [Infinity, 1]), { errno: 1210 });
        assert.deepEqual((await c.execute("SELECT 2.25 AS d, ? AS n", [2.25]))[0], [
          ["2.25", 2.25],
        ]);
        assert.deepEqual((await c.execute(sql, [3, 4]))[0], [[3, 4]]);
        const values = [null, 1, 2, null, 4, 5, 6, 7, null, "last"];
        const many = values.map((_, i) => "? AS c" + i).join(",");
        assert.deepEqual((await c.execute("SELECT " + many, values))[0], [values]);
        const handle = await c.prepare("SELECT ? AS original");
        assert.deepEqual((await handle.execute([7]))[0], [[7]]);
        await c.reset();
        await assert.rejects(handle.execute([8]), { errno: 1243 });
        await handle.close();
        await c.query("SET @tenant=9");
        await c.query("CREATE TABLE jobs(id INT PRIMARY KEY)");
        await c.beginTransaction();
        await c.execute("INSERT INTO jobs VALUES(?)", [1]);
      } finally {
        c.release();
      }
      const next = await pool.getConnection();
      try {
        assert.equal(next.threadId, id);
        assert.deepEqual((await next.query("SELECT @tenant"))[0], [[null]]);
        assert.deepEqual((await next.query("SELECT * FROM jobs"))[0], []);
        await next.execute("INSERT INTO jobs VALUES(?)", [2]);
      } finally {
        next.release();
      }
    } finally {
      await pool.end();
    }
  });

  fixture("86 one-shot isolation, timeout and deadlock rollback", async (s) => {
    const a = await s.connect(), b = await s.connect();
    try {
      await a.query("CREATE TABLE stock(id INT PRIMARY KEY,n INT)");
      await a.query("INSERT INTO stock VALUES(1,0),(2,0)");
      const read = async () => (await a.execute("SELECT n FROM stock WHERE id=?", [1]))[0][0].n;
      await a.query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED");
      await a.beginTransaction();
      assert.equal(await read(), 0);
      await b.query("UPDATE stock SET n=1 WHERE id=1");
      assert.equal(await read(), 1);
      await a.commit();
      await a.beginTransaction();
      assert.equal(await read(), 1);
      await b.query("UPDATE stock SET n=2 WHERE id=1");
      assert.equal(await read(), 1);
      await a.rollback();
      await b.query("SET SESSION innodb_lock_wait_timeout=1");
      await a.beginTransaction();
      await b.beginTransaction();
      const update = (c, id) => c.execute("UPDATE stock SET n=n+1 WHERE id=?", [id]);
      await update(a, 1);
      await update(b, 2);
      await assert.rejects(update(b, 1), { errno: 1205, sqlState: "HY000" });
      await b.commit();
      await b.beginTransaction();
      await update(b, 2);
      const results = await Promise.allSettled([update(a, 2), update(b, 1)]);
      const failed = results.filter((r) => r.status === "rejected");
      assert.equal(failed.length, 1);
      assert.equal(failed[0].reason.errno, 1213);
      assert.equal(failed[0].reason.sqlState, "40001");
      await a.commit();
      await b.commit();
      assert.deepEqual((await a.query("SELECT n FROM stock ORDER BY id"))[0], [{ n: 3 }, { n: 2 }]);
    } finally {
      await Promise.all([a.end(), b.end()]);
    }
  });

  fixture("87 cached SELECT across schema migrations and view commits", async (s) => {
    const c = await s.connect();
    try {
      await c.query("CREATE TABLE items(id INT PRIMARY KEY, label VARCHAR(20))");
      await c.beginTransaction();
      await c.execute("INSERT INTO items VALUES(?,?)", [1, "tea"]);
      await c.query("CREATE VIEW item_ids AS SELECT id FROM items");
      await c.rollback();
      assert.deepEqual(await s.query("SELECT * FROM item_ids"), [{ id: 1 }]);
      const read = async () => (await c.execute("SELECT * FROM items WHERE id=?", [1]))[0];
      assert.deepEqual(await read(), [{ id: 1, label: "tea" }]);
      await s.query("ALTER TABLE items ADD COLUMN qty INT DEFAULT 7");
      await s.query("ALTER TABLE items RENAME COLUMN label TO title");
      assert.deepEqual(await read(), [{ id: 1, title: "tea", qty: 7 }]);
      await s.query("ALTER TABLE items DROP COLUMN qty");
      assert.deepEqual(await read(), [{ id: 1, title: "tea" }]);
    } finally {
      await c.end();
    }
  });

  async function recovery(p, r) {
    const status = async () => (await r.query("SHOW REPLICA STATUS"))[0];
    const sync = async () => {
      const [{ g }] = await p.query("SELECT @@global.gtid_executed AS g");
      assert.deepEqual(await r.query("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,4) AS n", [g]), [{ n: 0 }]);
    };
    await p.query("CREATE TABLE events(id INT PRIMARY KEY)");
    await p.query("INSERT INTO events VALUES(1)");
    await sync();
    await assert.rejects(r.query("RESET REPLICA"), { errno: 3081 });
    await r.query("STOP REPLICA SQL_THREAD");
    await p.query("INSERT INTO events VALUES(2)");
    await until(async () => (await status()).Pending_Transactions > 0);
    await r.stopReplication();
    const before = await status();
    await r.query("RESET REPLICA");
    const after = await status();
    assert.equal(after.Source_Port, before.Source_Port);
    assert.equal(after.Executed_Gtid_Set, before.Executed_Gtid_Set);
    assert.equal(after.Retrieved_Gtid_Set, "");
    assert.equal(after.Replica_IO_Running, "No");
    assert.equal(after.Replica_SQL_Running, "No");
    assert.deepEqual(await r.query("SELECT * FROM events"), [{ id: 1 }]);
    await r.startReplication();
    await sync();
    assert.deepEqual(await r.query("SELECT * FROM events ORDER BY id"), [{ id: 1 }, { id: 2 }]);
    await r.stopReplication();
    await r.query("RESET REPLICA ALL");
    assert.deepEqual(await r.query("SHOW REPLICA STATUS"), []);
    await assert.rejects(r.startReplication(), { errno: 1200 });
  }
  fixture("88 relay reset and recovery across processes", (p) =>
    withServer(async (r) => {
      await r.query(
        "CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1',SOURCE_PORT=?,SOURCE_AUTO_POSITION=1",
        [p.port],
      );
      await r.startReplication();
      await recovery(p, r);
    }, opts));
  test(version + " 88 cluster relay reset and recovery", { timeout: 15000 }, () =>
    withCluster(({ primary, replicas }) => recovery(primary, replicas[0]), opts));

  fixture("89 reset keeps schema, releases locks and refreshes permissions", async (s) => {
    await s.query("CREATE DATABASE shop");
    await s.query("CREATE TABLE shop.docs(id INT PRIMARY KEY)");
    await s.query("CREATE USER 'reader'@'%' IDENTIFIED BY 'local-fixture'");
    await s.query("GRANT SELECT ON shop.* TO 'reader'@'%'");
    const options = { user: "reader", database: "shop", password: "local-fixture" };
    await assert.rejects(s.connect({ ...options, password: "wrong" }), { errno: 1045 });
    const c = await s.connect(options);
    try {
      const read = () => c.execute("SELECT * FROM docs WHERE id=?", [1]);
      await c.beginTransaction();
      await read();
      await c.reset();
      await s.query("SET SESSION lock_wait_timeout=1");
      await s.query("ALTER TABLE shop.docs ADD COLUMN label VARCHAR(10)");
      assert.deepEqual((await c.query("SELECT DATABASE() AS db"))[0], [{ db: "shop" }]);
      await read();
      await assert.rejects(c.execute("INSERT INTO docs(id) VALUES(?)", [1]), { errno: 1142 });
      await s.query("REVOKE SELECT ON shop.* FROM 'reader'@'%'");
      await assert.rejects(read(), { errno: 1142 });
      await s.query("GRANT SELECT ON shop.* TO 'reader'@'%'");
      await read();
    } finally {
      await c.end();
    }
  });

  fixture("89 default roles refresh on reset without changing identity", async (s) => {
    await s.query("CREATE TABLE reports(id INT PRIMARY KEY)");
    await s.query("CREATE ROLE 'analyst'");
    await s.query("GRANT SELECT ON ddl_test.* TO 'analyst'");
    await s.query("CREATE USER 'analyst_user'@'%'");
    await s.query("GRANT 'analyst' TO 'analyst_user'@'%'");
    await s.query("SET DEFAULT ROLE ALL TO 'analyst_user'@'%'");
    const c = await s.connect({ user: "analyst_user", password: "" });
    try {
      const read = () => c.execute("SELECT * FROM reports");
      await read();
      await c.query("SET ROLE NONE");
      await assert.rejects(read(), { errno: 1142 });
      await c.reset();
      await read();
      await s.query("REVOKE 'analyst' FROM 'analyst_user'@'%'");
      await c.reset();
      await assert.rejects(read(), { errno: 1142 });
      await assert.rejects(c.query("SET GLOBAL read_only=1"), { errno: 1227 });
    } finally {
      await c.end();
    }
  });

  fixture("90 concurrent pool reuse after failures and rollback", async (s) => {
    await s.query("CREATE TABLE counters(id INT PRIMARY KEY, n INT)");
    await s.query("INSERT INTO counters VALUES(1,0),(2,0),(3,0),(4,0)");
    const pool = await s.createPool({ connectionLimit: 4, resetOnRelease: true });
    try {
      const workers = [1, 2, 3, 4].map(async (id) => {
        for (let i = 0; i < 12; i++) {
          const c = await pool.getConnection();
          try {
            const [[{ tenant }]] = await c.query("SELECT @tenant AS tenant");
            assert.equal(tenant, null);
            await c.query("SET @tenant=?", [id]);
            await c.beginTransaction();
            await c.execute("UPDATE counters SET n=n+1 WHERE id=?", [id]);
            if (i % 3 === 0) {
              await assert.rejects(
                c.execute("INSERT INTO counters VALUES(?,0)", [id]),
                { errno: 1062 },
              );
              // Release the open transaction to exercise resetOnRelease.
            } else {
              await c.commit();
            }
          } finally {
            c.release();
          }
        }
      });
      const results = await Promise.allSettled(workers);
      for (const result of results) {
        if (result.status === "rejected") throw result.reason;
      }
      assert.deepEqual(
        await s.query("SELECT id,n FROM counters ORDER BY id"),
        [1, 2, 3, 4].map((id) => ({ id, n: 8 })),
      );
    } finally {
      await pool.end();
    }
  });
}
