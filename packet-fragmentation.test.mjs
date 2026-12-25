import { test } from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { withServer } from "./testing.mjs";

const executable = process.env.MYLITEDB_TEST_BINARY;
const MAX_PACKET = 0xffffff;
const CLIENT_MAX_PACKET = 64 * 1024 * 1024;

function digest(value) {
  return createHash("sha256").update(value).digest("hex");
}

test("binary repeat can return a 64 MiB value with stable metadata", async () =>
  withServer(async server => {
    const connection = await server.connect({ supportBigNumbers: true });
    try {
      const [rows, fields] = await connection.execute("SELECT REPEAT(X'FF00',33554432) AS payload");
      assert.equal(rows[0].payload.length, 64 * 1024 * 1024);
      assert.equal(digest(rows[0].payload), "c4602584eb490302dbde7a62967d5a8bffcec3b2908e028410237966312f16af");
      assert.deepEqual(
        [fields[0].columnType, fields[0].columnLength, fields[0].flags],
        [251, 16777216, 128],
      );
      assert.deepEqual((await connection.execute("SELECT 7 AS n"))[0], [{ n: 7 }]);
    } finally {
      await connection.end();
    }
  }, { executable }));

test("classic protocol continues prepared parameter and result packets", async () =>
  withServer(async (server) => {
    const connection = await server.connect({
      supportBigNumbers: true,
    });
    try {
      // Run all sizes on the same connection so the small query also checks
      // that the packet sequence is reset after a continued command/result.
      // COM_STMT_EXECUTE has 20 bytes of framing around this one-byte-value
      // parameter (command, statement id, flags, iteration, null bitmap,
      // type, parameter count, empty name, and length-encoded size). The binary result row adds 6 bytes.
      // Include exact packet size and one byte over for both directions.
      const lengths = [
        MAX_PACKET - 20,
        MAX_PACKET - 19,
        MAX_PACKET - 6,
        MAX_PACKET - 5,
        MAX_PACKET + 1,
      ];
      for (const length of lengths) {
        assert.ok(length < CLIENT_MAX_PACKET);
        const value = Buffer.alloc(length, 0x61);
        const [rows] = await connection.execute("SELECT ? AS payload", [value]);
        const actual = rows[0].payload;
        assert.equal(actual.length, length, `result length for ${length} bytes`);
        assert.equal(digest(actual), digest(value), `result bytes for ${length} bytes`);
        const [small] = await connection.execute("SELECT 7 AS n");
        assert.equal(small[0].n, 7, `connection usable after ${length} bytes`);
      }
    } finally {
      await connection.end();
    }
  }, { executable }),
);
