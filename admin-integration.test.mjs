import { test } from "node:test";
import assert from "node:assert/strict";
import { withServer, withCluster } from "mylitedb/testing";
const executable = process.env.MYLITEDB_TEST_BINARY;
for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const opts = { version, executable };
  test(
    version + " SQL batches negotiate multiple results and stop on errors",
    () =>
      withServer(async (s) => {
        await assert.rejects(s.query("SELECT 1;SELECT 2"), { errno: 1064 });
        const c = await s.connect({ multipleStatements: true });
        try {
          const [rs] = await c.query(
            "USE ddl_test; SET SESSION max_execution_time=20000; SELECT 'ß;中' AS label; /* ; */ SELECT @@session.max_execution_time AS ms;",
          );
          assert.equal(rs.length, 4);
          assert.equal(rs[2][0].label, "ß;中");
          assert.equal(rs[3][0].ms, 20000);
          const [ddl] = await c.query(
            "CREATE USER 'sync'@'%'; GRANT REPLICATION SLAVE ON *.* TO 'sync'@'%';SHOW GRANTS FOR 'sync'@'%'",
          );
          assert.equal(ddl.length, 3);
          await assert.rejects(
            c.query(
              "CREATE TABLE t(id INT); INSERT INTO t VALUES(1); SELECT * FROM missing; INSERT INTO t VALUES(2)",
            ),
          );
          assert.deepEqual((await c.query("SELECT * FROM t"))[0], [{ id: 1 }]);
        } finally {
          await c.end();
        }
      }, opts),
  );
  test(version + " batch syntax errors preserve earlier writes", () =>
    withServer(async (s) => {
      const c = await s.connect({ multipleStatements: true });
      try {
        await c.query("CREATE TABLE batch_log(id INT)");
        await assert.rejects(
          c.query("INSERT INTO batch_log VALUES(1); SELECT 'unfinished"),
          { errno: 1064, sqlState: "42000" },
        );
        await assert.rejects(
          c.query(
            "INSERT INTO batch_log VALUES(2); ; INSERT INTO batch_log VALUES(3)",
          ),
          { errno: 1064 },
        );
        const rows = async () =>
          (await c.query("SELECT * FROM batch_log ORDER BY id"))[0];
        assert.deepEqual(await rows(), [{ id: 1 }, { id: 2 }]);
        await c.beginTransaction();
        await assert.rejects(
          c.query("INSERT INTO batch_log VALUES(4); SELECT 'unfinished"),
          { errno: 1064 },
        );
        assert.deepEqual(await rows(), [{ id: 1 }, { id: 2 }, { id: 4 }]);
        await c.rollback();
        assert.deepEqual(await rows(), [{ id: 1 }, { id: 2 }]);
        await assert.rejects(
          c.query("SELECT * FROM missing_table; SELECT 'unfinished"),
          { errno: 1146 },
        );
        await c.ping();
      } finally {
        await c.end();
      }
    }, opts),
  );
  test(version + " instance persistence, restart and log reset", () =>
    withServer(async (s) => {
      await s.query("SET PERSIST max_connections=500");
      await s.query("SET PERSIST_ONLY max_connections=510");
      assert.equal(
        (await s.query("SELECT @@global.max_connections AS n"))[0].n,
        500,
      );
      assert.deepEqual(
        await s.query("SELECT * FROM performance_schema.persisted_variables"),
        [{ VARIABLE_NAME: "max_connections", VARIABLE_VALUE: "510" }],
      );
      await s.crash();
      await s.restart();
      assert.equal(
        (await s.query("SELECT @@global.max_connections AS n"))[0].n,
        510,
      );
      await s.query("RESET PERSIST IF EXISTS `max_connections`");
      await assert.rejects(s.query("RESET PERSIST max_connections"), {
        errno: 3615,
      });
      await s.query("CREATE TABLE t(id INT)");
      await s.query("RESET BINARY LOGS AND GTIDS");
      assert.equal(
        (await s.query("SELECT @@global.gtid_executed AS g"))[0].g,
        "",
      );
      await assert.rejects(s.query("RESET MASTER"), { errno: 1064 });
    }, opts),
  );
  test(version + " KILL QUERY cancels an active wait, KILL rolls back", () =>
    withServer(async (s) => {
      const c = await s.connect();
      c.on("error", () => {});
      try {
        const [[{ id }]] = await c.query("SELECT CONNECTION_ID() AS id");
        await s.query("KILL QUERY " + id);
        await c.query("SELECT 1");
        const q = assert.rejects(
          c.query(
            "SELECT WAIT_FOR_EXECUTED_GTID_SET('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa:1',2) AS ok",
          ),
          { errno: 1317 },
        );
        await new Promise((r) => setTimeout(r, 75));
        await s.query("KILL QUERY " + id);
        await q;
        await s.query("CREATE TABLE t(id INT)");
        await c.beginTransaction();
        await c.query("INSERT INTO t VALUES (1)");
        await s.query("KILL CONNECTION " + id);
        await assert.rejects(c.query("SELECT 1"));
        await assert.rejects(s.query("KILL " + id), { errno: 1094 });
        assert.deepEqual(await s.query("SELECT * FROM t"), []);
      } finally {
        c.destroy();
      }
    }, opts),
  );
}
test("SQL bootstrap using distinct co-primary and standby aliases", () =>
  withCluster(
    async (c) => {
      const [a, b, r] = c.nodes;
      const setup = async (n, source) => {
        assert.deepEqual(await n.query("SHOW REPLICA STATUS"), []);
        await n.query(
          "CHANGE REPLICATION SOURCE TO SOURCE_HOST=?,SOURCE_PORT=3306,SOURCE_AUTO_POSITION=1",
          [source.getContainerName()],
        );
        await n.startReplication();
        const [status] = await n.query("SHOW REPLICA STATUS");
        assert.equal(status.Source_Host, source.getContainerName());
        assert.equal(status.Source_Port, 3306);
      };
      for (const n of c.nodes) await n.query("RESET BINARY LOGS AND GTIDS");
      await setup(b, a);
      await setup(r, a);
      await setup(a, b);
      await a.query("CREATE TABLE topology(id INT PRIMARY KEY)");
      await b.query("INSERT INTO topology VALUES(4)");
      await c.waitForReplication();
      assert.deepEqual(await r.query("SELECT * FROM topology"), [{ id: 4 }]);
      await r.pause();
      await a.query("INSERT INTO topology VALUES(5)");
      assert.equal((await r.query("SELECT * FROM topology")).length, 1);
      await r.resume();
      await c.waitForReplication();
      assert.equal((await r.query("SELECT * FROM topology")).length, 2);
    },
    {
      replicas: 2,
      autoConfigure: false,
      aliases: ["mysql-master", "mysql-co", "mysql-replica"],
      executable,
    },
  ));
