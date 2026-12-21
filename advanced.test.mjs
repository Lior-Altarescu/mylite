import { MyLiteDB } from "./index.mjs";
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
const references = JSON.parse(
  readFileSync(new URL("./server-reference.json", import.meta.url)),
);
for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const ref = references[version];
  for (const ddl of [ref.original, ref.generated]) {
    const db = new MyLiteDB({ version });
    db.exec(ddl);
    for (const [i, sql] of ref.inventory.entries()) {
      const key = (row) => JSON.stringify(row, Object.keys(row).sort());
      const sort = (rows) => rows.sort((a, b) => key(a).localeCompare(key(b)));
      assert.deepEqual(sort(db.query(sql).rows), sort(ref.catalog[i]));
    }
    db.close();
  }
  const db = new MyLiteDB({ version });
  for (const expected of ref.keyRows) {
    const values = expected
      .flat()
      .map((n) => "(" + n + ")")
      .join(",");
    db.exec(
      "CREATE TABLE buckets(id INT PRIMARY KEY) PARTITION BY LINEAR KEY ALGORITHM=2 () PARTITIONS " +
        expected.length +
        "; INSERT INTO buckets VALUES " +
        values,
    );
    for (const [i, bucket] of expected.entries())
      assert.deepEqual(
        db
          .query("SELECT id FROM buckets PARTITION(p" + i + ") ORDER BY id")
          .rows.map((r) => r.id),
        bucket,
      );
    db.query("DROP TABLE buckets");
  }
  db.exec(
    "CREATE TABLE t(id INT PRIMARY KEY, amount INT NOT NULL, extra INT, KEY composite(amount,extra)); INSERT INTO t VALUES(5,100,1); ALTER TABLE t CHANGE COLUMN amount cents BIGINT NOT NULL FIRST; ALTER TABLE t ADD COLUMN iso CHAR(3) DEFAULT 'EUR' AFTER cents; ALTER TABLE t DROP COLUMN extra",
  );
  assert.deepEqual(db.query("SELECT * FROM t", [], { rowMode: "array" }).rows, [
    [100, "EUR", 5],
  ]);
  assert.throws(() => db.query("INSERT INTO t(id,cents) VALUES(5,1)"));
  db.close();
  console.log(
    version,
    "original and regenerated advanced migrations, catalog, row preservation and integer KEY buckets passed",
  );
}
