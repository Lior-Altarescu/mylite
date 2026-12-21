import { test } from "node:test";
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { MyLiteDBServer } from "mylitedb/server";
import * as helpers from "mylitedb/testing";
const executable = process.env.MYLITEDB_TEST_BINARY;
const withServer = (fn, options) =>
  helpers.withServer(fn, { executable, ...options });
const withCluster = (fn, options) =>
  helpers.withCluster(fn, { executable, ...options });
import { MyLiteDB } from "mylitedb";
test("8.4 floor", async () => {
  assert.throws(() => new MyLiteDB({ version: "8.0" }));
  await assert.rejects(MyLiteDBServer.start({ version: "8.0" }));
  const db = new MyLiteDB({ version: "8.4" });
  const s = db.session();
  try {
    db.exec(
      "CREATE USER 'alice'@'%'; GRANT SELECT ON ddl_test.* TO 'alice'@'%'; SET GLOBAL sync_binlog=15",
    );
    assert.equal(s.query("SELECT @@global.sync_binlog AS n").rows[0].n, 15);
    assert.equal(
      s.query("SELECT User FROM mysql.user WHERE User='alice'").rows.length,
      1,
    );
    assert.equal(s.query("SHOW GRANTS FOR 'alice'@'%'").rows.length, 2);
  } finally {
    s.close();
    db.close();
  }
});
for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " TCP credentials, catalog and prepared permissions", () =>
    withServer(
      async (server) => {
        const admin = (sql, args) => server.query(sql, args);
        const password = randomBytes(16).toString("hex");
        const credentials = { user: "reader", password };
        await assert.rejects(server.connect({ password }), { errno: 1045 });
        await admin("CREATE USER 'reader'@'%' IDENTIFIED BY ?", [password]);
        await admin("GRANT SELECT, INSERT ON app.* TO 'reader'@'%'");
        await admin("CREATE TABLE t(id INT PRIMARY KEY)");
        const c = await server.connect(credentials);
        try {
          await c.execute("INSERT INTO t VALUES(?)", [1]);
          assert.equal((await c.execute("SELECT * FROM t"))[0][0].id, 1);
          await assert.rejects(c.query("SELECT * FROM mysql.user"), {
            errno: 1142,
          });
          await assert.rejects(c.query("SET GLOBAL read_only=1"), {
            errno: 1227,
          });
          await c.beginTransaction();
          await c.query("SELECT * FROM t");
          assert.equal(
            (
              await admin(
                "SELECT trx_mysql_thread_id FROM information_schema.innodb_trx",
              )
            )[0].trx_mysql_thread_id,
            c.threadId,
          );
          await c.rollback();
          assert.equal(
            (await admin("SELECT * FROM information_schema.innodb_trx")).length,
            0,
          );
          assert.equal(
            (
              await admin(
                "SELECT * FROM performance_schema.threads WHERE PROCESSLIST_USER='reader'",
              )
            ).length,
            1,
          );
          await admin("SET GLOBAL read_only=ON");
          await assert.rejects(c.execute("INSERT INTO t VALUES(?)", [2]), {
            errno: 1290,
          });
          await admin("SET GLOBAL read_only=OFF");
          await admin("REVOKE SELECT ON app.* FROM 'reader'@'%'");
          await assert.rejects(c.execute("SELECT * FROM t"), { errno: 1142 });
          await admin("ALTER USER 'reader'@'%' IDENTIFIED BY ?", [
            password + "x",
          ]);
          await assert.rejects(server.connect(credentials), { errno: 1045 });
          const rotated = await server.connect({
            ...credentials,
            password: password + "x",
          });
          await rotated.end();
          await admin("DROP USER 'reader'@'%'");
          await assert.rejects(
            server.connect({ ...credentials, password: password + "x" }),
            { errno: 1045 },
          );
        } finally {
          await c.end();
        }
      },
      { database: "app", version },
    ),
  );
  test(version + " rollback, pause, catch up, source change, promotion", () =>
    withCluster(
      async (cluster) => {
        const {
          primary: p,
          replicas: [a, b],
        } = cluster;
        await p.query("CREATE TABLE t(id INT PRIMARY KEY)");
        await p.query("BEGIN");
        await p.query("INSERT INTO t VALUES(1)");
        assert.deepEqual(await a.query("SELECT * FROM t"), []);
        await p.query("ROLLBACK");
        await a.stopReplication();
        await p.query("BEGIN");
        await p.query("INSERT INTO t VALUES (2)");
        await p.query("SAVEPOINT here");
        await p.query("INSERT INTO t VALUES (3)");
        await p.query("ROLLBACK TO SAVEPOINT here");
        await p.query("COMMIT");
        assert.deepEqual(await b.query("SELECT * FROM t"), [{ id: 2 }]);
        assert.deepEqual(await a.query("SELECT * FROM t"), []);
        await assert.rejects(
          cluster.waitForReplication({ timeout: 10 }),
          /timeout/,
        );
        await assert.rejects(cluster.promote(0), /stale/);
        await a.query(
          "CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1', SOURCE_PORT=?, SOURCE_AUTO_POSITION=1",
          [b.port],
        );
        await a.startReplication();
        await cluster.waitForReplication();
        assert.deepEqual(await a.query("SELECT * FROM t"), [{ id: 2 }]);
        await assert.rejects(a.query("INSERT INTO t VALUES(4)"), {
          errno: 1290,
        });
        await cluster.promote(1);
        assert.equal(cluster.primary, b);
        await b.query("INSERT INTO t VALUES(4)");
        await cluster.waitForReplication();
        await assert.rejects(p.query("DELETE FROM t"), { errno: 1290 });
        assert.equal((await b.query("SHOW REPLICAS")).length, 2);
        assert.deepEqual(await p.query("SELECT * FROM t ORDER BY id"), [
          { id: 2 },
          { id: 4 },
        ]);
      },
      { version, replicas: 2 },
    ),
  );
}
test("co-primary replication and divergent histories", () =>
  withCluster(
    async ({ primary: p, replicas: [r] }) => {
      await p.query("CREATE TABLE t(id INT PRIMARY KEY)");
      await r.query("INSERT INTO t VALUES(1)");
      assert.deepEqual(await p.query("SELECT * FROM t"), [{ id: 1 }]);
      await r.stopReplication();
      await p.query("INSERT INTO t VALUES(2)");
      await r.query("INSERT INTO t VALUES(3)");
      await r.startReplication();
      assert.equal((await r.query("SHOW REPLICA STATUS"))[0].Last_Errno, 1236);
      assert.deepEqual(await r.query("SELECT * FROM t ORDER BY id"), [
        { id: 1 },
        { id: 3 },
      ]);
    },
    { coPrimary: true },
  ));

