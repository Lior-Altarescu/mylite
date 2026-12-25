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
  db.exec("CREATE TABLE ix_swap(id INT PRIMARY KEY,a INT,b INT,UNIQUE KEY x(a) INVISIBLE,KEY y(b)); INSERT INTO ix_swap VALUES(1,2,3)");
  assert.throws(() => sql("ALTER TABLE ix_swap RENAME INDEX x TO z, RENAME INDEX z TO w"));
  sql("ALTER TABLE ix_swap RENAME KEY x TO y, RENAME KEY y TO x");
  const keys = sql("SHOW INDEX FROM ix_swap").rows;
  assert.deepEqual(keys.map(k => [k.Key_name,k.Column_name,k.Visible]), [
    ["PRIMARY","id","YES"], ["y","a","NO"], ["x","b","YES"],
  ]);
  assert.throws(() => sql("INSERT INTO ix_swap VALUES(2,2,4)"));
  db.exec("CREATE TABLE check_migration(n INT, CONSTRAINT positive CHECK(n>0) NOT ENFORCED, CONSTRAINT small_n CHECK(n<10)); INSERT INTO check_migration VALUES(-1),(NULL)");
  assert.throws(() => sql("ALTER TABLE check_migration DROP CHECK small_n, ALTER CHECK positive ENFORCED"));
  assert.throws(() => sql("INSERT INTO check_migration VALUES(10)"));
  sql("UPDATE check_migration SET n=1 WHERE n=-1");
  assert.equal(sql("ALTER TABLE check_migration ALTER CONSTRAINT positive ENFORCED").affectedRows, 2);
  assert.throws(() => sql("INSERT INTO check_migration VALUES(-1)"));
  sql("ALTER TABLE check_migration DROP CHECK positive, DROP CHECK small_n");
  sql("INSERT INTO check_migration VALUES(-1),(10)");
  db.exec(`
    CREATE TABLE owner_fk(id INT PRIMARY KEY);
    CREATE TABLE item_fk(ref INT, FOREIGN KEY(ref) REFERENCES owner_fk(id) ON UPDATE CASCADE);
    INSERT INTO owner_fk VALUES(1);
    INSERT INTO item_fk VALUES(1);
  `);
  assert.throws(() => sql("ALTER TABLE item_fk DROP INDEX ref"));
  sql("ALTER TABLE owner_fk RENAME COLUMN id TO uid");
  sql("RENAME TABLE owner_fk TO account_fk");
  sql("UPDATE account_fk SET uid=3");
  assert.equal(scalar("SELECT ref FROM item_fk"), 3);
  assert.equal(scalar(`SELECT REFERENCED_COLUMN_NAME FROM information_schema.KEY_COLUMN_USAGE
    WHERE TABLE_NAME='item_fk' AND REFERENCED_TABLE_NAME='account_fk'`), "uid");
  db.exec(`
    SET @old_checks=@@foreign_key_checks, FOREIGN_KEY_CHECKS=0;
    SET @old_unique=@@unique_checks, UNIQUE_CHECKS=0;
    INSERT INTO item_fk VALUES(99);
    PREPARE restore_checks FROM 'SET foreign_key_checks=?, unique_checks=?';
    EXECUTE restore_checks USING @old_checks,@old_unique;
    DEALLOCATE PREPARE restore_checks;
  `);
  assert.equal(scalar("SELECT @@unique_checks"), 1);
  assert.equal(scalar("SELECT COUNT(*) FROM item_fk"), 2);
  assert.throws(() => sql("INSERT INTO item_fk VALUES(99)"));
  sql("UPDATE account_fk SET uid=4 WHERE uid=3");
  assert.equal(scalar("SELECT COUNT(*) FROM item_fk WHERE ref=4"), 1);
  sql("ALTER TABLE item_fk DROP FOREIGN KEY item_fk_ibfk_1");
  assert.equal(sql("SHOW INDEX FROM item_fk").rows[0].Key_name, "ref");
  branch.close();
  db.close();
  console.log(
    version,
    "table changes, routing, metadata and online DDL passed",
  );
}
