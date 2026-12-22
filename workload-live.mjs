// Use --local for synthetic assertions or pass disposable reference sockets.
import { resolve } from "node:path";
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { MyLiteDBServer } from "mylitedb/server";
const local = process.argv[2] === "--local";
const { default: mysql } = await import(
  local ? "mysql2/promise" : resolve(process.argv[3])
);
for (const release of ["8.4.10", "9.7.4", "26.7.0", "26.10.0"]) {
  const s = await MyLiteDBServer.start({
    version: release.slice(0, release.lastIndexOf(".")),
    executable: process.argv[4],
  });
  const options = {
    socketPath: resolve(process.argv[2], release + ".s"),
    user: "root",
  };
  const clients = [];
  const open = async (opts) => {
    const c = await mysql.createConnection(opts);
    clients.push(c);
    return c;
  };
  const capture = async (c, sql, args) => {
    try {
      const [r] = args ? await c.execute(sql, args) : await c.query(sql);
      return Array.isArray(r) ? r : r.affectedRows;
    } catch (e) {
      if (!e.errno) throw e;
      return { errno: e.errno, state: e.sqlState };
    }
  };
  let count = 0;
  function pair(ref, db) {
    return async (sql, args, errno) => {
      const expected = local ? null : await capture(ref, sql, args);
      const actual = await capture(db, sql, args);
      if (local) {
        assert.equal(actual.errno, errno, release + " unexpected status at " + count);
        count++;
        return actual;
      }
      assert.equal(
        expected.errno,
        errno,
        release + " unexpected reference result at " + count,
      );
      assert.deepEqual(
        actual,
        expected,
        release +
          " mismatch at " +
          count +
          " " +
          sql.split("IDENTIFIED")[0] +
          " " +
          JSON.stringify(args),
      );
      count++;
      return actual;
    };
  }
  let seed = 0x732478;
  function pick(n) {
    seed = (Math.imul(1664525, seed) + 1013904223) >>> 0;
    return seed % n;
  }
  const uuid = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
  function intervals() {
    let str = uuid;
    for (const tag of ["", "Blue", "red", "_app2", "blue"]) {
      if (tag) str += ":" + tag;
      for (let j = 0; j < 3; j++) {
        const start = 1 + pick(60);
        str += ":" + start + "-" + (start + pick(14));
      }
    }
    return str;
  }
  try {
    const ref = local ? null : await open(options),
      db = await open(s.connectionOptions);
    const admin = pair(ref, db);
    for (let i = 0; i < 256; i++) {
      const a = intervals(),
        b = intervals();
      const [{ diff }] = await admin("SELECT GTID_SUBTRACT(?,?) AS diff", [a, b]);
      const [{ contained }] = await admin("SELECT GTID_SUBSET(?,?) AS contained", [
        a,
        i % 4 === 0 ? a : b,
      ]);
      assert.equal(contained, Number(i % 4 === 0 || diff === ""));
    }
    for (const suffix of [
      "0",
      "1::2",
      "9bad:1",
      "invalid-tag:2",
      "_123456789012345678901234567890123:1",
    ]) {
      await admin(
        "SELECT GTID_SUBSET(?,?) AS contained",
        [uuid + ":" + suffix, ""],
        1772,
      );
    }
    const password = randomBytes(16).toString("hex");
    await admin("CREATE DATABASE workload");
    await admin("CREATE TABLE workload.stock(id INT PRIMARY KEY, units INT)");
    await admin("CREATE ROLE 'stock_view','stock_edit'");
    await admin(
      "CREATE USER 'operator_test'@'localhost' IDENTIFIED BY '" +
        password +
        "'",
    );
    await admin("GRANT SELECT ON workload.* TO 'stock_view'");
    await admin("GRANT INSERT, UPDATE, DELETE ON workload.* TO 'stock_edit'");
    await admin("GRANT 'stock_view' TO 'stock_edit'");
    await admin("GRANT 'stock_edit' TO 'operator_test'@'localhost'");
    await admin("SET DEFAULT ROLE ALL TO 'operator_test'@'localhost'");
    const creds = { user: "operator_test", database: "workload", password };
    const app = pair(
      local ? null : await open({ ...options, ...creds }),
      await open({ ...s.connectionOptions, ...creds }),
    );
    await app("SELECT CURRENT_ROLE() AS active");
    await app(
      "SELECT * FROM information_schema.enabled_roles ORDER BY ROLE_NAME",
    );
    const rows = [];
    for (let i = 0; i < 64; i++) {
      await app("START TRANSACTION");
      const units = pick(100), delta = pick(10);
      await app("INSERT INTO stock VALUES (?,?)", [i, units]);
      await app("SAVEPOINT checkpoint");
      await app("UPDATE stock SET units=units+? WHERE id=?", [delta, i]);
      if (i % 2) await app("ROLLBACK TO SAVEPOINT checkpoint");
      await app(i % 5 ? "COMMIT" : "ROLLBACK");
      if (i % 5) rows.push({ id: i, units: units + (i % 2 ? 0 : delta) });
      assert.deepEqual(await app("SELECT id,units FROM stock ORDER BY id", []), rows);
    }
    await app("SET ROLE NONE");
    await app("SELECT id,units FROM stock ORDER BY id", [], 1142);
    await app("SET ROLE DEFAULT");
    await app("SELECT id,units FROM stock ORDER BY id", []);
    await admin("REVOKE 'stock_view' FROM 'stock_edit'");
    await app("SELECT id,units FROM stock ORDER BY id", []);
    await app("SET ROLE DEFAULT");
    await app("SELECT id,units FROM stock ORDER BY id", [], 1142);
    console.log(release, count, local
      ? "local GTID and application operations"
      : "matched prepared GTID and application checks");
  } finally {
    if (!local && clients.length >= 2)
      for (const c of clients.slice(0, 2))
        for (const sql of [
          "DROP USER IF EXISTS 'operator_test'@'localhost'",
          "DROP ROLE IF EXISTS 'stock_edit','stock_view'",
          "DROP DATABASE IF EXISTS workload",
        ])
          await c.query(sql);
    await Promise.allSettled(clients.map((c) => c.end()));
    await s.stop();
  }
}
