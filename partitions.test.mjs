import { MyLiteDB } from "./index.mjs";
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
const references = JSON.parse(
  readFileSync(new URL("./migration-reference.json", import.meta.url)),
);
for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  const ref = references[version];
  db.exec(ref.generated);
  db.exec(
    "INSERT INTO sales VALUES (1,4),(100,2),(150,3);INSERT INTO labels VALUES ('a',1),('c',3);INSERT INTO windows_test VALUES ('2026-01-01');INSERT INTO audit_test VALUES ('2026-01-01')",
  );
  for (const [table, part, n] of [
    ["sales", "low", 1],
    ["sales", "high", 2],
    ["sales", "high0", 1],
    ["labels", "p2", 1],
    ["windows_test", "p1", 1],
    ["audit_test", "p1", 1],
  ]) {
    assert.equal(
      db.query(
        "SELECT COUNT(*) AS n FROM " + table + " PARTITION (" + part + ")",
      ).rows[0].n,
      n,
    );
  }
  const catalog =
    "SELECT table_name,partition_name,subpartition_name,partition_method,subpartition_method,partition_description FROM information_schema.partitions WHERE table_schema=database() ORDER BY table_name,partition_ordinal_position,subpartition_ordinal_position";
  const check = (client) =>
    assert.equal(
      client
        .query(catalog, [], { rowMode: "array" })
        .rows.map((r) => r.map((x) => x ?? "NULL").join("\t"))
        .join("\n"),
      ref.catalog,
    );
  check(db);
  const copy = new MyLiteDB({ version });
  for (const { Tables_in_ddl_test: t } of db.query("SHOW TABLES").rows)
    copy.query(db.query("SHOW CREATE TABLE " + t).rows[0]["Create Table"]);
  check(copy);
  copy.close();
  assert.throws(
    () => db.query("UPDATE labels SET tenant=9"),
    (e) => e.errno === 1526,
  );
  assert.equal(db.query("SELECT COUNT(*) AS n FROM labels").rows[0].n, 2);
  for (const { sql, errno, state } of ref.errors) {
    assert.throws(
      () => db.exec(sql),
      (e) => e.errno === errno && e.sqlState === state,
      sql,
    );
  }
  db.close();
  console.log(
    version,
    "partition routing, metadata, DDL replay and",
    ref.errors.length,
    "negative probes passed",
  );
}