test("source credentials, live replication metadata and open writers during promotion", () =>
  withCluster(async (cluster) => {
    const {
      primary: p,
      replicas: [r],
    } = cluster;
    const pass = randomBytes(12).toString("hex");
    await p.query("CREATE USER 'sync'@'%' IDENTIFIED BY ?", [pass]);
    await p.query("GRANT REPLICATION SLAVE ON *.* TO 'sync'@'%'");
    await r.stopReplication();
    const source =
      "CHANGE REPLICATION SOURCE TO SOURCE_HOST='localhost',SOURCE_PORT=?,SOURCE_USER='sync', SOURCE_PASSWORD=?";
    await assert.rejects(r.query(source, [p.port, pass + "x"]), {
      errno: 1045,
    });
    await r.query(source, [p.port, pass]);
    const status =
      "SELECT SERVICE_STATE FROM performance_schema.replication_connection_status";
    assert.equal((await r.query(status))[0].SERVICE_STATE, "OFF");
    await r.startReplication();
    assert.equal((await r.query(status))[0].SERVICE_STATE, "ON");
    await p.query("CREATE TABLE t (id INT PRIMARY KEY)");
    await p.query("START TRANSACTION");
    await p.query("INSERT INTO t VALUES(1)");
    await cluster.promote(0);
    await assert.rejects(p.query("COMMIT"), { errno: 1290 });
    await p.query("ROLLBACK");
    assert.deepEqual(await r.query("SELECT * FROM t"), []);
  }));

