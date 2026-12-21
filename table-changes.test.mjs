import assert from "node:assert/strict";
import { MyLiteDB } from "./index.mjs";
for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  const sql = (s) => db.query(s);
  const scalar = (s) => db.query(s, [], { rowMode: "array" }).rows[0][0];
  db.exec(
    "CREATE TABLE option_change(id INT, msg VARCHAR(10)) ENGINE=InnoDB; INSERT INTO option_change VALUES(1,'abc'),(2,'def')",
  );
  const branch = db.fork();
  sql(
    "ALTER TABLE option_change DEFAULT CHARACTER SET utf8mb4, COLLATE=utf8mb4_bin, MODIFY COLUMN msg TEXT",
  );
  sql("ALTER TABLE option_change PARTITION BY HASH(id) PARTITIONS 2");
  sql("CREATE TABLE geo_change(location POINT NOT NULL)");
  sql("CREATE SPATIAL INDEX geo_change_idx ON geo_change(location)");
  assert.equal(
    scalar(
      "SELECT COUNT(*) FROM information_schema.partitions WHERE table_schema=DATABASE() AND table_name='option_change'",
    ),
    2,
  );
  assert.equal(
    scalar(
      "SELECT collation_name FROM information_schema.columns WHERE table_schema=DATABASE() AND table_name='option_change' AND column_name='msg'",
    ),
    "utf8mb4_bin",
  );
  assert.equal(
    scalar(
      "SELECT index_type FROM information_schema.statistics WHERE table_schema=DATABASE() AND table_name='geo_change'",
    ),
    "SPATIAL",
  );
  const restored = new MyLiteDB({ version });
  restored.query(sql("SHOW CREATE TABLE geo_change").rows[0]["Create Table"]);
  restored.query("INSERT INTO geo_change VALUES (POINT(2,3))");
  assert.deepEqual(restored.query("SELECT * FROM geo_change").rows, [
    { location: { x: "2", y: "3" } },
  ]);
  restored.close();
  assert.equal(scalar("SELECT msg FROM option_change PARTITION (p0)"), "def");
  assert.equal(scalar("SELECT msg FROM option_change PARTITION (p1)"), "abc");
  assert.throws(() =>
    sql("ALTER TABLE option_change MODIFY COLUMN msg VARCHAR(1)"),
  );
  assert.equal(scalar("SELECT msg FROM option_change WHERE id=1"), "abc");
  assert.throws(() =>
    branch.query("INSERT INTO option_change VALUES (3,'too long message')"),
  );
  sql("INSERT INTO option_change VALUES (3,'too long message')");
  sql("ALTER TABLE option_change REMOVE PARTITIONING");
  assert.equal(
    scalar(
      "SELECT COUNT(partition_name) FROM information_schema.partitions WHERE table_schema=DATABASE() AND table_name='option_change'",
    ),
    0,
  );
  db.exec(
    "CREATE TABLE ddl_controls(id INT PRIMARY KEY,v INT);INSERT INTO ddl_controls VALUES(1,42)",
  );
  const indexes =
    "SELECT COUNT(*) FROM information_schema.statistics WHERE table_schema=DATABASE() AND table_name='ddl_controls' AND index_name='control_ix'";
  sql("CREATE INDEX control_ix ON ddl_controls(v) ALGORITHM=INPLACE LOCK=NONE");
  assert.equal(scalar(indexes), 1);
  sql("DROP INDEX control_ix ON ddl_controls ALGORITHM=INPLACE LOCK=NONE");
  assert.equal(scalar(indexes), 0);
  sql(
    "ALTER TABLE ddl_controls ADD COLUMN flag INT, ALGORITHM=INSTANT, LOCK=DEFAULT",
  );
  sql("ALTER TABLE ddl_controls DROP COLUMN flag, ALGORITHM=COPY, LOCK=SHARED");
  assert.equal(scalar("SELECT v FROM ddl_controls WHERE id=1"), 42);
  branch.close();
  db.close();
  console.log(
    version,
    "table changes, routing, metadata and online DDL passed",
  );
}
