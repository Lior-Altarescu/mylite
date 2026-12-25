import { selectedReleases } from "./differential/releases.mjs";
import { spawn } from "node:child_process";
import { once } from "node:events";
import assert from "node:assert/strict";
import { resolve } from "node:path";
import { mkdtemp, rm } from "node:fs/promises";
import { randomUUID } from "node:crypto";
const { default: mysql } = await import(resolve(process.argv[3]));
for (const v of selectedReleases()) {
  const dir = await mkdtemp("/tmp/mylite-wire-");
  const server = spawn(
    resolve(process.argv[4]),
    [dir + "/private", v.slice(0, v.lastIndexOf("."))],
    { stdio: ["ignore", "pipe", "inherit"] },
  );
  const stopped = once(server, "exit");
  const connections = [];
  let count = 0;
  const connect = async (socketPath, database) => {
    const c = await mysql.createConnection({
      socketPath,
      user: "root",
      flags: "-IGNORE_SPACE",
      database,
      charset: "utf8mb4",
      dateStrings: true,
    });
    connections.push(c);
    return c;
  };
  const schema = "wire_" + randomUUID().replaceAll("-", "");
  let ref;
  try {
    const socket = await Promise.race([
      once(server.stdout, "data").then(([b]) => b.toString().trim()),
      stopped.then(() => {
        throw new Error("server exited");
      }),
    ]);
    const local = await connect(socket, "ddl_test");
    const real = resolve(process.argv[2], v + ".s");
    ref = await connect(real);
    await ref.query("CREATE DATABASE " + schema);
    await ref.query("USE " + schema);
    await local.ping();
    const run = async (sql, args, db = local, other = ref) => {
      const api = args ? "execute" : "query";
      const [expected] = await other[api](sql, args);
      const [actual] = await db[api](sql, args);
      if (Array.isArray(expected)) assert.deepEqual(actual, expected, sql);
      else {
        assert.equal(actual.affectedRows, expected.affectedRows, sql);
        if (sql.startsWith("INSERT"))
          assert.equal(actual.insertId, expected.insertId, sql);
      }
      count++;
    };
    await run("SELECT VERSION() AS v");
    await run("SELECT @@collation_connection AS mode");
    await run("CREATE TABLE amounts(id INT PRIMARY KEY,n INT)");
    await run("INSERT INTO amounts VALUES(1,10)");
    await run(
      "INSERT INTO amounts VALUES(?,?) AS incoming ON DUPLICATE KEY UPDATE n=incoming.n",
      [1, 10],
    );
    await run(
      "INSERT INTO amounts VALUES(?,?) AS incoming ON DUPLICATE KEY UPDATE n=incoming.n",
      [1, 11],
    );
    await run("SELECT n FROM amounts WHERE id=1");
    await run(
      "CREATE PROCEDURE double_value(INOUT val INT) BEGIN SET val=val*2; END",
    );
    await run("SET @count_n=8");
    await run("CALL double_value(@count_n)");
    await run("SELECT @count_n AS result_n");
    await run("DROP PROCEDURE double_value");
    await run("BEGIN");
    await run("UPDATE amounts SET n=100 WHERE id=1");
    await run("ALTER TABLE amounts ADD COLUMN extra INT DEFAULT 5");
    await run("ROLLBACK");
    await run("SELECT id,n,extra FROM amounts");
    await run("DROP TABLE amounts");
    await run(
      "CREATE TABLE t(id INT AUTO_INCREMENT PRIMARY KEY,name VARCHAR(50) UNIQUE,n INT)",
    );
    await run("INSERT INTO t(name,n) VALUES(?,?)", ["O'Brien", 12]);
    await run("INSERT INTO t(name,n) VALUES(?,?)", ["東京", null]);
    await run("SELECT * FROM t ORDER BY id");
    for (const [client, dbName] of [
      [ref, schema],
      [local, "ddl_test"],
    ]) {
      const [rows] = await client.execute(
        "SELECT DISTINCT BINARY t.TABLE_NAME AS n FROM information_schema.TABLES AS t JOIN information_schema.COLUMNS AS c ON BINARY c.TABLE_NAME=BINARY t.TABLE_NAME WHERE t.TABLE_SCHEMA=? AND c.TABLE_SCHEMA=?",
        [dbName, dbName],
      );
      assert.deepEqual(rows, [{ n: Buffer.from("t") }]);
    }
    count++;
    for (const i of [1, 2, 3])
      await run("SELECT id,name,n FROM t WHERE id=?", [i]);
    await run("UPDATE t SET n=n+? WHERE id=?", [2, 1]);
    await run("SELECT ? AS val, ? AS other", ["? ; '", null]);
    await run("BEGIN");
    await run("UPDATE t SET n=100 WHERE id=1");
    const two = await connect(socket, "ddl_test"),
      remote = await connect(real, schema);
    await run("SELECT n FROM t WHERE id=1", undefined, two, remote);
    for (const client of [two, remote])
      await assert.rejects(
        client.query("SELECT * FROM t WHERE id=1 FOR UPDATE NOWAIT"),
        { errno: 3572, sqlState: "HY000" },
      );
    count++;
    await run("ROLLBACK");
    await run("SELECT n FROM t WHERE id=1");
    await run("SELECT SUM(n) AS total FROM t");
    await run("SET autocommit=0");
    await run("SELECT @@autocommit AS enabled");
    await run("UPDATE t SET n=31 WHERE id=1");
    await run("SELECT n FROM t WHERE id=1", undefined, two, remote);
    await run("SET autocommit=1");
    await run("SELECT n FROM t WHERE id=1", undefined, two, remote);
    await run("BEGIN");
    await run("SELECT id FROM t ORDER BY id LIMIT ? FOR UPDATE", [1]);
    await run(
      "SELECT id FROM t ORDER BY id LIMIT 1 FOR UPDATE SKIP LOCKED",
      undefined,
      two,
      remote,
    );
    await run(
      "SELECT id FROM t WHERE id=2 FOR UPDATE NOWAIT",
      undefined,
      two,
      remote,
    );
    await run("ROLLBACK");
    for (const client of [local, ref])
      await assert.rejects(
        client.execute("INSERT INTO t(name) VALUES(?)", ["東京"]),
        { errno: 1062, sqlState: "23000" },
      );
    count++;
    for (const [a, b] of [
      [ref, remote],
      [local, two],
    ]) {
      await a.query("BEGIN");
      await b.query("BEGIN");
      for (const c of [a, b])
        assert.equal(
          (await c.query("SELECT id FROM t WHERE id=1 FOR SHARE NOWAIT"))[0]
            .length,
          1,
        );
      await assert.rejects(
        b.query("SELECT id FROM t WHERE id=1 FOR UPDATE NOWAIT"),
        { errno: 3572, sqlState: "HY000" },
      );
      assert.equal(
        (await b.query("SELECT id FROM t WHERE id=1 FOR UPDATE SKIP LOCKED"))[0]
          .length,
        0,
      );
      await a.query("ROLLBACK");
      assert.equal(
        (await b.query("SELECT id FROM t WHERE id=1 FOR UPDATE NOWAIT"))[0]
          .length,
        1,
      );
      await b.query("ROLLBACK");
    }
    count++;
    async function cycle(a, b) {
      await a.query("BEGIN");
      await b.query("BEGIN");
      await a.query("UPDATE t SET n=10 WHERE id=1");
      await b.query("UPDATE t SET n=20 WHERE id=2");
      const outcomes = await Promise.allSettled([
        a.query("UPDATE t SET n=30 WHERE id=2"),
        b.query("UPDATE t SET n=40 WHERE id=1"),
      ]);
      await a.query("ROLLBACK");
      await b.query("ROLLBACK");
      return outcomes
        .map((r) =>
          r.status === "fulfilled"
            ? "ok"
            : r.reason.errno + " " + r.reason.sqlState,
        )
        .sort();
    }
    for (const [level, wait] of [
      ["REPEATABLE READ", true],
      ["READ COMMITTED", false],
    ]) {
      for (const [a, b] of [
        [ref, remote],
        [local, two],
      ]) {
        await a.query("SET SESSION TRANSACTION ISOLATION LEVEL " + level);
        await a.query("BEGIN");
        await a.query("SELECT id FROM t WHERE id>=10 FOR UPDATE");
        const insert = b
          .query("INSERT INTO t(id,name,n) VALUES(12,'gap',3)")
          .then(() => true);
        const done = await Promise.race([
          insert,
          new Promise((resolve) => setTimeout(() => resolve(false), 150)),
        ]);
        await a.query("ROLLBACK");
        await insert;
        assert.equal(done, !wait, level);
        await b.query("DELETE FROM t WHERE id=12");
      }
      count++;
    }
    const expected = await cycle(ref, remote);
    assert.deepEqual(expected, ["1213 40001", "ok"]);
    assert.deepEqual(await cycle(local, two), expected);
    count++;
    console.log(v, count, "mysql2 wire comparisons passed");
  } finally {
    if (ref)
      await ref.query("DROP DATABASE IF EXISTS " + schema).catch(() => {});
    for (const c of connections) c.destroy();
    server.kill();
    await stopped;
    await rm(dir, { recursive: true, force: true });
  }
}