test("Jest and Vitest callback cleanup closes the listener on exceptions", async () => {
  let options;
  await assert.rejects(
    withServer(async (s) => {
      options = s.connectionOptions;
      throw Error("fixture failed");
    }),
    /fixture failed/,
  );
  const { default: mysql } = await import("mysql2/promise");
  await assert.rejects(mysql.createConnection(options), {
    code: "ECONNREFUSED",
  });
});

test("GTID sets, delayed application and separate receiver control", () =>
  withCluster(async (cluster) => {
    const {
      primary: p,
      replicas: [r],
    } = cluster;
    await p.query("CREATE TABLE events(id INT PRIMARY KEY)");
    const [source] = await p.query("SELECT @@server_uuid AS id");
    const before = (await r.query("SELECT @@global.gtid_executed AS g"))[0].g;
    assert.equal(before, source.id + ":1");
    await r.setReplicationLag(220);
    await p.query("INSERT INTO events VALUES(1)");
    const after = (await p.query("SELECT @@global.gtid_executed AS g"))[0].g;
    assert.equal(
      (await p.query("SELECT GTID_SUBTRACT(?,?) AS diff", [after, before]))[0]
        .diff,
      source.id + ":2",
    );
    assert.equal(
      (
        await r.query("SELECT GTID_SUBSET(?,@@global.gtid_executed) AS ok", [
          after,
        ])
      )[0].ok,
      0,
    );
    assert.deepEqual(await r.query("SELECT * FROM events"), []);
    await cluster.waitForReplication();
    assert.deepEqual(await r.query("SELECT * FROM events"), [{ id: 1 }]);
    await r.setReplicationLag(0);
    await r.query("STOP REPLICA SQL_THREAD");
    await p.query("INSERT INTO events VALUES(2)");
    const [status] = await r.query("SHOW REPLICA STATUS");
    assert.equal(status.Replica_IO_Running, "Yes");
    assert.ok(status.Read_Source_Log_Pos > status.Exec_Source_Log_Pos);
    await r.query("STOP REPLICA IO_THREAD");
    await r.query("START REPLICA SQL_THREAD");
    assert.equal((await r.query("SELECT COUNT(*) AS n FROM events"))[0].n, 2);
    await p.query("INSERT INTO events VALUES (3)");
    assert.equal((await r.query("SELECT COUNT(*) AS n FROM events"))[0].n, 2);
    await r.query("START REPLICA IO_THREAD");
    await cluster.waitForReplication();
    assert.equal((await r.query("SELECT COUNT(*) AS n FROM events"))[0].n, 3);
  }));

for (const version of ["8.4", "9.7", "26.7", "26.10"])
  test(version + " disconnect, partition, promotion and restart", () =>
    withCluster(
      async (cluster) => {
        const {
          primary: p,
          replicas: [r, other],
        } = cluster;
        await p.query("CREATE TABLE t(id INT PRIMARY KEY)");
        await r.partition();
        await p.query("INSERT INTO t VALUES(1)");
        assert.equal(
          (await r.query("SHOW REPLICA STATUS"))[0].Replica_IO_Running,
          "Connecting",
        );
        assert.deepEqual(await r.query("SELECT * FROM t"), []);
        await assert.rejects(cluster.promote(0), /unavailable/);
        await r.heal();
        await cluster.waitForReplication();
        const connected = await p.connect();
        connected.on("error", () => {});
        await connected.beginTransaction();
        await connected.query("INSERT INTO t VALUES(99)");
        await p.crash();
        await assert.rejects(connected.query("SELECT 1"));
        await assert.rejects(p.connect());
        await assert.rejects(
          (await import("mysql2/promise")).default.createConnection(
            p.connectionOptions,
          ),
        );
        await cluster.promote(0);
        await r.query("INSERT INTO t VALUES(2)");
        assert.deepEqual(await other.query("SELECT * FROM t ORDER BY id"), [
          { id: 1 },
          { id: 2 },
        ]);
        await p.restart();
        await cluster.waitForReplication();
        assert.deepEqual(await p.query("SELECT * FROM t ORDER BY id"), [
          { id: 1 },
          { id: 2 },
        ]);
        await assert.rejects(p.query("INSERT INTO t VALUES(4)"), {
          errno: 1290,
        });
      },
      { version, replicas: 2 },
    ),
  );
