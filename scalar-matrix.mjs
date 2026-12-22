// Compare every expression by value and JS type. Batch requests to cut socket round trips.
import assert from "node:assert/strict";
import { resolve } from "node:path";
import { MyLiteDB } from "./index.mjs";
const local = process.argv[2] === "--local";
const mysql = local ? null : (await import(resolve(process.argv[3]))).default;
const iso = (ms) => new Date(ms).toISOString().slice(0, 10);
const dayMs = 86400000;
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
        const ms = Date.UTC(year, month - 1, day);
        const dow = new Date(ms).getUTCDay();
        yield ["DAYOFWEEK(" + d + ")", dow + 1];
        yield ["DAYOFYEAR(" + d + ")", (ms - Date.UTC(year, 0, 1)) / dayMs + 1];
        yield ["WEEKDAY(" + d + ")", (dow + 6) % 7];
        yield ["QUARTER(" + d + ")", Math.ceil(month / 3)];
        yield ["LAST_DAY(" + d + ")", iso(Date.UTC(year, month, 0))];
        yield ["DATEDIFF(" + d + ",'2000-01-01')", (ms - Date.UTC(2000, 0, 1)) / dayMs];
        yield ["ADDDATE(" + d + ",31)", iso(ms + 31 * dayMs)];
        yield ["SUBDATE(" + d + ",1)", iso(ms - dayMs)];
      }
    }
  }
  for (let i = -64; i <= 64; i++) {
    for (const j of [-17, -2, 0, 1, 7, 23]) {
      const values = { "+": i + j, "-": i - j, "*": i * j || 0,
        "%": j === 0 ? null : (i % j || 0), "<=>": Number(i === j) };
      for (const [op, value] of Object.entries(values))
        yield ["(" + i + ") " + op + " (" + j + ")", value];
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
    const chars = Array.from(word);
    const bytes = Buffer.from(word);
    const values = {
      LENGTH: bytes.length, CHAR_LENGTH: chars.length, BIT_LENGTH: bytes.length * 8,
      TRIM: word.trim(), REVERSE: [...chars].reverse().join(""),
      HEX: bytes.toString("hex").toUpperCase(), ASCII: bytes[0] ?? 0,
    };
    for (const [fn, value] of Object.entries(values))
      yield [fn + "(" + t + ")", value];
    for (let i = -9; i <= 9; i++) {
      yield ["LEFT(" + t + "," + i + ")", i > 0 ? chars.slice(0, i).join("") : ""];
      yield ["RIGHT(" + t + "," + i + ")", i > 0 ? chars.slice(-i).join("") : ""];
      for (const len of [-1, 0, 1, 2, 10]) {
        const start = i > 0 ? i - 1 : chars.length + i;
        const value = start < 0 || len < 1 ? "" : chars.slice(start, start + len).join("");
        yield ["SUBSTRING(" + t + "," + i + "," + len + ")", value];
      }
    }
  }
  for (let i = 0; i < 32; i++) {
    const doc =
      "'" +
      JSON.stringify({ id: i, items: [i, null, "v" + i], child: { n: -i } }) +
      "'";
    for (const [path, value, type] of [
      ["$.id", i, "INTEGER"], ["$.items[0]", i, "INTEGER"],
      ["$.items[1]", null, "NULL"], ["$.items[2]", "v" + i, "STRING"],
      ["$.items[3]", null, null], ["$.child.n", -i || 0, "INTEGER"],
      ["$.unknown", null, null],
    ]) {
      yield ["JSON_EXTRACT(" + doc + ",'" + path + "')", value];
      yield ["JSON_TYPE(JSON_EXTRACT(" + doc + ",'" + path + "'))", type];
    }
  }
}
async function run(v) {
  const db = new MyLiteDB({ version: v.slice(0, v.lastIndexOf(".")) });
  const server = local ? null : await mysql.createConnection({
    socketPath: resolve(process.argv[2], v + ".s"),
    user: "root",
    dateStrings: true,
    charset: "utf8mb4",
    rowsAsArray: true,
  });
  let total = 0,
    failed = 0;
  try {
    if (server) assert.equal((await server.query("SELECT VERSION()"))[0][0][0], v);
    const cases = [...expressions()];
    for (let offset = 0; offset < cases.length; offset += 48) {
      const part = cases.slice(offset, offset + 48);
      const sql = "SELECT " + part.map(([e], i) => e + " AS c" + i).join(",");
      const expected = server ? (await server.query(sql))[0][0] : part.map(([, value]) => value);
      const [actual] = db.query(sql, [], { rowMode: "array" }).rows;
      assert.equal(actual.length, expected.length);
      for (const [i, [e]] of part.entries()) {
        total++;
        try {
          assert.deepEqual(actual[i], expected[i]);
        } catch {
          if (++failed <= 8) console.error(v, e, actual[i], expected[i]);
        }
      }
    }
    console.log(local ? "local fixture" : "live comparison", v, total - failed, "/", total, "scalar values matched");
    assert.equal(failed, 0);
  } finally {
    db.close();
    await server?.end();
  }
}
await Promise.all(["8.4.10", "9.7.4", "26.7.0", "26.10.0"].map(run));
