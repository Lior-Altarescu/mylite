// Exercise lock queues with independent clients and compare observed values and errors.
import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";
import { resolve } from "node:path";
import { MyLiteDBServer } from "mylitedb/server";
const local = process.argv[2] === "--local";
const { default: mysql } = await import(local ? "mysql2/promise" : resolve(process.argv[3]));
async function run(options) {
  const a = await mysql.createConnection(options),
    b = await mysql.createConnection(options);
  const out = [];
  try {
    await a.query("CREATE DATABASE contention");
    await a.query("USE contention");
    await b.query("USE contention");
    await a.query("CREATE TABLE inventory(id INT PRIMARY KEY,n INT)");
    await a.query("INSERT INTO inventory VALUES(1,1),(2,2)");
    const view = async () =>
      out.push(
        (await b.query("SELECT n FROM inventory ORDER BY id"))[0].map(
          (r) => r.n,
        ),
      );
    await b.beginTransaction();
    await a.query("UPDATE inventory SET n=5 WHERE id=1");
    await view();
    await a.beginTransaction();
    await a.query("UPDATE inventory SET n=n+1");
    const pending = b.query("UPDATE inventory SET n=n+1 WHERE id=1");
    await sleep(60);
    await a.commit();
    await pending;
    await view();
    out.push(
      (await b.query("SELECT n FROM inventory WHERE id=2 FOR UPDATE"))[0][0].n,
    );
    await view();
    await b.commit();
    await view();
    await b.query("SET SESSION innodb_lock_wait_timeout=1");
    await a.beginTransaction();
    await a.query("SELECT * FROM inventory WHERE id=1 FOR UPDATE");
    await b.beginTransaction();
    await b.query("UPDATE inventory SET n=9 WHERE id=2");
    const start = performance.now();
    await assert.rejects(
      b.query("UPDATE inventory SET n=11 WHERE id=1"),
      (e) => {
        out.push([e.errno, e.sqlState]);
        return e.errno === 1205;
      },
    );
    assert.ok(performance.now() - start >= 750);
    await b.commit();
    await a.rollback();
    await view();
    await b.query("SET SESSION lock_wait_timeout=1");
    await a.beginTransaction();
    await a.query("SELECT * FROM inventory");
    await assert.rejects(
      b.query("ALTER TABLE inventory ADD COLUMN memo VARCHAR(16)"),
      (e) => {
        out.push([e.errno, e.sqlState]);
        return e.errno === 1205;
      },
    );
    await a.rollback();
    await b.query("ALTER TABLE inventory ADD COLUMN memo VARCHAR(16)");
    out.push((await a.query("SELECT id,memo FROM inventory ORDER BY id"))[0]);
    const [[{ id }]] = await b.query("SELECT CONNECTION_ID() AS id");
    const sleeping = b.query("SELECT SLEEP(3) AS interrupted");
    await sleep(100);
    await a.query("KILL QUERY " + id);
    out.push((await sleeping)[0][0].interrupted);
    await a.beginTransaction();
    await a.query("SELECT * FROM inventory");
    const blocked = assert.rejects(
      b.query("ALTER TABLE inventory ADD COLUMN cancelled INT"),
      (e) => {
        out.push([e.errno, e.sqlState]);
        return e.errno === 1317;
      },
    );
    await sleep(100);
    await a.query("KILL QUERY " + id);
    await blocked;
    await a.rollback();
    out.push((await b.query("SELECT COUNT(*) AS n FROM inventory"))[0][0].n);
    return out;
  } finally {
    await Promise.allSettled([a.rollback(), b.rollback()]);
    await a.query("DROP DATABASE IF EXISTS contention");
    await Promise.all([a.end(), b.end()]);
  }
}
await Promise.all(
  ["8.4.10", "9.7.4", "26.7.0", "26.10.0"].map(async (release) => {
    const server = await MyLiteDBServer.start({
      version: release.slice(0, release.lastIndexOf(".")),
      executable: process.argv[4],
    });
    try {
      if (local) {
        // The first read takes its snapshot after the committed update. A locking
        // read sees the committed update, and a timed out statement leaves
        // the preceding write in the transaction intact.
        const actual = await run(server.connectionOptions);
        assert.deepEqual(actual, [
          [5, 2], [7, 2], 3, [7, 2], [7, 3],
          [1205, "HY000"], [7, 9], [1205, "HY000"],
          [{ id: 1, memo: null }, { id: 2, memo: null }],
          1, [1317, "70100"], 2,
        ]);
        console.log(server.version ?? release, actual.length, "local concurrency checks passed");
        return;
      }
      const [actual, expected] = await Promise.all([
        run(server.connectionOptions),
        run({
          socketPath: resolve(process.argv[2], release + ".s"),
          user: "root",
        }),
      ]);
      assert.deepEqual(actual, expected);
      console.log(
        release,
        actual.length,
        "concurrent read, update and lock checks matched",
      );
    } finally {
      await server.stop();
    }
  }),
);
