import { test } from "node:test";
import assert from "node:assert/strict";
import { withServer } from "mylitedb/testing";

const executable = process.env.MYLITEDB_TEST_BINARY;

test("changeUser checks new credentials, rolls back, resets privileges and keeps connection ID", () =>
  withServer(async (server) => {
    await server.query("CREATE TABLE ledger(id INT)");
    await server.query("CREATE USER 'reader'@'%' IDENTIFIED BY 'fixture'");
    await server.query("GRANT SELECT ON ddl_test.* TO 'reader'@'%'");
    const client = await server.connect();
    try {
      await client.query("SET SESSION max_execution_time=123");
      await client.beginTransaction();
      await client.query("INSERT INTO ledger VALUES(1)");
      await client.changeUser({ user: "reader", password: "fixture", database: "ddl_test" });
      assert.deepEqual((await client.query("SELECT CURRENT_USER() AS u, CONNECTION_ID() AS id, @@max_execution_time AS ms"))[0],
        [{ u: "reader@%", id: client.threadId, ms: 0 }]);
      assert.deepEqual((await client.query("SELECT * FROM ledger"))[0], []);
      await assert.rejects(client.query("INSERT INTO ledger VALUES(2)"), { errno: 1142 });
      await client.changeUser({ user: server.getUsername(), password: server.getPassword(), database: "ddl_test" });
      await client.query("INSERT INTO ledger VALUES(3)");
      assert.deepEqual(await server.query("SELECT * FROM ledger"), [{ id: 3 }]);
    } finally {
      await client.end();
    }
  }, { executable }));

test("changeUser rejects a wrong password and a forbidden database", () =>
  withServer(async (server) => {
    await server.query("CREATE USER 'visitor'@'%' IDENTIFIED BY 'fixture'");
    for (const [password, errno] of [["wrong", 1045], ["fixture", 1044]]) {
      const client = await server.connect();
      try {
        await assert.rejects(client.changeUser({ user: "visitor", password, database: "ddl_test" }), { errno });
      } finally {
        await client.end().catch(() => {});
      }
    }
  }, { executable }));
