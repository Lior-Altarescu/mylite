// Compare every expression by value and JS type. Batch requests to cut socket round trips.
import assert from "node:assert/strict";
import { resolve } from "node:path";
import { MyLiteDB } from "./index.mjs";
const { default: mysql } = await import(resolve(process.argv[3]));
function* expressions() {
  for (const year of [
    1000, 1583, 1800, 1899, 1900, 1969, 1970, 1999, 2000, 2001, 2004, 2023,
    2024, 2038, 2100, 2400, 9998,
  ]) {
    for (let month = 1; month <= 12; month++) {
      for (const day of [1, 15, 28]) {
        const d =
          "'" +
          year +
          "-" +
          String(month).padStart(2, "0") +
          "-" +
          String(day).padStart(2, "0") +
          "'";
        for (const fn of [
          "DAYOFWEEK",
          "DAYOFYEAR",
          "WEEKDAY",
          "QUARTER",
          "LAST_DAY",
        ])
          yield fn + "(" + d + ")";
        yield "DATEDIFF(" + d + ",'2000-01-01')";
        yield "ADDDATE(" + d + ",31)";
        yield "SUBDATE(" + d + ",1)";
      }
    }
  }
  for (let i = -64; i <= 64; i++) {
    for (const j of [-17, -2, 0, 1, 7, 23]) {
      for (const op of ["+", "-", "*", "%", "<=>"])
        yield "(" + i + ") " + op + " (" + j + ")";
    }
  }
  for (const word of [
    "",
    "a",
    "Abc",
    "two words",
    "  a ",
    "a,b,c",
    "café",
    "東京",
    "🙂hello",
    "שָׁלוֹם",
    "𐐀✦",
    "नमस्ते",
  ]) {
    const t = "'" + word + "'";
    for (const fn of [
      "LENGTH",
      "CHAR_LENGTH",
      "BIT_LENGTH",
      "TRIM",
      "REVERSE",
      "HEX",
      "ASCII",
    ])
      yield fn + "(" + t + ")";
    for (let i = -9; i <= 9; i++) {
      yield "LEFT(" + t + "," + i + ")";
      yield "RIGHT(" + t + "," + i + ")";
      for (const len of [-1, 0, 1, 2, 10])
        yield "SUBSTRING(" + t + "," + i + "," + len + ")";
    }
  }
  for (let i = 0; i < 32; i++) {
    const doc =
      "'" +
      JSON.stringify({ id: i, items: [i, null, "v" + i], child: { n: -i } }) +
      "'";
    for (const path of [
      "$.id",
      "$.items[0]",
      "$.items[1]",
      "$.items[2]",
      "$.items[3]",
      "$.child.n",
      "$.unknown",
    ]) {
      yield "JSON_EXTRACT(" + doc + ",'" + path + "')";
      yield "JSON_TYPE(JSON_EXTRACT(" + doc + ",'" + path + "'))";
    }
  }
}
async function run(v) {
  const db = new MyLiteDB({ version: v.slice(0, v.lastIndexOf(".")) });
  const server = await mysql.createConnection({
    socketPath: resolve(process.argv[2], v + ".s"),
    user: "root",
    dateStrings: true,
    charset: "utf8mb4",
    rowsAsArray: true,
  });
  let total = 0,
    failed = 0;
  try {
    assert.equal((await server.query("SELECT VERSION()"))[0][0][0], v);
    const cases = [...expressions()];
    for (let offset = 0; offset < cases.length; offset += 48) {
      const part = cases.slice(offset, offset + 48);
      const sql = "SELECT " + part.map((e, i) => e + " AS c" + i).join(",");
      const [[expected]] = await server.query(sql);
      const [actual] = db.query(sql, [], { rowMode: "array" }).rows;
      assert.equal(actual.length, expected.length);
      for (const [i, e] of part.entries()) {
        total++;
        try {
          assert.deepEqual(actual[i], expected[i]);
        } catch {
          if (++failed <= 8) console.error(v, e, actual[i], expected[i]);
        }
      }
    }
    console.log(v, total - failed, "/", total, "scalar values matched");
    assert.equal(failed, 0);
  } finally {
    db.close();
    await server.end();
  }
}
await Promise.all(["8.4.10", "9.7.4", "26.7.0", "26.10.0"].map(run));
