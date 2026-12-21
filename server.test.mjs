import { openServer } from "./server.mjs";
import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";
const driver = process.argv[3]
  ? await import(pathToFileURL(resolve(process.argv[3])))
  : undefined;
const root = resolve(process.argv[2]);
const { mysqlMigration } = await import(
  pathToFileURL(resolve(root, "packages/core/test/migrations-advanced.js"))
);
const { parse, generate } = await import(
  pathToFileURL(resolve(root, "packages/core/dist/index.js"))
);
const refs = {};
for (const version of ["9.7", "26.7", "26.10"]) {
  const server = await openServer({ version, driver });
  try {
    const { query, exec } = server;
    const config = { dialect: "mysql", version };
    const generated = generate(parse(mysqlMigration, config), config);
    const inventory = [
      "SELECT TABLE_NAME,COLUMN_NAME,ORDINAL_POSITION FROM information_schema.columns WHERE table_schema=DATABASE() ORDER BY TABLE_NAME,ORDINAL_POSITION",
      "SELECT INDEX_NAME,COLUMN_NAME,SEQ_IN_INDEX FROM information_schema.statistics WHERE table_schema=DATABASE() AND table_name='ledger' ORDER BY INDEX_NAME,SEQ_IN_INDEX",
      "SELECT CONSTRAINT_NAME FROM information_schema.table_constraints WHERE table_schema=DATABASE() AND constraint_type IN ('CHECK','FOREIGN KEY')",
    ];
    const capture = async () =>
      Promise.all(inventory.map(async (sql) => (await query(sql)).rows));
    await exec(mysqlMigration);
    const catalog = await capture();
    await exec("DROP TABLE child,ledger;" + generated);
    assert.deepEqual(await capture(), catalog);
    const keyRows = [];
    for (const n of [2, 5, 8]) {
      await exec(
        "CREATE TABLE buckets (id INT PRIMARY KEY) PARTITION BY LINEAR KEY ALGORITHM=2 () PARTITIONS " +
          n +
          "; INSERT INTO buckets VALUES " +
          [-100, -1, 0, 1, 2, 3, 4, 5, 10, 25, 257, 65535, 1000000]
            .map((i) => "(" + i + ")")
            .join(","),
      );
      const buckets = [];
      for (let i = 0; i < n; i++)
        buckets.push(
          (
            await query(
              "SELECT id FROM buckets PARTITION (p" + i + ") ORDER BY id",
            )
          ).rows.map((r) => r.id),
        );
      keyRows.push(buckets);
      await query("DROP TABLE buckets");
    }
    refs[version] = {
      catalog,
      inventory,
      generated,
      original: mysqlMigration,
      keyRows,
    };
    await exec(
      "CREATE TABLE stock(id INT PRIMARY KEY, qty INT); CREATE TABLE audit_log(n INT); CREATE TRIGGER qty_log AFTER UPDATE ON stock FOR EACH ROW INSERT INTO audit_log VALUES(NEW.qty); CREATE VIEW available AS SELECT * FROM stock WHERE qty>0; CREATE PROCEDURE replenish() UPDATE stock SET qty=qty+1 WHERE id=1; INSERT INTO stock VALUES(1,4); CALL replenish()",
    );
    assert.equal(
      (await query("SELECT qty FROM available WHERE id=?", [1])).rows[0].qty,
      5,
    );
    assert.equal((await query("SELECT n FROM audit_log")).rows[0].n, 5);
    const other = await server.session();
    await query("BEGIN");
    await query("UPDATE stock SET qty=99 WHERE id=1");
    assert.equal((await other.query("SELECT qty FROM stock"))[0][0].qty, 5);
    await assert.rejects(
      other.query("SELECT * FROM stock FOR UPDATE NOWAIT"),
      (e) => e.errno === 3572,
    );
    await query("ROLLBACK");
    await other.end();
    console.log(
      server.release,
      "migration replay, KEY routing, stored objects and two-session locking passed",
    );
    writeFileSync(
      "server-reference.json",
      JSON.stringify(refs, null, 2) + "\n",
    );
  } finally {
    await server.close();
  }
}
