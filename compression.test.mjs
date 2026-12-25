import { test } from "node:test";
import assert from "node:assert/strict";
import { withServer } from "mylitedb/testing";

test("mysql2 negotiates zlib and resets its sequence between commands", () =>
  withServer(async (server) => {
    const c = await server.connect({ compress: true, multipleStatements: true });
    try {
      assert.ok(c.connection.serverCapabilityFlags & 32);
      assert.ok(c.connection.config.compress);
      await c.ping();
      const payload = "abcé".repeat(40000);
      const [rows] = await c.execute("SELECT ? AS payload", [payload]);
      assert.equal(rows[0].payload.length, payload.length);
      assert.ok(rows[0].payload === payload);
      const [sets] = await c.query("SELECT 1 AS a; SELECT 2 AS b");
      assert.deepEqual(sets, [[{ a: 1 }], [{ b: 2 }]]);
      await assert.rejects(c.query("SELEC 3"), { errno: 1064 });
      await c.changeUser({ user: server.getUsername(), password: server.getPassword(), database: server.getDatabase() });
      await c.ping();
    } finally {
      await c.end();
    }
  }, { executable: process.env.MYLITEDB_TEST_BINARY }));
