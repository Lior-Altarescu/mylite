import { test } from "node:test";
import assert from "node:assert/strict";
import * as helpers from "mylitedb/testing";

test("KILL QUERY interrupts a wait and preserves its connection", async () => {
  await helpers.withServer(async (server) => {
    const waiting = await server.connect();
    try {
      const [{ g }] = await server.query("SELECT @@global.server_uuid AS g");
      const impossible = `${g}:999999`;
      const interrupted = assert.rejects(waiting.query(
        `SELECT WAIT_FOR_EXECUTED_GTID_SET('${impossible}',10)`,
      ), { errno: 1317 });
      await new Promise((resolve) => setTimeout(resolve, 80));
      await server.query(`KILL QUERY ${waiting.threadId}`);
      await interrupted;
      assert.equal((await waiting.query("SELECT 7 AS n"))[0][0].n, 7);
    } finally {
      await waiting.end();
    }
  }, { executable: process.env.MYLITEDB_TEST_BINARY });
});

test("KILL cannot cross node boundaries", async () => {
  await helpers.withCluster(async ({ primary, replicas: [replica] }) => {
    const victim = await replica.connect();
    try {
      await assert.rejects(primary.query(`KILL CONNECTION ${victim.threadId}`), { errno: 1094 });
      assert.equal((await victim.query("SELECT 1 AS n"))[0][0].n, 1);
    } finally {
      await victim.end();
    }
  }, { executable: process.env.MYLITEDB_TEST_BINARY });
});

test("KILL CONNECTION requires privilege and rolls back the target", async () => {
  await helpers.withServer(async (server) => {
    const password = "kill-test-password";
    await server.query("CREATE TABLE kill_rows(id INT)");
    await server.query("CREATE USER 'limited'@'%' IDENTIFIED BY ?", [password]);
    await server.query("GRANT SELECT ON *.* TO 'limited'@'%' ");
    const victim = await server.connect();
    const limited = await server.connect({ user: "limited", password });
    try {
      await victim.beginTransaction();
      await victim.query("INSERT INTO kill_rows VALUES (1)");
      await assert.rejects(limited.query(`KILL CONNECTION ${victim.threadId}`), { errno: 1095 });
      await server.query(`KILL ${victim.threadId}`);
      await assert.rejects(victim.query("SELECT 1"));
      assert.deepEqual(await server.query("SELECT * FROM kill_rows"), []);
    } finally {
      await limited.end();
      await victim.end().catch(() => {});
    }
  }, { executable: process.env.MYLITEDB_TEST_BINARY });
});

test("KILL CONNECTION releases table locks on the wire", async () => {
  await helpers.withServer(async (server) => {
    await server.query("CREATE TABLE held(id INT)");
    const owner = await server.connect();
    try {
      await owner.query("LOCK TABLES held WRITE");
      await assert.rejects(server.query("SELECT * FROM held"), { errno: 1205 });
      await server.query(`KILL CONNECTION ${owner.threadId}`);
      await server.query("INSERT INTO held VALUES (1)");
      assert.deepEqual(await server.query("ANALYZE TABLE held"), [
        { Table: "ddl_test.held", Op: "analyze", Msg_type: "status", Msg_text: "OK" },
      ]);
    } finally {
      await owner.end().catch(() => {});
    }
  }, { executable: process.env.MYLITEDB_TEST_BINARY });
});

test("KILL respects session ownership and SYSTEM_USER", async () => {
  await helpers.withServer(async (server) => {
    await server.query("CREATE USER 'app'@'%'");
    await server.query("GRANT SELECT ON ddl_test.* TO 'app'@'%'");
    await server.query("CREATE USER 'ops'@'%'");
    await server.query("GRANT SELECT ON ddl_test.* TO 'ops'@'%'");
    await server.query("GRANT CONNECTION_ADMIN ON *.* TO 'ops'@'%'");
    const connect = user => server.connect({ user, password: "" });
    const app = await connect("app"), peer = await connect("app"), ops = await connect("ops");
    const admin = await server.connect();
    try {
      await app.query(`KILL QUERY ${peer.threadId}`);
      await assert.rejects(app.query(`KILL QUERY ${ops.threadId}`), { errno: 1095 });
      await assert.rejects(app.query("KILL QUERY 4294967294"), { errno: 1094 });
      await assert.rejects(ops.query(`KILL QUERY ${admin.threadId}`), { errno: 1095 });
      await ops.query(`KILL QUERY ${app.threadId}`);
      await app.query(`KILL CONNECTION ${peer.threadId}`);
      await assert.rejects(peer.query("SELECT 1"));
    } finally {
      await Promise.allSettled([app.end(), peer.end(), ops.end(), admin.end()]);
    }
  }, { executable: process.env.MYLITEDB_TEST_BINARY });
});
