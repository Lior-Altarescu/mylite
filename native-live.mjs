import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { resolve } from "node:path";
import { MyLiteDB } from "./index.mjs";
const { default: mysql } = await import(process.argv[3] ?? "mysql2/promise");
async function compare(version) {
  let database = "mylite_" + randomUUID().replaceAll("-", "");
  const config = {
    socketPath: resolve(process.argv[2], version + ".s"),
    user: "root",
    multipleStatements: true,
  };
  const server = await mysql.createConnection(config);
  let db = new MyLiteDB({ version: version.slice(0, version.lastIndexOf(".")) });
  let checks = 0;
  async function run(sql, local = db, remote = server) {
    const [expected] = await remote.query(sql);
    const actual = local.query(sql);
    if (sql.startsWith("SELECT")) assert.deepEqual(actual.rows, expected, sql);
    else if (/^(INSERT|UPDATE|DELETE)/.test(sql))
      assert.equal(actual.affectedRows, expected.affectedRows, sql);
    checks++;
  }
  try {
    assert.equal((await server.query("SELECT VERSION() v"))[0][0].v, version);
    await server.query("CREATE DATABASE " + database);
    await server.query("USE " + database);
    await run("CREATE TABLE stock(id INT PRIMARY KEY, qty INT)");
    await run("INSERT INTO stock VALUES(1,4),(2,4),(3,0),(4,NULL),(5,8)");
    await run("SELECT DISTINCT qty FROM stock ORDER BY qty LIMIT 2 OFFSET 1");
    await run("SELECT id FROM stock ORDER BY id DESC LIMIT 1,2");
    await run("SELECT id FROM stock LIMIT 0");
    for (const [suffix, bindings] of [
      ["LIMIT ?,?", [1, 2]],
      ["LIMIT ? OFFSET ?", [2, 1]],
    ]) {
      const statement = "SELECT id FROM stock ORDER BY id " + suffix;
      assert.deepEqual(
        db.query(statement, bindings).rows,
        (await server.query(statement, bindings))[0],
      );
      checks++;
    }
    await run("CREATE VIEW available AS SELECT * FROM stock WHERE qty>0");
    await run("SELECT * FROM available ORDER BY id");
    await run(
      "SELECT TABLE_NAME,TABLE_TYPE FROM information_schema.TABLES WHERE TABLE_NAME='available'",
    );
    await run(
      "SELECT TABLE_NAME FROM information_schema.VIEWS WHERE TABLE_NAME='available'",
    );
    await run("CREATE VIEW tmp_view AS SELECT id FROM available");
    await run("SELECT COUNT(*) AS n FROM tmp_view");
    await run("DROP VIEW tmp_view");
    await run(
      "CREATE PROCEDURE replenish() UPDATE stock SET qty=qty+1 WHERE id=1",
    );
    await run(
      "CREATE PROCEDURE adjust(IN delta INT, IN item INT) UPDATE stock SET qty=qty+delta WHERE id=item",
    );
    await run("CALL adjust(3,2)");
    await run("SELECT qty FROM available WHERE id=2");
    await run(
      "SELECT ROUTINE_NAME,ROUTINE_TYPE FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA=DATABASE() ORDER BY ROUTINE_NAME",
    );
    await run("DROP PROCEDURE adjust");
    await run("CREATE TABLE audit_log(n INT)");
    await run(
      "CREATE TRIGGER qty_log AFTER UPDATE ON stock FOR EACH ROW INSERT INTO audit_log VALUES(NEW.qty)",
    );
    await run("CALL replenish()");
    await run("SELECT qty FROM available WHERE id=1");
    await run("SELECT n FROM audit_log");
    await run(
      "CREATE TRIGGER removed AFTER DELETE ON stock FOR EACH ROW INSERT INTO audit_log VALUES(OLD.qty)",
    );
    await run(
      "CREATE TRIGGER added AFTER INSERT ON stock FOR EACH ROW INSERT INTO audit_log VALUES(NEW.qty)",
    );
    await run(
      "SELECT TRIGGER_NAME,EVENT_MANIPULATION FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA=DATABASE() ORDER BY TRIGGER_NAME",
    );
    await run("BEGIN");
    await run("INSERT INTO stock VALUES(6,66),(7,77)");
    await run("DELETE FROM stock WHERE id=6");
    await run("SELECT n FROM audit_log ORDER BY n");
    await run("ROLLBACK");
    await run("SELECT n FROM audit_log ORDER BY n");
    await run("DROP TRIGGER added");
    await run("CREATE TABLE unique_log(n INT PRIMARY KEY)");
    await run(
      "CREATE TRIGGER guarded AFTER INSERT ON stock FOR EACH ROW INSERT INTO unique_log VALUES(NEW.qty)",
    );
    const bad = "INSERT INTO stock VALUES(6,66),(7,66)";
    await assert.rejects(server.query(bad), { errno: 1062, sqlState: "23000" });
    assert.throws(() => db.query(bad), { errno: 1062, sqlState: "23000" });
    await run("SELECT * FROM unique_log");
    await run("SELECT * FROM stock ORDER BY id");
    await run("CREATE TABLE places(id INT PRIMARY KEY, p POINT NOT NULL)");
    await run(
      "INSERT INTO places VALUES(1,POINT(3,4)),(2,POINT(-1.5,2)),(3,POINT(0,0))",
    );
    await run(
      "SELECT id, ST_X(p) AS x, ST_Y(p) AS y, ST_AsText(p) AS wkt FROM places ORDER BY id",
    );
    await run(
      "SELECT id, ST_Distance(p,POINT(0,0)) AS d FROM places ORDER BY d",
    );
    await run(
      "SELECT id FROM places WHERE ST_Distance(p,POINT(0,0))<3 ORDER BY id",
    );
    await run("SELECT ST_X(NULL) AS x,ST_Distance(NULL,POINT(1,2)) AS d");
    await run(
      "SELECT ST_SRID(p) AS sr, ST_GeometryType(p) AS g FROM places WHERE ST_Equals(p,POINT(3,4))",
    );
    const remote = await mysql.createConnection({ ...config, database });
    const local = db.session();
    try {
      await run("BEGIN");
      await run("UPDATE stock SET qty=99 WHERE id=1");
      await run("SELECT qty FROM stock WHERE id=1", local, remote);
      await run(
        "SELECT * FROM stock WHERE id=2 FOR UPDATE NOWAIT",
        local,
        remote,
      );
      const lock = "SELECT * FROM stock WHERE id=1 FOR UPDATE NOWAIT";
      await assert.rejects(remote.query(lock), {
        errno: 3572,
        sqlState: "HY000",
      });
      assert.throws(() => local.query(lock), {
        errno: 3572,
        sqlState: "HY000",
      });
      checks++;
      await run("ROLLBACK");
      await run(lock, local, remote);
      await run("BEGIN", local, remote);
      await run("UPDATE stock SET qty=25 WHERE id=1", local, remote);
      await run("COMMIT", local, remote);
      await run("SELECT qty FROM available WHERE id=1");
      await run("SELECT n FROM audit_log ORDER BY n");
    } finally {
      local.close();
      await remote.end();
    }
    await run(
      "CREATE TABLE option_change(id INT, msg VARCHAR(10)) ENGINE=InnoDB",
    );
    await run("INSERT INTO option_change VALUES(1,'abc'),(2,'def')");
    await run(
      "ALTER TABLE option_change DEFAULT CHARACTER SET utf8mb4, COLLATE=utf8mb4_bin, MODIFY COLUMN msg TEXT",
    );
    await run("ALTER TABLE option_change PARTITION BY HASH(id) PARTITIONS 2");
    await run("CREATE TABLE geo_change(location POINT NOT NULL)");
    await run("CREATE SPATIAL INDEX geo_change_idx ON geo_change(location)");
    await run("SELECT msg FROM option_change PARTITION(p0)");
    await run("SELECT msg FROM option_change PARTITION(p1)");
    const profile = version.slice(0, version.lastIndexOf("."));
    const fixture = (name) =>
      JSON.parse(readFileSync(new URL(name + ".json", import.meta.url)));
    async function fresh() {
      await server.query("DROP DATABASE " + database);
      database = "mylite_" + randomUUID().replaceAll("-", "");
      await server.query("CREATE DATABASE " + database);
      await server.query("USE " + database);
      db.close();
      db = new MyLiteDB({ version: profile });
    }
    async function acceptance(sql) {
      let error;
      try {
        await server.query(sql);
      } catch (e) {
        if (!e.sqlState || e.fatal) throw e;
        error = e;
      }
      if (error)
        assert.throws(
          () => db.exec(sql),
          (e) => e.isSqlError,
          sql,
        );
      else db.exec(sql);
      checks++;
    }
    await fresh();
    for (const sql of fixture("strict-" + profile).sql) await acceptance(sql);
    if (process.argv[4]) {
      const { constraintCases } = await import(
        resolve(process.argv[4], "packages/core/test/constraint-cases.js")
      );
      const { parent, cases } = constraintCases(false, profile);
      await fresh();
      await run(parent);
      for (const { sql } of cases) await acceptance(sql);
    }
    for (const { sql } of fixture("commerce-" + profile)) {
      await fresh();
      const [results] = await server.query({
        sql: sql.replaceAll("'ddl_test'", "DATABASE()"),
        rowsAsArray: true,
      });
      const expected = results.filter(Array.isArray).flat();
      const actual = db
        .exec(sql, { rowMode: "array" })
        .flatMap((s) => s.rows ?? []);
      assert.deepEqual(actual, expected);
      checks++;
    }
    await fresh();
    const migration = fixture("migration-reference")[profile];
    await server.query(migration.generated);
    db.exec(migration.generated);
    for (const { sql, errno, state } of migration.errors) {
      await assert.rejects(server.query(sql), { errno, sqlState: state });
      assert.throws(() => db.exec(sql), { errno, sqlState: state });
      checks++;
    }
    console.log(version, checks, "live comparisons passed");
  } finally {
    db.close();
    try {
      await server.query("DROP DATABASE IF EXISTS " + database);
    } finally {
      await server.end();
    }
  }
}

await Promise.all(["8.4.10", "9.7.4", "26.7.0", "26.10.0"].map(compare));
