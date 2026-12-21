import assert from "node:assert/strict";
import { resolve } from "node:path";
import { MyLite } from "./index.mjs";
const { default: mysql } = await import(resolve(process.argv[3]));
const phases = {
  31: [
    "CREATE TABLE src(id INT PRIMARY KEY,n INT,tag VARCHAR(16))",
    "INSERT INTO src VALUES(1,10,'one'),(2,20,'two'),(3,NULL,'three')",
    "CREATE TABLE dst(id INT PRIMARY KEY,n INT,tag VARCHAR(16))",
    [
      "INSERT INTO dst(tag,id,n) SELECT tag,id,n+? FROM src WHERE id<=? ORDER BY id",
      [5, 2],
    ],
    "INSERT INTO dst SELECT id+10,n,tag FROM dst",
    "INSERT INTO dst SELECT * FROM src WHERE id=99",
    "INSERT INTO dst SELECT n FROM src WHERE id=99",
    "INSERT INTO dst SELECT * FROM src ORDER BY id DESC",
    "SELECT * FROM dst ORDER BY id",
    "START TRANSACTION",
    "INSERT INTO dst SELECT 99,SUM(n),'total' FROM src",
    "SELECT * FROM dst WHERE id=99",
    "ROLLBACK",
    "SELECT * FROM dst ORDER BY id",
  ],
  32: [
    "CREATE TABLE inventory(id INT PRIMARY KEY,code VARCHAR(8) UNIQUE,qty INT)",
    "INSERT INTO inventory VALUES(1,'one',1),(2,'two',2)",
    "INSERT IGNORE INTO inventory VALUES(1,'unused',9),(3,'three',3)",
    "SHOW WARNINGS",
    "INSERT IGNORE INTO inventory VALUES(5,'TWO',9),(6,NULL,1),(7,NULL,2)",
    "SELECT @@warning_count",
    "SELECT * FROM inventory ORDER BY id",
    "START TRANSACTION",
    "REPLACE INTO inventory VALUES(1,'two',5)",
    "SELECT * FROM inventory ORDER BY id",
    "ROLLBACK",
    "REPLACE INTO inventory VALUES(3,'three',7)",
    "REPLACE INTO inventory VALUES(9,'nine',9)",
    "INSERT IGNORE INTO inventory SELECT id,tag,n FROM src",
    "SELECT * FROM inventory ORDER BY id",
  ],
  33: [
    "INSERT IGNORE INTO inventory VALUES(1,'one',8) ON DUPLICATE KEY UPDATE code='two'",
    "SELECT @@warning_count",
    "INSERT INTO inventory VALUES(1,'one',5) ON DUPLICATE KEY UPDATE qty=qty+VALUES(qty)",
    "SHOW WARNINGS",
    "SELECT * FROM inventory WHERE id=1",
    "INSERT INTO inventory VALUES(1,'one',6) ON DUPLICATE KEY UPDATE qty=VALUES(qty)",
    "INSERT INTO inventory VALUES(12,'one',8),(13,'abc',4) AS incoming ON DUPLICATE KEY UPDATE qty=incoming.qty",
    "SELECT * FROM inventory ORDER BY id",
    [
      "INSERT INTO inventory VALUES(?,?,?) ON DUPLICATE KEY UPDATE qty=qty+?",
      [1, "one", 13, 2],
    ],
    "START TRANSACTION",
    "INSERT INTO inventory VALUES(2,'two',3) ON DUPLICATE KEY UPDATE qty=qty+1,code='ONE'",
    "INSERT INTO inventory VALUES(13,'abc',4) ON DUPLICATE KEY UPDATE qty=99",
    "ROLLBACK",
    "SELECT * FROM inventory ORDER BY id",
  ],
  34: [
    "CREATE TABLE bounds_test(id INT AUTO_INCREMENT PRIMARY KEY,n TINYINT)",
    "SET SESSION sql_mode='STRICT_TRANS_TABLES,NO_AUTO_VALUE_ON_ZERO'",
    "SELECT @@session.sql_mode",
    "INSERT INTO bounds_test VALUES(0,1),(NULL,2)",
    "INSERT INTO bounds_test(n) VALUES(128)",
    "SHOW ERRORS",
    "SHOW COUNT(*) ERRORS",
    "SELECT @@error_count",
    "INSERT IGNORE INTO bounds_test(n) VALUES(200),(-200)",
    "SHOW COUNT(*) WARNINGS",
    "SHOW WARNINGS LIMIT 1,1",
    "SHOW WARNINGS LIMIT 1",
    "SHOW ERRORS",
    "SELECT n FROM bounds_test ORDER BY id",
    "SET sql_mode=''",
    "UPDATE bounds_test SET n=-300 WHERE id=0",
    "SHOW WARNINGS",
    "SELECT id,n FROM bounds_test WHERE id<=1 ORDER BY id",
    "SET sql_mode=DEFAULT",
  ],
  35: [
    "SELECT @@collation_connection",
    "SET NAMES utf8mb4 COLLATE utf8mb4_unicode_ci",
    "SELECT @@collation_connection,'æ'='ae','ø'='o','œ'='oe'",
    "SET NAMES utf8mb4 COLLATE utf8mb4_bin",
    "SELECT 'é'='e','A' LIKE 'a'",
    "SET NAMES utf8mb4 COLLATE utf8mb4_0900_ai_ci",
    "SELECT 'ß' LIKE '_','ß' LIKE 'ss','ss' LIKE 'ß','straße'='STRASSE','é' LIKE 'e'",
    "SELECT 'æ'='ae','ø'='o','ł'='l','œ'='oe','đ'='d','Æ' LIKE 'AE'",
    "SELECT 'a'='A','cat' IN ('CAT','dog'),NULLIF('YES','yes')",
    "SELECT 'a_c' LIKE 'a!_c' ESCAPE '!','abc' LIKE 'a!_c' ESCAPE '!'",
    "SELECT '100%' LIKE '100#%' ESCAPE '#','a!c' NOT LIKE 'a!!c' ESCAPE '!'",
    "SELECT 'A' COLLATE utf8mb4_bin LIKE 'a','é' COLLATE utf8mb4_0900_as_ci='e'",
    "CREATE TABLE labels(id INT PRIMARY KEY,name VARCHAR(25) UNIQUE)",
    "INSERT INTO labels VALUES(1,'Straße'),(2,'Søren'),(3,'Émile')",
    "INSERT INTO labels VALUES(4,'soren')",
    "SELECT id FROM labels WHERE name='soren'",
    "SELECT id FROM labels WHERE name LIKE 'Stra_e'",
    "SELECT id FROM labels WHERE name LIKE 'E%' ORDER BY id",
  ],
  36: [
    "CREATE TABLE stock_items(id INT PRIMARY KEY,name VARCHAR(50) NOT NULL)",
    "ALTER TABLE stock_items ADD COLUMN qty INT NOT NULL DEFAULT 3",
    "CREATE UNIQUE INDEX stock_name ON stock_items(name)",
    "SHOW FULL COLUMNS FROM stock_items",
    "SHOW INDEX FROM stock_items",
    "SHOW INDEXES IN stock_items",
    "SHOW KEYS FROM stock_items",
    "DROP INDEX stock_name ON stock_items",
    "SHOW INDEX FROM stock_items",
    "ALTER TABLE stock_items DROP COLUMN qty",
    "RENAME TABLE stock_items TO stock_archive",
    "DROP TABLE stock_archive",
  ],
};
for (const v of ["9.7.4", "26.7.0", "26.10.0"]) {
  const conn = await mysql.createConnection({
    socketPath: process.argv[2] + "/" + v + ".s",
    user: "root",
    charset: "utf8mb4_0900_ai_ci",
    rowsAsArray: true,
    flags: "-IGNORE_SPACE,-FOUND_ROWS",
  });
  const schema = "changes_" + process.pid;
  const db = new MyLite({ version: v.slice(0, v.lastIndexOf(".")) });
  await conn.query("CREATE DATABASE " + schema);
  try {
    await conn.query("USE " + schema);
    for (const [phase, queries] of Object.entries(phases)) {
      let matched = 0;
      for (const spec of queries) {
        const [sql, args] = Array.isArray(spec) ? spec : [spec, []];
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
    await conn.query("DROP DATABASE " + schema);
    await conn.end();
  }
}
