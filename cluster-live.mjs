// Disposable two-server comparison. Supply the unpacked MySQL distribution root.
import { spawn } from "node:child_process";
import { createServer } from "node:net";
import { once } from "node:events";
import { randomBytes } from "node:crypto";
import { mkdtemp, writeFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { resolve, join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import assert from "node:assert/strict";
import mysql from "mysql2/promise";
import { withCluster, withServer } from "mylitedb/testing";

async function freePort() {
  const s = createServer().listen(0, "127.0.0.1");
  await once(s, "listening");
  const { port } = s.address();
  await new Promise((resolve) => s.close(resolve));
  return port;
}
async function run(primary, replica) {
  const result = [];
  const status = async () => (await replica("SHOW REPLICA STATUS"))[0];
  async function ready() {
    for (let i = 0; i < 200; i++) {
      const s = await status();
      if (s.Last_Errno) throw Error(s.Last_Error);
      if (
        s.Replica_IO_Running === "Yes" &&
        s.Replica_SQL_Running === "Yes" &&
        s.Seconds_Behind_Source === 0
      ) {
        const [p] = await primary("SHOW BINARY LOG STATUS");
        if (s.Exec_Source_Log_Pos >= p.Position) return;
      }
      await sleep(50);
    }
    throw Error("Replica timeout");
  }
  await ready();
  await primary("CREATE DATABASE sample");
  await primary("CREATE TABLE sample.t(id INT PRIMARY KEY)");
  await primary("START TRANSACTION");
  await primary("INSERT INTO sample.t VALUES(1)");
  await primary("ROLLBACK");
  await primary("INSERT INTO sample.t VALUES(2)");
  await ready();
  const data = () => replica("SELECT id FROM sample.t ORDER BY id");
  result.push(await data(), (await primary("SHOW REPLICAS")).length);
  await replica("STOP REPLICA");
  result.push((await status()).Replica_SQL_Running);
  await primary("START TRANSACTION");
  await primary("INSERT INTO sample.t VALUES(3)");
  await primary("SAVEPOINT s");
  await primary("DELETE FROM sample.t");
  await primary("ROLLBACK TO SAVEPOINT s");
  await primary("COMMIT");
  result.push(await data());
  const [{ g }] = await primary("SELECT @@global.gtid_executed AS g");
  const wait = async (timeout) =>
    (
      await replica(
        "SELECT WAIT_FOR_EXECUTED_GTID_SET('" +
          g +
          "'," +
          timeout +
          ") AS ready",
      )
    )[0].ready;
  result.push(await wait(0.05));
  await replica("START REPLICA");
  result.push(await wait(5));
  await ready();
  result.push((await status()).Replica_SQL_Running, await data());
  return result;
}
async function verifyLocal(version, expected) {
  const actual = await withCluster(
    ({ primary, replicas: [r] }) =>
      run(
        (sql) => primary.query(sql),
        (sql) => r.query(sql),
      ),
    { version },
  );
  assert.deepEqual(actual, expected);
  const separate = await withServer(
    (p) =>
      withServer(
        async (r) => {
          await r.query(
            "CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1',SOURCE_PORT=?,SOURCE_AUTO_POSITION=1",
            [p.port],
          );
          await r.startReplication();
          return run(
            (sql) => p.query(sql),
            (sql) => r.query(sql),
          );
        },
        { version },
      ),
    { version },
  );
  assert.deepEqual(separate, expected);
  return actual;
}
for (const release of ["8.4.10", "9.7.4", "26.7.0", "26.10.0"]) {
  const version = release.slice(0, release.lastIndexOf("."));
  if (process.argv[2] === "--local") {
    await verifyLocal(version, [
      [{ id: 2 }], 1, "No", [{ id: 2 }], 1, 0, "Yes", [{ id: 2 }, { id: 3 }],
    ]);
    console.log(version, "local cluster and independent replication fixtures passed");
    continue;
  }
  const root = resolve(process.argv[2], release);
  const temp = await mkdtemp(join(tmpdir(), "cluster-"));
  const processes = [];
  const clients = [];
  const password = randomBytes(16).toString("hex");
  async function start(id) {
    const port = await freePort();
    const args = [
      "--no-defaults",
      "--basedir=" + root,
      "--datadir=" + join(temp, "db" + id),
      "--mysqlx=OFF",
      "--secure-file-priv=NULL",
      "--innodb-buffer-pool-size=48M",
      "--bind-address=127.0.0.1",
      "--server-id=" + id,
      "--port=" + port,
      "--report-host=127.0.0.1",
      "--report-port=" + port,
      "--socket=" + join(temp, id + ".sock"),
      "--gtid-mode=ON",
      "--enforce-gtid-consistency=ON",
      "--skip-replica-start",
      "--log-error=" + join(temp, id + ".log"),
    ];
    const bin = join(root, "bin/mysqld");
    const init = spawn(bin, [...args, "--initialize-insecure"]);
    if ((await once(init, "exit"))[0])
      throw Error("Initialization failed for " + release);
    const file = join(temp, id + ".sql");
    await writeFile(
      file,
      `SET SESSION sql_log_bin=0;\nALTER USER 'root'@'localhost' IDENTIFIED BY '${password}';\n`,
      { mode: 0o600 },
    );
    const child = spawn(bin, [...args, "--init-file=" + file]);
    processes.push(child);
    for (let i = 0; i < 160 && child.exitCode === null; i++) {
      try {
        const c = await mysql.createConnection({
          socketPath: join(temp, id + ".sock"),
          user: "root",
          password,
        });
        clients.push(c);
        return {
          port,
          query: async (sql, params) => (await c.query(sql, params))[0],
        };
      } catch {
        await sleep(100);
      }
    }
    throw Error("Startup failed for " + release);
  }
  try {
    const primary = await start(1),
      replica = await start(2);
    await primary.query("CREATE USER 'sync'@'127.0.0.1' IDENTIFIED BY ?", [
      password,
    ]);
    await primary.query("GRANT REPLICATION SLAVE ON *.* TO 'sync'@'127.0.0.1'");
    await replica.query(
      "CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1',SOURCE_PORT=?,SOURCE_USER='sync',SOURCE_PASSWORD=?,SOURCE_AUTO_POSITION=1,GET_SOURCE_PUBLIC_KEY=1",
      [primary.port, password],
    );
    await replica.query("START REPLICA");
    const expected = await run(primary.query, replica.query);
    const actual = await verifyLocal(version, expected);
    await replica.query("STOP REPLICA");
    console.log(
      release,
      "cluster and independent replica state, topology and rows matched",
      actual,
    );
  } catch (e) {
    throw Error(release + " " + (e.sqlState ? e.code : e.message));
  } finally {
    await Promise.allSettled(clients.map((c) => c.end()));
    await Promise.allSettled(
      processes.map(async (p) => {
        if (p.exitCode === null && !p.signalCode) {
          const exited = once(p, "exit");
          p.kill();
          await exited;
        }
      }),
    );
    await rm(temp, { recursive: true, force: true });
  }
}
