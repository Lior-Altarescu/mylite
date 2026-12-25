import { test } from "node:test";
import assert from "node:assert/strict";
import { withServer } from "./testing.mjs";

const executable = process.env.MYLITEDB_TEST_BINARY;

test("single-byte introducers, conversions and collation weights", () =>
  withServer(async (server) => {
    const db = await server.connect();
    try {
      for (const [cs, hex, text, mode] of [
        ["cp1251", "CFF0E8E2E5F2", "Привет", "cp1251_general_ci"],
        ["koi8r", "F0D2C9D7C5D4", "Привет", "koi8r_general_ci"],
        ["latin2", "A1B1", "Ąą", "latin2_general_ci"],
        ["latin5", "DDFD", "İı", "latin5_turkish_ci"],
        ["cp850", "82", "é", "cp850_general_ci"],
        ["hebrew", "E0E1", "אב", "hebrew_general_ci"],
        ["greek", "C1E1", "Αα", "greek_general_ci"],
        ["tis620", "A1", "ก", "tis620_thai_ci"],
      ]) {
        const literal = `_${cs} X'${hex}'`;
        const [rows] = await db.query(`SELECT CONVERT(${literal} USING utf8mb4) AS decoded,
          HEX(CONVERT(${literal} USING binary)) AS bytes_in,
          COLLATION(${literal}) AS mode_name, LENGTH(${literal}) AS n`);
        assert.deepEqual(rows, [{ decoded: text, bytes_in: hex, mode_name: mode, n: hex.length / 2 }]);
        const [prepared] = await db.execute(`SELECT HEX(CONVERT(? USING ${cs})) AS bytes_out`, [text]);
        assert.deepEqual(prepared, [{ bytes_out: hex }]);
      }
      const [rows] = await db.query(`SELECT
        _latin1 X'C5' > _latin1 'Z' AS swedish,
        _latin1 X'C5' = _latin1 'A' AS accent,
        _cp1251 X'C0' = _cp1251 X'E020' AS padded,
        _cp1251 X'C0' LIKE _cp1251 X'E0' AS folded,
        _cp1251 X'C0' COLLATE cp1251_general_cs = _cp1251 X'E0' AS case_match,
        _cp1251 X'C0' COLLATE cp1251_bin < _cp1251 X'E0' AS byte_ordered,
        _latin5 'I' = _latin5 X'FD' AS turkish`);
      assert.deepEqual(rows, [{ swedish: 1, accent: 0, padded: 1, folded: 1, case_match: 0, byte_ordered: 1, turkish: 1 }]);
    } finally {
      await db.end();
    }
  }, { executable }),
);
