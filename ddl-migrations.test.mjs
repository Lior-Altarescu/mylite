import assert from "node:assert/strict";
import { MyLiteDB } from "./index.mjs";

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  const q = (sql) => db.query(sql);
  const ddl = () => q("SHOW CREATE TABLE t").rows[0]["Create Table"];
  q("CREATE TABLE t(a INT PRIMARY KEY, b VARCHAR(20) INVISIBLE, KEY idx(b(3)))");
  q("INSERT INTO t(a,b) VALUES(1,'abcde1')");
  assert.deepEqual(q("SELECT * FROM t").rows, [{ a: 1 }]);
  assert.throws(() => q("ALTER TABLE t ALTER a SET INVISIBLE"), /4028|visible column/);
  q("ALTER TABLE t ALTER COLUMN b SET VISIBLE, ALTER a SET INVISIBLE");
  q(`ALTER TABLE t ADD COLUMN (c DECIMAL(9,3) DEFAULT 3.5, d INT DEFAULT 2 INVISIBLE),
      ADD UNIQUE INDEX u(b(5),d) INVISIBLE`);
  q("ALTER TABLE t RENAME COLUMN b TO bb, RENAME INDEX idx TO id2");
  assert.deepEqual(q("SELECT * FROM t").rows, [{ bb: "abcde1", c: "3.500" }]);
  assert.deepEqual(q("SHOW COLUMNS FROM t").rows.map((row) => row.Extra),
    ["INVISIBLE", "", "", "INVISIBLE"]);
  const keys = (conn) => conn.query("SHOW INDEX FROM t").rows
    .filter((row) => row.Key_name !== "PRIMARY")
    .map((row) => [row.Key_name, row.Column_name, row.Sub_part, row.Visible])
    .sort();
  assert.deepEqual(keys(db), [["id2", "bb", 3, "YES"], ["u", "bb", 5, "NO"], ["u", "d", null, "NO"]]);
  const restored = new MyLiteDB({ version });
  restored.query(ddl());
  assert.deepEqual(keys(restored), keys(db));
  restored.query("INSERT INTO t(a,bb) VALUES(1,'abcde1')");
  assert.throws(() => restored.query("INSERT INTO t(a,bb) VALUES(2,'abcde2')"));
  restored.close();
  const before = ddl();
  assert.throws(() => q("ALTER TABLE t DROP INDEX u, ALTER missing SET VISIBLE"));
  assert.equal(ddl(), before);
  assert.throws(() => q("INSERT INTO t(a,bb) VALUES(2,'abcde2')"));
  q("ALTER TABLE t DROP INDEX u, ADD UNIQUE INDEX u(bb,d), ALTER COLUMN d SET VISIBLE");
  q("INSERT INTO t(a,bb) VALUES(2,'abcde2')");
  assert.deepEqual(q("SELECT * FROM t WHERE a=2").rows, [{ bb: "abcde2", c: "3.500", d: 2 }]);
  q("CREATE UNIQUE INDEX code_prefix ON t(bb(6)) INVISIBLE");
  q("ALTER TABLE t RENAME INDEX code_prefix TO code, ADD COLUMN hidden INT INVISIBLE AFTER bb");
  assert.deepEqual(keys(db).find(([key]) => key === "code"), ["code", "bb", 6, "NO"]);
  assert.throws(() => q("INSERT INTO t(a,bb) VALUES(3,'abcde2Z')"));
  db.close();
}
