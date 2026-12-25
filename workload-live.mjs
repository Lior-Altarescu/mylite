import { selectedReleases } from "./differential/releases.mjs";
// Disposable standalone MySQL sockets only. Use the same seed for every profile.
import { resolve } from "node:path";
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { MyLiteDBServer } from "mylitedb/server";
const { default: mysql } = await import(resolve(process.argv[3]));
for (const release of selectedReleases()) {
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
      const expected = await capture(ref, sql, args);
      const actual = await capture(db, sql, args);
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
    const ref = await open(options),
      db = await open(s.connectionOptions);
    const admin = pair(ref, db);
    for (let i = 0; i < 256; i++) {
      const a = intervals(),
        b = intervals();
      await admin("SELECT GTID_SUBTRACT(?,?) AS diff", [a, b]);
      await admin("SELECT GTID_SUBSET(?,?) AS contained", [
        a,
        i % 4 === 0 ? a : b,
      ]);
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
      await open({ ...options, ...creds }),
      await open({ ...s.connectionOptions, ...creds }),
    );
    await app("SELECT CURRENT_ROLE() AS active");
    await app(
      "SELECT * FROM information_schema.enabled_roles ORDER BY ROLE_NAME",
    );
    for (let i = 0; i < 64; i++) {
      await app("START TRANSACTION");
      await app("INSERT INTO stock VALUES (?,?)", [i, pick(100)]);
      await app("SAVEPOINT checkpoint");
      await app("UPDATE stock SET units=units+? WHERE id=?", [pick(10), i]);
      if (i % 2) await app("ROLLBACK TO SAVEPOINT checkpoint");
      await app(i % 5 ? "COMMIT" : "ROLLBACK");
      await app("SELECT id,units FROM stock ORDER BY id", []);
    }
    await app("SET ROLE NONE");
    await app("SELECT id,units FROM stock ORDER BY id", [], 1142);
    await app("SET ROLE DEFAULT");
    await app("SELECT id,units FROM stock ORDER BY id", []);
    await admin("REVOKE 'stock_view' FROM 'stock_edit'");
    await app("SELECT id,units FROM stock ORDER BY id", []);
    await app("SET ROLE DEFAULT");
    await app("SELECT id,units FROM stock ORDER BY id", [], 1142);
    console.log(release, count, "matched prepared GTID and application checks");
  } finally {
    if (clients.length >= 2)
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
