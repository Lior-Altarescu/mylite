import assert from "node:assert/strict";
import { MyLiteDB } from "./index.mjs";

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  try {
    db.exec("CREATE TABLE payloads (k VARBINARY(5) PRIMARY KEY, body BINARY(5))");
    db.query("INSERT INTO payloads VALUES (X'FF00', UNHEX(?))", ["00ff81"]);
    assert.deepEqual(db.query("SELECT k, body, HEX(body) AS h FROM payloads").rows,
      [{ k: [255, 0], body: [0, 255, 129, 0, 0], h: "00FF810000" }]);
    const branch = db.fork();
    try {
      branch.query("UPDATE payloads SET body = 'abc'");
      assert.deepEqual(branch.query("SELECT body FROM payloads").rows, [{ body: "abc\0\0" }]);
      assert.deepEqual(db.query("SELECT HEX(body) AS h FROM payloads").rows, [{ h: "00FF810000" }]);
    } finally {
      branch.close();
    }
  } finally {
    db.close();
  }
}
console.log("Binary literals, fixed-width padding and fork isolation passed");