test("repair divergent replica requires explicit offline reseed", () =>
  withCluster(
    async (cluster) => {
      const {
        primary: p,
        replicas: [r],
      } = cluster;
      await p.query("CREATE TABLE t(id INT PRIMARY KEY)");
      await r.partition();
      await r.query("INSERT INTO t VALUES(1)");
      await p.query("INSERT INTO t VALUES(2)");
      await r.heal();
      await assert.rejects(cluster.waitForReplication(), /diverged/);
      await assert.rejects(cluster.reseed(0), /offline/);
      await r.crash();
      await cluster.reseed(0);
      await r.restart();
      await cluster.waitForReplication();
      assert.deepEqual(await r.query("SELECT * FROM t"), [{ id: 2 }]);
    },
    { coPrimary: true },
  ));
test("grant delegation is scoped and replication observers cannot change state", () =>
  withCluster(async ({ primary: p, replicas: [r] }) => {
    const password = randomBytes(14).toString("hex");
    await p.query("CREATE USER 'monitor'@'%' IDENTIFIED BY ?", [password]);
    await p.query("CREATE USER 'reader'@'%'");
    await p.query(
      "GRANT SELECT ON ddl_test.* TO 'monitor'@'%' WITH GRANT OPTION",
    );
    await p.query("GRANT REPLICATION CLIENT ON *.* TO 'monitor'@'%'");
    const c = await p.connect({ user: "monitor", password });
    try {
      await c.query("GRANT SELECT ON ddl_test.* TO 'reader'@'%'");
      await assert.rejects(
        c.query("GRANT INSERT ON ddl_test.* TO 'reader'@'%'"),
        { errno: 1227 },
      );
      await assert.rejects(c.query("GRANT SELECT ON other.* TO 'reader'@'%'"), {
        errno: 1227,
      });
      const d = await r.connect({ user: "monitor", password });
      try {
        assert.equal(
          (await d.query("SHOW REPLICA STATUS"))[0][0].Replica_SQL_Running,
          "Yes",
        );
        await assert.rejects(d.query("STOP REPLICA"), { errno: 1227 });
      } finally {
        await d.end();
      }
    } finally {
      await c.end();
    }
  }));

test("large rows and multi-packet result batches preserve ordering", () =>
  withServer(async (s) => {
    const payload = "x".repeat(70000);
    await s.query(
      "CREATE TABLE packets(id INT PRIMARY KEY, content MEDIUMTEXT)",
    );
    await s.query("INSERT INTO packets VALUES(1,?),(2,'middle'),(3,?)", [
      payload,
      payload,
    ]);
    const rows = await s.query("SELECT * FROM packets ORDER BY id");
    assert.deepEqual(
      rows.map((row) => row.content),
      [payload, "middle", payload],
    );
    assert.equal((await s.query("SELECT 7 AS n"))[0].n, 7);
  }));

