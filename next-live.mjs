import assert from "node:assert/strict";
import { resolve } from "node:path";
import { MyLiteDB } from "./index.mjs";
const { default: mysql } = await import(resolve(process.argv[3]));
const phases = {
  43: [
    "CREATE DATABASE tenant_a",
    "CREATE DATABASE tenant_b",
    "CREATE DATABASE tenant_a",
    "USE tenant_a",
    "SELECT DATABASE()",
    "CREATE TABLE items(id INT PRIMARY KEY,n INT)",
    "INSERT INTO items VALUES(1,3),(2,9)",
    "CREATE TABLE tenant_b.items(id INT PRIMARY KEY,n INT,FOREIGN KEY(id) REFERENCES tenant_a.items(id) ON DELETE CASCADE)",
    "INSERT INTO tenant_b.items VALUES(1,7),(2,4)",
    "INSERT INTO tenant_b.items VALUES(3,9)",
    "SELECT a.id,a.n,b.n FROM tenant_a.items a JOIN tenant_b.items b ON a.id=b.id ORDER BY a.id",
    "SELECT TABLE_SCHEMA,TABLE_NAME FROM information_schema.TABLES WHERE TABLE_SCHEMA IN ('tenant_a','tenant_b') ORDER BY TABLE_SCHEMA",
    "USE tenant_b",
    "SHOW TABLES",
    "UPDATE tenant_a.items SET n=2 WHERE id=2",
    "DELETE FROM tenant_a.items WHERE id=1",
    "SELECT * FROM items ORDER BY id",
    "DROP DATABASE tenant_b",
    "SELECT DATABASE()",
    "USE tenant_a",
    "SELECT * FROM items",
    "DROP DATABASE tenant_b",
    "DROP DATABASE tenant_a",
  ],
  44: [
    "CREATE DATABASE tenant_a",
    "USE tenant_a",
    "CREATE TABLE ledger(id INT PRIMARY KEY, n INT)",
    "INSERT INTO ledger VALUES(1,7)",
    "BEGIN",
    "SELECT id FROM ledger WHERE id>=10 FOR UPDATE",
    "ROLLBACK",
  ],
  45: [
    "CREATE PROCEDURE sum_rows(OUT total INT) BEGIN DECLARE done INT DEFAULT 0; DECLARE x INT; DECLARE c CURSOR FOR SELECT n FROM ledger ORDER BY id; DECLARE CONTINUE HANDLER FOR NOT FOUND SET done=1; SET total=0; OPEN c; WHILE done=0 DO FETCH c INTO x; IF done=0 THEN SET total=total+x; END IF; END WHILE; CLOSE c; END",
    "CALL sum_rows(@s)",
    "SELECT @s AS s",
    "CREATE PROCEDURE fail_now() BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION RESIGNAL; SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='invalid'; END",
    "CALL fail_now()",
    "CREATE PROCEDURE caught(OUT flag INT) BEGIN DECLARE CONTINUE HANDLER FOR 1062 SET flag=1; SET flag=0; INSERT INTO ledger VALUES(1,3); SET flag=flag+2; END",
    "CALL caught(@f)",
    "SELECT @f AS f",
    "SELECT * FROM ledger",
    "DROP PROCEDURE sum_rows",
    "DROP PROCEDURE fail_now",
    "DROP PROCEDURE caught",
  ],
  46: [
    "CREATE TABLE clocks(id INT PRIMARY KEY, t TIME(2), d DATETIME(3), stamp TIMESTAMP(2))",
    "SET time_zone='+05:45'",
    "INSERT INTO clocks VALUES(1,'12:59:59.999','2024-02-29 23:59:59.9999','2025-12-31 23:59:59.999')",
    "SET sql_mode='STRICT_TRANS_TABLES,TIME_TRUNCATE_FRACTIONAL'",
    "SELECT @@sql_mode AS m",
    "INSERT INTO clocks VALUES(2,'-12:59:59.999','2024-02-29 23:59:59.9999','2025-12-31 23:59:59.999')",
    "SET time_zone='-03:30'",
    "SELECT * FROM clocks ORDER BY id",
    "SET sql_mode=DEFAULT",
    "SELECT 'Ａ'='a','ﬀ'='ff','あ'='ア','①'='1','²'='2','ß'='ss','ı'='i','ð'='d','ĳ'='ij'",
    "CREATE TABLE tags(k VARCHAR(15) UNIQUE)",
    "INSERT INTO tags VALUES('abc'),('かな')",
    "INSERT INTO tags VALUES('ＡＢＣ')",
    "INSERT INTO tags VALUES('カナ')",
    "SELECT k FROM tags WHERE k='ＡBC'",
  ],
  47: [
    "CREATE TABLE notes(id SERIAL PRIMARY KEY, note VARCHAR(50)) DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci",
    "INSERT INTO notes(note) VALUES('one'),('two')",
    "SELECT id,note FROM notes ORDER BY id",
    "INSERT INTO notes VALUES(1,'again')",
    "ALTER TABLE notes ADD qty INT NOT NULL DEFAULT 5",
    "SELECT * FROM notes ORDER BY id",
    "DROP TABLE notes",
  ],
  48: [
    "CREATE DATABASE tenant_b",
    "CREATE TABLE tenant_b.ledger(id INT PRIMARY KEY,n INT,FOREIGN KEY(id) REFERENCES tenant_a.ledger(id))",
    "INSERT INTO tenant_b.ledger VALUES(1,33)",
    "SELECT tenant_b.ledger.* FROM tenant_b.ledger",
    "SELECT tenant_a.ledger.n,tenant_b.ledger.n FROM tenant_a.ledger JOIN tenant_b.ledger ON tenant_a.ledger.id=tenant_b.ledger.id",
    "DROP DATABASE tenant_a",
    "SELECT * FROM ledger",
    "DROP DATABASE tenant_b",
    "DROP DATABASE tenant_a",
  ],
};
for (const v of ["9.7.4", "26.7.0", "26.10.0"]) {
  const conn = await mysql.createConnection({
    socketPath: process.argv[2] + "/" + v + ".s",
    user: "root",
    charset: "utf8mb4_0900_ai_ci",
    rowsAsArray: true,
    dateStrings: true,
    flags: "-IGNORE_SPACE,-FOUND_ROWS",
  });
  const schema = "changes_" + process.pid;
  const db = new MyLiteDB({ version: v.slice(0, v.lastIndexOf(".")) });
  await conn.query("CREATE DATABASE " + schema);
  try {
    await conn.query("USE " + schema);
    for (const [phase, queries] of Object.entries(phases)) {
      let matched = 0;
      for (const spec of queries) {
        const [raw, args] = Array.isArray(spec) ? spec : [spec, []];
        const sql = raw
          .replaceAll("tenant_a", schema + "_a")
          .replaceAll("tenant_b", schema + "_b");
        let a, b;
        try {
          const [rows] = await conn.query(sql, args);
          a = Array.isArray(rows) ? rows : rows.affectedRows;
        } catch (e) {
          if (!e.sqlState) throw e;
          a = [e.errno, e.sqlState];
        }
        try {
          const r = db.query(sql, args, { rowMode: "array" });
          b = r.rows ?? r.changedRows ?? r.affectedRows;
        } catch (e) {
          if (!e.isSqlError) throw e;
          b = [e.errno ?? e.message, e.sqlState];
        }
        try {
          assert.deepEqual(b, a);
          matched++;
        } catch {
          console.error(v, sql, JSON.stringify(a), JSON.stringify(b));
          process.exitCode = 1;
        }
      }
      console.log(v, "phase", phase, matched, "/", queries.length);
    }
  } finally {
    db.close();
    for (const suffix of ["_b", "_a", ""])
      await conn.query("DROP DATABASE IF EXISTS " + schema + suffix);
    await conn.end();
  }
}
