import { MyLiteDB } from "./index.mjs";
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  const { sql, accepted } = JSON.parse(
    readFileSync(new URL("./strict-" + version + ".json", import.meta.url)),
  );
  const gaps = [];
  for (const [i, statement] of sql.entries()) {
    let error;
    try {
      db.query(statement);
    } catch (e) {
      if (!e.isSqlError) throw e;
      error = e.message;
    }
    if (Boolean(error) === accepted.includes("strict_" + i))
      gaps.push([statement, error]);
  }
  console.log(
    version,
    sql.length - gaps.length,
    "/",
    sql.length,
    "strict DDL outcomes matched",
  );
  if (gaps.length) console.log(gaps.slice(0, 6));
  assert.equal(gaps.length, 0);
  db.close();
}
const db = new MyLiteDB();
db.exec(
  "CREATE TABLE values_test(a INT,b INT DEFAULT(a*2), c INT GENERATED ALWAYS AS (a DIV 2), d INT AS (CASE WHEN a>0 THEN a ELSE 0 END), e DECIMAL(10,2) AS (ROUND(a/3,2))); INSERT INTO values_test(a) VALUES(11),(-11)",
);
assert.deepEqual(db.query("SELECT * FROM values_test ORDER BY a DESC").rows, [
  { a: 11, b: 22, c: 5, d: 11, e: "3.67" },
  { a: -11, b: -22, c: -5, d: 0, e: "-3.67" },
]);
assert.deepEqual(
  db.query("SELECT SUM(e) AS s, AVG(e) AS a FROM values_test").rows,
  [{ s: "0.00", a: "0.000000" }],
);
db.close();
