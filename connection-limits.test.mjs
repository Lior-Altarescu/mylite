import { test } from "node:test";
import assert from "node:assert/strict";
import { withServer } from "mylitedb/testing";
import { connectionLimits } from "./differential/limits.mjs";

test("live account connection limits take precedence over the global fallback", async () => {
  await withServer(async server => {
    const admin = await server.connect();
    try {
      assert.deepEqual(await connectionLimits(admin, user => server.connect({ user, password: "" })), {
        metadata: [{ max_user_connections: 1 }],
        initial: [{ per_account: 1, fallback: 0 }],
        accountError: [1226, "42000"],
        reset: [{ per_account: 0, fallback: 0 }],
        inherited: [{ per_account: 1, fallback: 1 }],
        globalError: [1203, "42000"],
        override: [{ per_account: 3, fallback: 1 }],
      });
    } finally {
      await admin.end();
    }
  }, { executable: process.env.MYLITEDB_TEST_BINARY });
});
