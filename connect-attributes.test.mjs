import {threadCases} from "./differential/threads.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { withServer } from "./testing.mjs";

const executable = process.env.MYLITEDB_TEST_BINARY;

async function connectionId(connection) {
  const [rows] = await connection.query("SELECT CONNECTION_ID() AS id");
  return rows[0].id;
}

async function accountAttributes(connection, processlistId) {
  const [rows] = await connection.execute(
    `SELECT ATTR_NAME AS name, ATTR_VALUE AS value, ORDINAL_POSITION AS ordinal
     FROM performance_schema.session_account_connect_attrs
     WHERE PROCESSLIST_ID = ? ORDER BY ORDINAL_POSITION`,
    [processlistId],
  );
  return rows;
}

test("connection attributes include custom values and zero-based ordinals", () =>
  withServer(async (server) => {
    const connection = await server.connect({
      connectAttributes: { test_suite: "connect-attrs", empty_value: "" },
    });
    try {
      const id = await connectionId(connection);
      const attributes = await accountAttributes(connection, id);
      assert.deepEqual(
        attributes.slice(0, 2).map((row) => row.name),
        ["_client_name", "_client_version"],
      );
      assert.deepEqual(
        attributes.map((row) => row.ordinal),
        attributes.map((_row, index) => index),
      );
      assert.equal(attributes.find((row) => row.name === "test_suite")?.value, "connect-attrs");
      assert.equal(attributes.find((row) => row.name === "empty_value")?.value, null);

      const [missing] = await connection.execute(
        `SELECT (SELECT ATTR_VALUE
                 FROM performance_schema.session_account_connect_attrs
                 WHERE PROCESSLIST_ID = ? AND ATTR_NAME = 'not_set') AS value`,
        [id],
      );
      assert.equal(missing[0].value, null);

      await connection.reset();
      let currentId = await connectionId(connection);
      let afterReset = await accountAttributes(connection, currentId);
      assert.equal(afterReset.find((row) => row.name === "test_suite")?.value, "connect-attrs");

      await connection.changeUser({ user: "root", password: server.getPassword() });
      currentId = await connectionId(connection);
      afterReset = await accountAttributes(connection, currentId);
      assert.equal(afterReset.find((row) => row.name === "test_suite")?.value, "connect-attrs");
    } finally {
      await connection.end();
    }
  }, { executable }),
);

test("session_account_connect_attrs shows same-account peers, not other accounts", () =>
  withServer(async (server) => {
    const admin = await server.connect({ connectAttributes: { who: "admin" } });
    const peer = await server.connect({ connectAttributes: { who: "peer" } });
    let other;
    try {
      await server.query("CREATE USER 'attrs_other'@'%' IDENTIFIED BY 'attrs-pass'");
      await server.query("GRANT SELECT ON ddl_test.* TO 'attrs_other'@'%'");
      other = await server.connect({
        user: "attrs_other",
        password: "attrs-pass",
        connectAttributes: { who: "other-account" },
      });
      const adminId = await connectionId(admin);
      const peerId = await connectionId(peer);
      const otherId = await connectionId(other);
      const [rows] = await admin.query(
        `SELECT DISTINCT PROCESSLIST_ID AS id
         FROM performance_schema.session_account_connect_attrs
         WHERE ATTR_NAME = 'who'`,
      );
      const visibleIds = new Set(rows.map((row) => row.id));
      assert.ok(visibleIds.has(adminId));
      assert.ok(visibleIds.has(peerId));
      assert.equal(visibleIds.has(otherId), false);

      await assert.rejects(
        other.query("SELECT * FROM performance_schema.session_connect_attrs"),
        { errno: 1142 },
      );
    } finally {
      await Promise.allSettled([admin.end(), peer.end(), other?.end()]);
    }
  }, { executable }),
);

test("thread instrumentation follows session settings, reset and revoked grants", () =>
  withServer(async server => {
    const admin = await server.connect();
    await admin.query("CREATE USER 'kill_ops'@'localhost'");
    await admin.query("GRANT SELECT ON ddl_test.* TO 'kill_ops'@'localhost'");
    const monitor = await server.connect({user:"kill_ops",password:""});
    const worker = await server.connect();
    try {
      await threadCases(admin,worker,monitor);
      await worker.query("SET sql_log_bin=OFF");
      const [rows] = await worker.query("SELECT VARIABLE_VALUE FROM performance_schema.variables_by_thread WHERE THREAD_ID=PS_CURRENT_THREAD_ID() AND VARIABLE_NAME='sql_log_bin'");
      assert.deepEqual(rows,[{VARIABLE_VALUE:"OFF"}]);
    } finally {
      await Promise.allSettled([worker.end(),monitor.end(),admin.end()]);
    }
  },{executable}));

test("thread settings track GTID ownership and disappear after disconnect", () =>
  withServer(async server => {
    const worker = await server.connect();
    const id = worker.threadId;
    const sql = "SELECT VARIABLE_NAME, VARIABLE_VALUE FROM performance_schema.variables_by_thread " +
      "WHERE THREAD_ID=PS_THREAD_ID("+id+") AND VARIABLE_NAME IN ('gtid_next','gtid_owned') ORDER BY VARIABLE_NAME";
    const gtid = "feda0123-1234-4000-a234-1234567890ab:1";
    try {
      await worker.query("SET GTID_NEXT='"+gtid+"'");
      assert.deepEqual(await server.query(sql), [
        {VARIABLE_NAME:"gtid_next",VARIABLE_VALUE:gtid},
        {VARIABLE_NAME:"gtid_owned",VARIABLE_VALUE:gtid},
      ]);
      await worker.query("ROLLBACK");
      assert.deepEqual(await server.query(sql), [
        {VARIABLE_NAME:"gtid_next",VARIABLE_VALUE:gtid},
        {VARIABLE_NAME:"gtid_owned",VARIABLE_VALUE:""},
      ]);
    } finally {
      await worker.end();
    }
    for (let i=0; i<50 && (await server.query(sql)).length; i++) {
      await new Promise(resolve=>setTimeout(resolve,10));
    }
    assert.deepEqual(await server.query(sql),[]);
    assert.deepEqual(await server.query("SELECT PS_THREAD_ID("+id+") AS id"),[{id:null}]);
  }, {executable}));

test("connection reset keeps USE and clears the previous borrower's work", async () => {
  await withServer(async server => {
    const c = await server.connect();
    try {
      const id = await connectionId(c);
      await c.query("CREATE DATABASE tenant");
      await c.query("USE tenant");
      await c.query("CREATE TABLE items(id INT PRIMARY KEY)");
      await c.query("SET @borrower = 'alice'");
      await c.query("SET autocommit = 0");
      await c.query("INSERT INTO items VALUES(1)");
      await c.reset();
      assert.equal(await connectionId(c), id);
      const [settings] = await c.query("SELECT DATABASE() AS db, @borrower AS previous_user, @@autocommit AS ac");
      assert.deepEqual(settings, [{db:"tenant", previous_user:null, ac:1}]);
      const [rows] = await c.query("SELECT * FROM items");
      assert.deepEqual(rows, []);
    } finally {
      await c.end();
    }
  }, {executable});
});
