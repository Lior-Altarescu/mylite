import { MyLiteDB } from "./index.mjs";
import { readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import assert from "node:assert/strict";
import { resolve } from "node:path";
const { default: mysql } = await import(resolve(process.argv[3]));
const source = readFileSync(process.argv[4]);
assert.equal(
  createHash("sha1")
    .update("blob " + source.length + "\0")
    .update(source)
    .digest("hex"),
  "feb35bae1fa630d479aa7fb7675d32556721cf5a",
);
const math = source
  .toString()
  .split("\n")
  .slice(0, 173)
  .filter((line) => /^select /i.test(line) && !/\b(from|rand)\b/i.test(line));
function* randomWrites(seed) {
  function next(n) {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return (seed >>> 8) % n;
  }
  yield "CREATE TABLE fuzz(id INT PRIMARY KEY,n INT,v VARCHAR(8))";
  yield "CREATE TABLE mirror(id INT PRIMARY KEY,n INT)";
  for (let round = 0; round < 32; round++) {
    yield "START TRANSACTION";
    for (let step = 0; step < 12; step++) {
      if (step === 5) yield "SAVEPOINT branch";
      let id = next(32),
        value = next(5) ? next(100) - 50 : "NULL",
        word = ["NULL", "'猫'", "'test'", "''"][next(4)];
      yield [
        `INSERT INTO fuzz VALUES(${id},${value},${word})`,
        `UPDATE fuzz SET v=${word},n=${value} WHERE id=${id}`,
        `DELETE FROM fuzz WHERE id=${id}`,
        `SELECT id,n,v FROM fuzz WHERE n IS NULL OR n>${value} ORDER BY id`,
        `UPDATE fuzz SET n=n+1 WHERE id<=${id}`,
      ][next(5)];
      if (step === 6)
        yield `INSERT INTO mirror SELECT id,n FROM fuzz WHERE id=${id}`;
      if (step === 8) yield `DELETE FROM mirror WHERE id<${id}`;
      if (step === 9 && next(2)) yield "ROLLBACK TO SAVEPOINT branch";
    }
    yield next(4) ? "COMMIT" : "ROLLBACK";
    yield "SELECT * FROM fuzz ORDER BY id";
    yield "SELECT * FROM mirror ORDER BY id";
    yield "SELECT f.id,f.n,m.n FROM fuzz f LEFT JOIN mirror m ON f.id=m.id ORDER BY f.id";
  }
}
for (const v of ["8.4.10", "9.7.4", "26.7.0", "26.10.0"]) {
  const c = await mysql.createConnection({
    user: "root",
    socketPath: process.argv[2] + "/" + v + ".s",
    rowsAsArray: true,
    supportBigNumbers: true,
    flags: "-IGNORE_SPACE",
  });
  const schema = "release_" + process.pid;
  await c.query("CREATE DATABASE " + schema);
  const db = new MyLiteDB({ version: v.slice(0, v.lastIndexOf(".")) });
  try {
    await c.query("USE " + schema);
    for (const [phase, sqls] of Object.entries({
      diagnostics: [
        "CREATE TABLE short_text(id INT PRIMARY KEY,v VARCHAR(2) NOT NULL)",
        "INSERT INTO short_text VALUES(1,NULL)",
        "INSERT INTO short_text VALUES(1,'abcd')",
        "SET SESSION sql_mode=''",
        "INSERT INTO short_text VALUES(1,'abcd'),(2,'猫ab')",
        "SHOW WARNINGS",
        "SELECT @@warning_count",
        "SHOW WARNINGS",
        "SELECT * FROM short_text ORDER BY id",
        "SET sql_mode='STRICT_ALL_TABLES'",
        "SELECT @@sql_mode",
        "UPDATE short_text SET v='too long'",
        "SET sql_mode=DEFAULT",
        "SELECT @@sql_mode",
        "SELECT missing FROM short_text",
        "SELECT * FROM missing",
        "INSERT INTO short_text VALUES(1,'a')",
      ],
      profile: [
        "SELECT VERSION(),@@version,@@version_comment",
        "SELECT @@version_compile_os,@@version_compile_machine,@@version_compile_zlib",
        "SELECT @@version_with_update",
        "SELECT VERSION_WITH_UPDATE()",
        "SHOW VARIABLES LIKE 'version_with_update'",
        "SELECT @@max_allowed_packet,@@wait_timeout",
      ],
      ddl: [
        "CREATE TABLE parent(id INT PRIMARY KEY,code VARCHAR(20) UNIQUE)",
        "CREATE TABLE c1(x INT, FOREIGN KEY(x) REFERENCES parent(id) ON DELETE SET NULL ON DELETE CASCADE)",
        "CREATE TABLE c2(x TIMESTAMP,y TIMESTAMP AS (x) ON UPDATE CURRENT_TIMESTAMP)",
        "CREATE TABLE c3(x TIMESTAMP,y TIMESTAMP AS (x) STORED ON UPDATE CURRENT_TIMESTAMP)",
        "CREATE TABLE c4(x JSON) ENGINE=MEMORY",
        "CREATE TABLE c5(x INT REFERENCES parent(id) ON DELETE SET DEFAULT,CHECK(x>0))",
        "CREATE TABLE c6(a TEXT) ENGINE=MEMORY",
        "CREATE TABLE c7(x VARCHAR(20) CHARSET latin1 REFERENCES parent(code))",
        "CREATE TABLE c8(x INT REFERENCES parent(id) ON DELETE SET DEFAULT)",
      ],
      math,
      fuzz: randomWrites(Number(process.env.SEED ?? 0x25730)),
    })) {
      let count = 0,
        failed = 0;
      for (const sql of sqls) {
        let a, b;
        try {
          const [r] = await c.query(sql);
          a = Array.isArray(r) ? r : r.affectedRows;
        } catch (e) {
          a = [e.errno, e.sqlState];
        }
        try {
          const r = db.query(sql, [], { rowMode: "array" });
          b = r.rows ?? r.affectedRows;
        } catch (e) {
          b = [e.errno ?? e.message, e.sqlState];
        }
        try {
          if (phase === "math" && Array.isArray(a[0])) {
            assert.equal(b[0].length, a[0].length);
            for (const [j, x] of a[0].entries()) {
              const y = b[0][j];
              if (
                (typeof x === "string" && /^-?\d{16,}$/.test(x)) ||
                x === null ||
                y === null ||
                (sql.toLowerCase().includes("format(") && typeof x === "string")
              )
                assert.equal(y, x);
              else assert(Math.abs(+x - +y) < 1e-10);
            }
          } else assert.deepEqual(b, a);
          count++;
        } catch {
          if (++failed < 8)
            console.error(v, phase, sql, JSON.stringify(a), JSON.stringify(b));
          process.exitCode = 1;
        }
      }
      console.log(v, phase, count, "passed", failed, "failed");
    }
  } finally {
    db.close();
    await c.query("DROP DATABASE " + schema);
    await c.end();
  }
}