test("application lifecycle, URI escaping and a file fixture", async () => {
  const { mkdtemp, writeFile, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dir = await mkdtemp(join(tmpdir(), "mylitedb-init-"));
  try {
    const path = join(dir, "fixture.sql");
    await writeFile(
      path,
      "CREATE TABLE items(id INT PRIMARY KEY, label VARCHAR(40));INSERT INTO items VALUES(1,'a;b');",
    );
    const s = await new helpers.MyLiteDBContainer("8.4")
      .withDatabase("store")
      .withUsername("app")
      .withPassword(randomBytes(10).toString("hex") + "@:/")
      .withInitScript(path)
      .start({ executable });
    try {
      const uri = new URL(s.getConnectionUri());
      assert.equal(decodeURIComponent(uri.password), s.getPassword());
      assert.equal(s.getMappedPort(3306), s.getPort());
      assert.equal(s.getDatabase(), "store");
      const c = await (
        await import("mysql2/promise")
      ).default.createConnection({
        host: s.getHost(),
        port: s.getPort(),
        user: s.getUsername(),
        password: s.getPassword(),
        database: s.getDatabase(),
      });
      try {
        assert.deepEqual((await c.query("SELECT * FROM items"))[0], [
          { id: 1, label: "a;b" },
        ]);
      } finally {
        await c.end();
      }
    } finally {
      await s.stop();
    }
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
  await assert.rejects(
    MyLiteDBServer.start({ executable, initSql: "CREATE TABLE bad(" }),
    /Initialization SQL/,
  );
  await assert.rejects(
    MyLiteDBServer.start({ executable, initSql: "BEGIN" }),
    /open transaction/,
  );
});
test("cluster nodes start with identical initialized state", () =>
  withCluster(
    async (cluster) => {
      for (const node of cluster.nodes)
        assert.deepEqual(await node.query("SELECT * FROM sample"), [
          { id: 42 },
        ]);
    },
    { initSql: "CREATE TABLE sample(id INT); INSERT INTO sample VALUES(42)" },
  ));
test("nested default roles, atomic grants and revocation on role refresh", () =>
  withServer(
    async (s) => {
      await s.query("CREATE ROLE 'readers', 'team'");
      await s.query("CREATE USER 'member'");
      await s.query("CREATE TABLE docs(id INT)");
      await s.query("GRANT SELECT ON app.* TO 'readers'");
      await s.query("GRANT 'readers' TO 'team'");
      await assert.rejects(s.query("GRANT 'team' TO 'readers'"));
      await assert.rejects(s.query("GRANT 'team' TO 'member','absent'"));
      await assert.rejects(s.query("SET DEFAULT ROLE 'team' TO 'member'"));
      await s.query("GRANT 'team' TO 'member'");
      await s.query("SET DEFAULT ROLE ALL TO 'member'");
      const c = await s.connect({ user: "member", password: "" });
      try {
        const read = () => c.execute("SELECT * FROM docs");
        await read();
        await c.query("SET ROLE NONE");
        await assert.rejects(read());
        await assert.rejects(c.query("SET ROLE 'readers'"));
        await c.query("SET ROLE ALL");
        await read();
        await s.query("REVOKE 'readers' FROM 'team'");
        await read();
        await c.query("SET ROLE ALL");
        await assert.rejects(read());
      } finally {
        await c.end();
      }
    },
    { database: "app" },
  ));
test("two sessions isolate status and session variables", () =>
  withServer(async (s) => {
    const a = await s.connect(),
      b = await s.connect();
    try {
      await a.query("SET SESSION innodb_lock_wait_timeout=7");
      await a.query("SELECT 1");
      const count = async (c) =>
        Number(
          (await c.query("SHOW SESSION STATUS LIKE 'Com_select'"))[0][0].Value,
        );
      assert.equal((await count(a)) - (await count(b)), 1);
      for (const [c, n] of [
        [a, "7"],
        [b, "50"],
      ]) {
        const [rows] = await c.query(
          "SELECT VARIABLE_VALUE FROM performance_schema.session_variables WHERE VARIABLE_NAME='innodb_lock_wait_timeout'",
        );
        assert.equal(rows[0].VARIABLE_VALUE, n);
      }
    } finally {
      await a.end();
      await b.end();
    }
  }));
test("GTID waits allow other clients to resume the applier", () =>
  withCluster(async ({ primary: p, replicas: [r] }) => {
    await r.query("STOP REPLICA SQL_THREAD");
    await p.query("CREATE TABLE new_events(id INT)");
    const [{ g }] = await p.query("SELECT @@global.gtid_executed AS g");
    const [status] = await r.query("SHOW REPLICA STATUS");
    assert.equal(status.Retrieved_Gtid_Set, g);
    assert.notEqual(status.Executed_Gtid_Set, g);
    const c = await r.connect();
    try {
      const wait = async (n) =>
        (
          await c.execute("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,?) AS n", [g, n])
        )[0][0].n;
      assert.equal(await wait(0.04), 1);
      const waiting = wait(2);
      await r.setReplicationLag(150);
      await r.query("START REPLICA SQL_THREAD");
      assert.equal(await waiting, 0);
      assert.deepEqual(await r.query("SELECT * FROM new_events"), []);
    } finally {
      await c.end();
    }
  }));
test("pooled prepared queries, rollback isolation and teardown", async () => {
  let pool;
  await withServer(async (s) => {
    pool = await s.createPool({ connectionLimit: 4 });
    await pool.query("CREATE TABLE items(id INT PRIMARY KEY)");
    const writer = await pool.getConnection();
    try {
      await writer.beginTransaction();
      await writer.execute("INSERT INTO items VALUES (?)", [1]);
      assert.deepEqual((await pool.query("SELECT * FROM items"))[0], []);
      await writer.rollback();
    } finally {
      writer.release();
    }
    const ids = await Promise.all(
      Array.from({ length: 64 }, async (_, i) => {
        const [[row]] = await pool.execute(
          "SELECT CONNECTION_ID() AS id, ? AS n",
          [i],
        );
        assert.equal(row.n, i);
        return row.id;
      }),
    );
    assert.ok(new Set(ids).size > 1 && new Set(ids).size <= 4);
    assert.deepEqual((await pool.query("SELECT * FROM items"))[0], []);
  });
  await assert.rejects(pool.query("SELECT 1"));
});
for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(
    version + " role replication, fresh connections and pooled restart",
    () =>
      withCluster(
        async ({ primary: p, replicas: [r] }) => {
          await p.query("CREATE TABLE reports(id INT)");
          await p.query("INSERT INTO reports VALUES (1)");
          await p.query("CREATE ROLE 'reviewer'");
          await p.query("CREATE USER 'staff'");
          await p.query("GRANT SELECT ON app.* TO 'reviewer'");
          await p.query("GRANT 'reviewer' TO 'staff'");
          await p.query("SET DEFAULT ROLE ALL TO 'staff'");
          const credentials = { user: "staff", password: "" };
          const pool = await r.createPool(credentials);
          assert.deepEqual((await pool.query("SELECT * FROM reports"))[0], [
            { id: 1 },
          ]);
          await r.crash();
          await assert.rejects(pool.query("SELECT 1"));
          await p.query("REVOKE 'reviewer' FROM 'staff'");
          await r.restart();
          await assert.rejects(r.connect(credentials), { errno: 1044 });
        },
        { database: "app", version },
      ),
  );
}
test("embedded WASM session roles and tagged GTIDs", () => {
  const db = new MyLiteDB({ version: "8.4" });
  try {
    db.exec(
      "CREATE ROLE 'analyst'; GRANT 'analyst' TO 'root'@'localhost'; SET ROLE ALL",
    );
    const uuid = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const [row] = db.query(
      "SELECT CURRENT_ROLE() AS r, GTID_SUBTRACT(?,?) AS g",
      [uuid + ":Blue:1-10", uuid + ":blue:2-9"],
    ).rows;
    assert.equal(row.r, "`analyst`@`%`");
    assert.equal(row.g, uuid + ":blue:1:10");
  } finally {
    db.close();
  }
});