test("max_execution_time interrupts a suspended SELECT", () =>
  withServer(
    async (s) => {
      await s.query("SET SESSION max_execution_time=30");
      await assert.rejects(
        s.query(
          "SELECT WAIT_FOR_EXECUTED_GTID_SET('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa:1',1) AS ok",
        ),
        { errno: 3024 },
      );
    },
    { executable },
  ));
test("read and write table locks arbitrate access across connections", () =>
  withServer(
    async (s) => {
      await s.query("CREATE TABLE t(id INT PRIMARY KEY)");
      const c = await s.connect();
      try {
        await s.query("LOCK TABLES t READ");
        await assert.rejects(s.query("INSERT INTO t VALUES(1)"), {
          errno: 1099,
        });
        await c.query("SELECT * FROM t");
        await s.query("UNLOCK TABLES");
        await s.query("LOCK TABLES t WRITE");
        let done = false;
        const reading = c.query("SELECT * FROM t").then(([rows]) => {
          done = true;
          return rows;
        });
        await new Promise((r) => setTimeout(r, 70));
        assert.equal(done, false);
        await s.query("INSERT INTO t VALUES(1)");
        await s.query("UNLOCK TABLES");
        assert.deepEqual(await reading, [{ id: 1 }]);
        assert.deepEqual(await s.query("ANALYZE TABLE t"), [
          {
            Table: "ddl_test.t",
            Op: "analyze",
            Msg_type: "status",
            Msg_text: "OK",
          },
        ]);
      } finally {
        c.destroy();
      }
    },
    { executable },
  ));
for (const version of ["8.4", "9.7", "26.7", "26.10"])
  test(
    version + " host-only comparison distinguishes co-primary and two replicas",
    () =>
      withCluster(
        async (c) => {
          const names = [
            "mysql-master",
            "mysql-co-master",
            "mysql-replica",
            "mysql-replica-2",
          ];
          const source = async (n) => {
            const [row] = await n.query("SHOW REPLICA STATUS");
            return c.resolveSource(row.Source_Host, row.Source_Port);
          };
          for (const [i, n] of c.nodes.entries()) {
            assert.equal(n.getContainerName(), names[i]);
            assert.equal(
              (await n.query("SELECT @@hostname AS host"))[0].host,
              names[i],
            );
            assert.equal((await source(await source(n))) === n, i < 2);
            assert.equal(c.resolveSource(n.getHost(), n.getPort()), n);
          }
          assert.deepEqual(
            (await c.primary.query("SHOW REPLICAS")).map((x) => x.Host),
            names.slice(1),
          );
        },
        { version, coPrimary: true, replicas: 3, executable },
      ),
  );
test("promotion keeps physical node names stable", () =>
  withCluster(
    async (c) => {
      const target = c.replicas[0];
      assert.equal(target.getContainerName(), "mysql-replica");
      await c.promote(0);
      const [row] = await c.replicas[0].query("SHOW REPLICA STATUS");
      assert.equal(row.Source_Host, "mysql-replica");
      assert.equal(c.resolveSource(row.Source_Host, row.Source_Port), target);
    },
    { executable },
  ));
test("duplicate aliases are rejected", () =>
  assert.rejects(
    withCluster(async () => {}, { aliases: ["same", "SAME"], executable }),
    /unique hostname/,
  ));
