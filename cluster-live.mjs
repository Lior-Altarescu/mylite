import { groupRestart, simulatedGroupRestart, autoBootstrap, compareGroup, groupBlocks, groupPair, simulatedPair, groupElection, simulatedElection } from "./differential/group-replication.mjs";
import { jdbcComparison } from "./differential/jdbc.mjs";
import { procedureFailures } from "./differential/procedure-failures.mjs";
import { triggerPrivileges } from "./differential/trigger-privileges.mjs";
import { gtidWaits } from "./differential/gtid-waits.mjs";
import { sessionLogging, preparedLogging } from "./differential/log-bin.mjs";
import { seedHistory, preparedHistory, namedHistory } from "./differential/purged.mjs";
import { explicitTransactions, explicitAccounts, explicitProcedures, localAssignments, assign, origin as explicitSource } from "./differential/explicit-gtid.mjs";
import { localTags, tagPrivileges } from "./differential/local-tags.mjs";
import { jsonTable, jsonWrites, jsonSelect, typedTable, typedWrites, typedSelect } from "./differential/inbound-types.mjs";
import { createAccounts, verifyAccounts } from "./differential/binlog-accounts.mjs";
import { createPrograms, verifyPrograms } from "./differential/binlog-programs.mjs";
import { binaryLogCases } from "./differential/binlog.mjs";
import { selectedReleases } from "./differential/releases.mjs";
// Disposable two-server comparison. Supply the unpacked MySQL distribution root.
import { spawn } from "node:child_process";
import { createServer } from "node:net";
import { once } from "node:events";
import { randomBytes } from "node:crypto";
import { mkdtemp, readFile, writeFile, rm } from "node:fs/promises";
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
async function run(primary, replica, configureChannel) {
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
  // Use the actual transaction ID. The reference source and simulator
  // perform different setup writes before the fixture begins.
  await replica("STOP REPLICA SQL_THREAD");
  await primary("INSERT INTO sample.t VALUES(41)");
  const [{ previous }] = await primary("SELECT @@global.gtid_executed AS previous");
  await primary("INSERT INTO sample.t VALUES(42)");
  const [{ boundary }] = await primary(`SELECT GTID_SUBTRACT(@@global.gtid_executed,'${previous}') AS boundary`);
  await primary("INSERT INTO sample.t VALUES(43)");
  for (const condition of ["SQL_BEFORE_GTIDS", "SQL_AFTER_GTIDS"]) {
    await replica(`START REPLICA SQL_THREAD UNTIL ${condition}='${boundary}'`);
    for (let i = 0; i < 200; i++) {
      const state = await status();
      if (state.Last_Errno) throw Error(state.Last_Error);
      if (state.Replica_SQL_Running === "No") break;
      await sleep(50);
    }
    const state = await status();
    assert.equal(state.Replica_SQL_Running, "No");
    result.push(state.Replica_IO_Running, await data());
  }
  await replica("START REPLICA SQL_THREAD");
  await ready();
  result.push(await data());
  await replica("STOP REPLICA FOR CHANNEL ''");
  await replica("RESET REPLICA ALL FOR CHANNEL ''");
  await configureChannel();
  async function configuration() {
    const rows = await replica("SELECT * FROM performance_schema.replication_connection_configuration");
    for (const row of rows) {
      // Each runner allocates its own loopback ports.
      assert.equal(row.PORT, (await status()).Source_Port);
      row.PORT = "<source port>";
    }
    result.push(rows, await replica("SELECT * FROM performance_schema.replication_applier_configuration"));
  }
  async function channelState() {
    const [row] = await replica("SHOW REPLICA STATUS FOR CHANNEL 'East'");
    result.push([row.Channel_Name, row.Source_User, row.Auto_Position, row.SQL_Delay,
      row.Replica_IO_Running, row.Replica_SQL_Running, row.Connect_Retry, row.Source_Retry_Count]);
    await configuration();
  }
  await channelState();
  result.push(await replica("SHOW REPLICA STATUS FOR CHANNEL ''"));
  for (const sql of [
    "SET GLOBAL replica_net_timeout=9",
    "CHANGE REPLICATION SOURCE TO SOURCE_HEARTBEAT_PERIOD=0.0006 FOR CHANNEL 'east'",
    "CHANGE REPLICATION SOURCE TO SOURCE_HEARTBEAT_PERIOD=10 FOR CHANNEL 'east'",
    "SET GLOBAL replica_net_timeout=60",
  ]) {
    await replica(sql);
    result.push(await replica("SHOW WARNINGS"));
    result.push(await replica("SELECT HEARTBEAT_INTERVAL FROM performance_schema.replication_connection_configuration"));
  }
  for (const [option, errno] of [["SOURCE_DELAY=2147483648", 1729], ["SOURCE_HEARTBEAT_PERIOD=4294968", 1624]]) {
    await assert.rejects(replica("CHANGE REPLICATION SOURCE TO " + option + " FOR CHANNEL 'east'"),
      { errno, sqlState: "HY000" });
  }
  await replica("CHANGE REPLICATION SOURCE TO SOURCE_CONNECT_RETRY=8, SOURCE_RETRY_COUNT=27," +
    " SOURCE_HEARTBEAT_PERIOD=1.25 FOR CHANNEL 'east'");
  await channelState();
  await replica("RESET REPLICA FOR CHANNEL 'east'");
  await channelState();
  await replica("START REPLICA FOR CHANNEL 'EAST'");
  await primary("INSERT INTO sample.t VALUES(4)");
  await ready();
  await channelState();
  await replica("START REPLICA SQL_THREAD FOR CHANNEL 'East'");
  result.push(await replica("SHOW WARNINGS"));
  result.push(await data());
  for (const table of ["replication_connection_status", "replication_applier_status"]) {
    result.push(await replica("SELECT CHANNEL_NAME, SERVICE_STATE FROM performance_schema." +
      table + " WHERE CHANNEL_NAME='east'"));
  }
  await replica("STOP REPLICA FOR CHANNEL 'east'");
  // Purge a transaction while the receiver is offline. A replica that
  // requested automatic positioning must report the missing history.
  await primary("INSERT INTO sample.t VALUES(7)");
  await primary("FLUSH BINARY LOGS");
  const [{ File }] = await primary("SHOW BINARY LOG STATUS");
  assert.match(File, /^binlog\.\d+$/);
  await primary("PURGE BINARY LOGS TO '" + File + "'");
  await replica("START REPLICA FOR CHANNEL 'east'");
  let failed = await status();
  // The source error may become visible before the I/O thread has exited.
  // This channel has an eight-second connect retry. Under concurrent
  // reference startup, allow a retry before failing the purge assertion.
  const deadline = Date.now() + 15_000;
  while (Date.now() < deadline && (!failed.Last_IO_Errno || failed.Replica_IO_Running !== "No")) {
    await sleep(50);
    failed = await status();
  }
  assert.equal(failed.Last_IO_Errno, 13114, `receiver ${failed.Replica_IO_Running}, error ${failed.Last_IO_Errno}`);
  assert.equal(failed.Replica_IO_Running, "No");
  result.push([failed.Replica_IO_Running, failed.Replica_SQL_Running,
    failed.Last_IO_Errno, failed.Last_SQL_Errno, failed.Last_Errno, await data()]);
  await replica("STOP REPLICA FOR CHANNEL 'east'");
  await replica("RESET REPLICA ALL FOR CHANNEL 'east'");
  result.push(await replica("SHOW REPLICA STATUS"));
  await configuration();
  result.push(...await binaryLogCases(primary));
  return result;
}
for (const release of selectedReleases()) {
  const version = release.slice(0, release.lastIndexOf("."));
  const root = resolve(process.argv[2], release);
  const temp = await mkdtemp(join(tmpdir(), "cluster-"));
  const processes = [];
  const clients = [];
  const password = randomBytes(16).toString("hex");
  const auto = ["--group-boot","--group-restart","--group-crash-rejoin"].includes(process.argv[3]);
  const config = join(temp,"boot.cnf");
  async function start(id, restartPort) {
    const port = restartPort ?? await freePort();
    const args = [
      auto ? "--defaults-file="+config : "--no-defaults",
      "--basedir=" + root,
      ...(["--group-crash-rejoin", "--group-restart", "--group-boot", "--group-replication", "--group-pair", "--group-blocks", "--group-seed","--group-donor","--group-election", "--group-tie", "--group-heal", "--group-retry"].includes(process.argv[3]) ? ["--plugin-dir=" + join(root, "lib/plugin")] : []),
      "--datadir=" + join(temp, "db" + id),
      "--mysqlx=OFF",
      "--secure-file-priv=NULL",
      "--innodb-buffer-pool-size=48M",
      "--bind-address=127.0.0.1",
      "--server-id=" + id,
      "--log-bin=binlog",
      "--port=" + port,
      "--report-host=127.0.0.1",
      "--report-port=" + port,
      "--socket=" + join(temp, id + ".sock"),
      "--gtid-mode=ON",
      "--enforce-gtid-consistency=ON",
      ...(auto ? [] : ["--skip-replica-start"]),
      "--log-error=" + join(temp, id + ".log"),
    ];
    const bin = join(root, "bin/mysqld");
    if (!restartPort) {
      const init = spawn(bin, [...args, "--initialize-insecure"]);
      if ((await once(init, "exit"))[0])
        throw Error("Initialization failed for " + release);
    }
    const file = join(temp, id + ".sql");
    await writeFile(
      file,
      `SET SESSION sql_log_bin=0;\nALTER USER 'root'@'localhost' IDENTIFIED BY '${password}';\n`,
      { mode: 0o600 },
    );
    const child = spawn(bin, restartPort ? args : [...args, "--init-file=" + file]);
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
          socketPath: join(temp, id + ".sock"),
          query: async (sql, params) => (await c.query(sql, params))[0],
          shutdown: async () => {
            c.destroy();
            const exit = once(child, "exit");
            child.kill("SIGTERM");
            assert.equal((await exit)[0],0);
          },
          partition: () => assert.ok(child.kill("SIGSTOP")),
          heal: () => assert.ok(child.kill("SIGCONT")),
          crash: async () => {
            c.destroy();
            const exit = once(child, "exit");
            child.kill("SIGKILL");
            await exit;
          },
        };
      } catch {
        await sleep(100);
      }
    }
    throw Error("Startup failed for " + release);
  }
  try {
    if (auto) {
      await writeFile(config,"",{mode:0o600});
      if (process.argv[3] === "--group-crash-rejoin") {
        const primary = await start(1);
        primary.restart = async () => (await start(1,primary.port)).query;
        await groupElection([primary,await start(2),await start(3)],version,freePort,"crash-rejoin");
        await simulatedElection(version,"crash-rejoin");
        console.log(version,"crashed primary rejoined automatically as a secondary");
        continue;
      }
      if (process.argv[3] === "--group-restart") {
        const primary = await start(1);
        let secondary = await start(2);
        await groupRestart([primary,secondary],version,freePort,async ()=>{
          await secondary.shutdown();
          secondary = await start(2,secondary.port);
          return secondary.query;
        });
        await simulatedGroupRestart(version);
        console.log(version,"automatic secondary rejoin matched across restarts");
        continue;
      }
      const secret = version.startsWith("26.") ? randomBytes(16).toString("hex") : null;
      const dataDir = await mkdtemp(join(temp,"sim-"));
      let port;
      for (const phase of [0,1]) {
        const ref = await start(1,port);
        port = ref.port;
        await autoBootstrap(ref.query,version,secret ? port : await freePort(),phase,secret);
        await ref.shutdown();
        await withServer(async server => {
          await autoBootstrap(server.query.bind(server),version,port,phase,secret);
        },{version,port,dataDir,persistedGlobalsDir:dataDir,executable:process.env.MYLITEDB_TEST_BINARY});
      }
      console.log(version,"automatic bootstrap matched across process restart");
      continue;
    }
    if (["--group-seed","--group-donor","--group-election","--group-tie","--group-heal","--group-retry"].includes(process.argv[3])) {
      const scenario = process.argv[3].slice("--group-".length);
      const nodes = [await start(1),await start(2),await start(3)];
      // Both fixtures must finish cleanup, including resuming a paused process.
      const checks = await Promise.allSettled([
        groupElection(nodes,version,freePort,scenario), simulatedElection(version,scenario),
      ]);
      for (const result of checks) if (result.status==="rejected") throw result.reason;
      console.log(version,"Group Replication",scenario,"matched");
      continue;
    }
    if (process.argv[3] === "--group-blocks") {
      const size = BigInt(process.argv[4] ?? 7);
      await groupBlocks([await start(1),await start(2)],version,freePort,size);
      await simulatedPair(version,groupBlocks,size);
      console.log(version, "planned switches and GTID reservations matched",size);
      continue;
    }
    if (process.argv[3] === "--group-pair") {
      await groupPair([await start(1), await start(2)], version, freePort);
      await simulatedPair(version);
      console.log(version, "Group Replication catch-up, handoff and reverse replication matched");
      continue;
    }
    if (process.argv[3] === "--group-replication") {
      await compareGroup(await start(3), version, await freePort());
      continue;
    }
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
    const sourceSql = "CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1',SOURCE_PORT=?,SOURCE_USER='sync',SOURCE_PASSWORD=?,SOURCE_AUTO_POSITION=1,SOURCE_DELAY=3,GET_SOURCE_PUBLIC_KEY=1";
    const channelSql = " FOR CHANNEL 'East'";
    const expected = await run(primary.query, replica.query, () =>
      replica.query(sourceSql + channelSql, [primary.port, password]));
    const actual = await withCluster(
      ({ primary, replicas: [r] }) =>
        run(
          (sql) => primary.query(sql),
          (sql) => r.query(sql),
          async () => {
            await primary.query("CREATE USER 'sync'@'127.0.0.1' IDENTIFIED BY ?", [password]);
            await primary.query("GRANT REPLICATION SLAVE ON *.* TO 'sync'@'127.0.0.1'");
            await r.query(sourceSql + channelSql, [primary.port, password]);
          },
        ),
      { version, executable: process.env.MYLITEDB_TEST_BINARY },
    );
    assert.deepEqual(actual, expected);
    console.log(release, "replica state, topology and rows matched", actual.length, "observations");
    await streamToReplica(replica, version, randomBytes(16).toString("hex"));
    await importRows(primary.query, version, join(temp, "db1"), () => mysql.createConnection({socketPath:primary.socketPath, user:"root",password}));
    await relayOrigin(primary,replica,version,password,await mkdtemp(join(temp,"relay-")));
    await localTags(primary.query);
    await explicitTransactions(primary.query);
    await Promise.all([
      gtidWaits(() => mysql.createConnection({socketPath:primary.socketPath,user:"root",password})),
      withServer(server => gtidWaits(() => server.connect()),
        {version,binlog:true,executable:process.env.MYLITEDB_TEST_BINARY}),
    ]);
    console.log(release, "GTID wait monitoring, timeouts and cancellation matched");
    await explicitAccounts(primary.query);
    await explicitProcedures(primary.query);
    await procedureFailures(() => mysql.createConnection({
      socketPath: primary.socketPath, user: "root", password, database: "ddl_test", multipleStatements: true,
    }));
    console.log(release, "failed CALL rows, result sets, batch stop and tagged commits matched");
    await tagPrivileges(primary.query, () => mysql.createConnection({socketPath:primary.socketPath, user:"tagger", password:""}));
    await localAssignments(primary.query, () => mysql.createConnection({socketPath:primary.socketPath, user:"root", password}));
    await seedHistory(primary.query, () => mysql.createConnection({socketPath:primary.socketPath, user:"seed_writer", password:""}));
    const ps = await mysql.createConnection({socketPath:primary.socketPath,user:"root",password,database:"ddl_test"});
    try { await preparedHistory(ps); await preparedLogging(ps); } finally { await ps.end(); }
    await namedHistory(primary.query);
    await sessionLogging(primary.query, () => mysql.createConnection({socketPath:primary.socketPath,user:"log_writer",password:""}));
    const triggerConnection = (user, password = "") =>
      mysql.createConnection({socketPath: primary.socketPath, user, password, database: "ddl_test"});
    const triggerRoot = await triggerConnection("root", password);
    try {
      const grants = await triggerPrivileges(triggerRoot, triggerConnection);
      await withServer(async server => {
        const admin = await server.connect();
        try {
          const observed = await triggerPrivileges(admin, user => server.connect({user, password:""}));
          assert.deepEqual(observed, grants);
        } finally { await admin.end(); }
      }, {version, executable: process.env.MYLITEDB_TEST_BINARY});
      console.log(release, "trigger definer, privileges and caller restoration matched");
    } finally { await triggerRoot.end(); }
    if (process.env.MYLITEDB_JDBC_JAR) {
      await primary.query("CREATE DATABASE jdbc_test");
      await jdbcComparison(version, primary.port, password);
    }
    console.log(release, "explicit GTIDs, automatic tags, transaction boundaries, grants and reset matched");
    console.log(release,"MySQL to MyLiteDB to MySQL preserved tagged and untagged GTIDs");
    console.log(release, "inbound file, live dump, rotation, tagged GTID resume, purge and additive migrations matched");
    console.log(release, "live MySQL replica matched accounts, roles, DDL, implicit commit, heartbeat, registration, rotation, resume and GTID auto-positioning");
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
// Use the disposable MySQL replica as an independent consumer of our wire stream.
async function streamToReplica(replica, version, password) {
  const ddl = "CREATE TABLE stream_t(id INT PRIMARY KEY, v VARCHAR(40))";
  const sql = replica.query;
  await sql("CREATE DATABASE IF NOT EXISTS ddl_test");
  await sql("USE ddl_test");
  const [identity] = await sql("SELECT @@server_uuid AS uuid");
  await withServer(async source => {
    await source.query("CREATE USER 'stream'@'%' IDENTIFIED BY ?", [password]);
    await source.query("GRANT REPLICATION SLAVE ON *.* TO 'stream'@'%'");
    await source.query("RESET BINARY LOGS AND GTIDS");
    await sql("CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1', SOURCE_PORT=?, SOURCE_USER='stream', SOURCE_PASSWORD=?, SOURCE_SSL=0, GET_SOURCE_PUBLIC_KEY=1, SOURCE_HEARTBEAT_PERIOD=0.1, SOURCE_CONNECT_RETRY=1, SOURCE_AUTO_POSITION=0, SOURCE_LOG_FILE='binlog.000001', SOURCE_LOG_POS=4", [source.port, password]);
    async function waitFor(check, description) {
      for (let i = 0; i < 120; i++) {
        if (await check()) return;
        const [status] = await sql("SHOW REPLICA STATUS");
        assert.equal(status.Last_IO_Errno, 0, status.Last_IO_Error);
        assert.equal(status.Last_SQL_Errno, 0, status.Last_SQL_Error);
        await sleep(50);
      }
      throw Error("Timed out waiting for " + description);
    }
    async function compare() {
      const select = "SELECT * FROM stream_t ORDER BY id";
      const expected = await source.query(select);
      await waitFor(async () => JSON.stringify(await sql(select)) === JSON.stringify(expected), JSON.stringify(expected));
    }
    await sql("START REPLICA");
    await waitFor(async () => (await sql("SELECT COUNT_RECEIVED_HEARTBEATS AS n FROM performance_schema.replication_connection_status"))[0].n > 0, "heartbeat");
    const [registered] = await source.query("SHOW REPLICAS");
    assert.equal(registered.Server_Id, 2);
    assert.equal(registered.Port, replica.port);
    assert.equal(registered.Replica_UUID, identity.uuid);
    await source.query("CREATE TABLE direct_parent(id INT PRIMARY KEY)");
    await source.query("CREATE TABLE direct_child(id INT PRIMARY KEY, pid INT, FOREIGN KEY(pid) REFERENCES direct_parent(id) ON UPDATE CASCADE ON DELETE SET NULL)");
    await source.query("BEGIN");
    await source.query("INSERT INTO direct_parent VALUES(1)");
    await source.query("INSERT INTO direct_child VALUES(2,1)");
    await source.query("UPDATE direct_parent SET id=3");
    await source.query("UPDATE direct_parent SET id=4");
    await source.query("COMMIT");
    const compareCascade = async () => {
      const [{ids}] = await source.query("SELECT @@GLOBAL.gtid_executed AS ids");
      const [{pending}] = await sql("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,8) AS pending",[ids]);
      if (pending) {
        const [status] = await sql("SHOW REPLICA STATUS");
        throw Error("Cascade timeout "+status.Last_SQL_Error);
      }
      const select = "SELECT * FROM direct_child";
      assert.deepEqual(await sql(select),await source.query(select));
    };
    await compareCascade();
    await source.query("DELETE FROM direct_parent");
    await compareCascade();
    await createPrograms(source);
    const memberPassword = randomBytes(16).toString("hex");
    let accountSequence = 0;
    await createAccounts({
      async query(sql, params) {
        await source.query(assign("members:" + (++accountSequence)));
        return source.query(sql, params);
      }
    }, memberPassword);
    await source.query("SET GTID_NEXT=AUTOMATIC");
    await source.query(ddl);
    await source.query("CREATE TABLE log_scope(id INT PRIMARY KEY)");
    await source.query("SET sql_log_bin=0");
    await source.query("INSERT INTO log_scope VALUES(11)");
    await source.query(assign("unlogged:1"));
    await source.query("BEGIN");
    await source.query("INSERT INTO log_scope VALUES(12)");
    await source.query("COMMIT");
    await source.query("SET GTID_NEXT=AUTOMATIC");
    await source.query("SET sql_log_bin=1");
    await source.query("INSERT INTO log_scope VALUES(22)");
    await source.query("BEGIN");
    await source.query("INSERT INTO stream_t (id,v) VALUES(1,'first'),(2,NULL)");
    await source.query("ALTER TABLE stream_t ADD COLUMN priority INT DEFAULT 7");
    await source.query("UPDATE stream_t SET priority=9 WHERE id=2");
    await waitFor(async () => (await sql("SELECT COUNT(*) AS n FROM information_schema.COLUMNS WHERE TABLE_SCHEMA='ddl_test' AND TABLE_NAME='stream_t' AND COLUMN_NAME='priority'"))[0].n === 1, "replicated ALTER TABLE");
    assert.deepEqual(await sql("SELECT * FROM log_scope"), [{id:22}]);
    await compare();
    await verifyPrograms(sql);
    await verifyAccounts(replica.socketPath, memberPassword);
    const [{memberIds}] = await sql("SELECT @@global.gtid_executed AS memberIds");
    assert.ok(memberIds.includes(explicitSource + ":members:1-" + accountSequence));
    assert.ok(memberIds.includes(":unlogged:1"));
    await procedureFailures(() => source.connect({ multipleStatements: true }));
    const [{callIds}] = await source.query("SELECT @@global.gtid_executed AS callIds");
    const [{pendingPartial}] = await sql("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,8) AS pendingPartial", [callIds]);
    assert.equal(pendingPartial, 0);
    assert.deepEqual(await sql("SELECT v FROM prior_writes ORDER BY v"), [1,2,7,8].map(v => ({v})));
    await explicitProcedures(q => source.query(q));
    const [{pendingCalls}] = await sql("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,8) AS pendingCalls", [explicitSource + ":routine:1-3"]);
    assert.equal(pendingCalls, 0);
    assert.deepEqual(await sql("SELECT n FROM routine_t"), [{n:5}]);
    assert.deepEqual(await sql("SELECT max_user_connections AS n FROM mysql.user WHERE User='log_member'"), [{n:3}]);
    await source.query("REVOKE 'log_read' FROM 'log_member'@'localhost'");
    await source.query("DROP ROLE 'log_read'");
    await source.query("DROP USER 'log_member'@'localhost'");
    await source.query("DROP VIEW current_inventory");
    await source.query("DROP TRIGGER audit_qty");
    await source.query("DROP USER 'qty_owner'@'localhost'");
    await source.query("DROP PROCEDURE add_qty");
    await source.query("DROP USER 'proc_owner'@'localhost'");
    await source.query("DROP FUNCTION truncate_time");
    await source.query("DROP PROCEDURE clip_qty");
    await source.query("DROP FUNCTION twice_qty");
    await source.query("UPDATE inventory_log SET qty=10 WHERE id=1");
    await waitFor(async () => (await sql("SELECT qty FROM inventory_log"))[0].qty === 10, "replicated program drops");
    assert.deepEqual(await sql("SELECT qty FROM inventory_audit ORDER BY qty"), [{qty:7},{qty:8}]);
    assert.deepEqual(await sql("SELECT User FROM mysql.user WHERE User IN ('log_member','log_read','log_empty')"), []);
    assert.deepEqual(await sql("SELECT TRIGGER_NAME FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA='ddl_test' AND TRIGGER_NAME='audit_qty'"), []);
    assert.deepEqual(await sql("SELECT ROUTINE_NAME FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA='ddl_test' AND ROUTINE_NAME IN ('add_qty','twice_qty','clip_qty','truncate_time')"), []);
    assert.deepEqual(await sql("SELECT TABLE_NAME FROM information_schema.VIEWS WHERE TABLE_SCHEMA='ddl_test' AND TABLE_NAME='current_inventory'"), []);
    await source.query("FLUSH BINARY LOGS");
    await source.query(assign("batch:9"));
    await source.query("BEGIN");
    await source.query("COMMIT");
    await source.query(assign("batch:10"));
    await source.query("UPDATE stream_t SET v='second' WHERE id=2");
    await source.query("SET GTID_NEXT=AUTOMATIC");
    await source.query("DELETE FROM stream_t WHERE id=1");
    await compare();
    await sql("STOP REPLICA");
    await waitFor(async () => !(await source.query("SHOW REPLICAS")).length, "unregistration");
    await source.query("INSERT INTO stream_t (id,v) VALUES(3,'offline')");
    await sql("START REPLICA");
    await compare();
    await sql("STOP REPLICA");

    // Reconnect without coordinates. The replica already has transactions
    // from this source as well as unrelated transactions from the first test.
    await sql("CHANGE REPLICATION SOURCE TO SOURCE_AUTO_POSITION=1");
    await source.query("SET GTID_NEXT='AUTOMATIC:streaming'");
    await source.query("INSERT INTO stream_t (id,v) VALUES(4,'before rotation')");
    await source.query("FLUSH BINARY LOGS");
    await source.query("UPDATE stream_t SET v='after rotation' WHERE id=3");
    await source.query("SET GTID_NEXT=AUTOMATIC");
    await sql("START REPLICA");
    await compare();
    const [auto] = await sql("SHOW REPLICA STATUS");
    assert.ok(auto.Executed_Gtid_Set.includes(explicitSource + ":batch:9-10:members:1-" + accountSequence));
    assert.match(auto.Executed_Gtid_Set, /:streaming:1-2(?:[:,]|$)/);
    assert.equal(auto.Auto_Position, 1);
    assert.equal(auto.Source_Log_File, "binlog.000003");
    await sql("STOP REPLICA");

    // A tagged local transaction changes the encoding of the entire GTID
    // set, including the untagged source transactions already applied.
    await sql("SET SESSION sql_log_bin=1");
    await sql("SET GTID_NEXT='AUTOMATIC:fixture'");
    await sql("CREATE TABLE local_tagged(id INT PRIMARY KEY)");
    await sql("SET GTID_NEXT='AUTOMATIC'");
    const [local] = await sql("SELECT @@global.gtid_executed AS executed");
    assert.ok(local.executed.includes(":fixture:"));

    // Purging already executed transactions must still permit a restart.
    await source.query("PURGE BINARY LOGS TO 'binlog.000003'");
    await source.query("INSERT INTO stream_t (id,v) VALUES(5,'retained')");
    await sql("START REPLICA");
    await compare();
    await sql("STOP REPLICA");

    // A genuine gap must stop the I/O thread without applying later rows.
    await source.query("INSERT INTO stream_t (id,v) VALUES(6,'lost')");
    await source.query("FLUSH BINARY LOGS");
    await source.query("PURGE BINARY LOGS TO 'binlog.000004'");
    await sql("START REPLICA");
    let failed;
    for (let i = 0; i < 120; i++) {
      [failed] = await sql("SHOW REPLICA STATUS");
      if (failed.Last_IO_Errno && failed.Replica_IO_Running === "No") break;
      await sleep(50);
    }
    assert.equal(failed.Last_IO_Errno, 13114, failed.Last_IO_Error);
    assert.equal(failed.Replica_IO_Running, "No");
    assert.deepEqual(await sql("SELECT id FROM stream_t WHERE id=6"), []);
    await sql("STOP REPLICA");
    await sql("RESET REPLICA ALL");
  }, { version, binlog: true, binlogAccounts: true, executable: process.env.MYLITEDB_TEST_BINARY });
}

async function importRows(sql, version, dir, connect) {
  const ddl = "CREATE TABLE incoming.fixture(id INT PRIMARY KEY, msg VARCHAR(100), n INT UNSIGNED)";
  await sql("CREATE DATABASE incoming");
  await sql(ddl);
  await sql("FLUSH BINARY LOGS");
  const [{ File }] = await sql("SHOW BINARY LOG STATUS");
  await sql("INSERT INTO incoming.fixture VALUES(-1,'hello',4294967295),(2,NULL,7),(3,'bye',0)");
  await sql("BEGIN");
  await sql("UPDATE incoming.fixture SET msg='🌊', id=4 WHERE id=-1");
  await sql("DELETE FROM incoming.fixture WHERE id=3");
  await sql("COMMIT");
  await sql("BEGIN");
  await sql("DELETE FROM incoming.fixture");
  await sql("ROLLBACK");
  await sql("FLUSH BINARY LOGS");
  const select = "SELECT * FROM incoming.fixture ORDER BY id";
  await withServer(async server => {
    await server.query("CREATE DATABASE incoming");
    await server.query(ddl);
    assert.deepEqual(await server.applyBinlog(await readFile(join(dir, File))), { transactions: 2, changes: 5 });
    assert.deepEqual(await server.query(select), await sql(select));
    await server.query("DELETE FROM incoming.fixture");
    const first = await server.pullBinlog(await connect(), {file:File});
    assert.equal(first.transactions, 2);
    assert.deepEqual(await server.query(select), await sql(select));
    const [current] = await sql("SHOW BINARY LOG STATUS");
    assert.equal(first.cursor.file, current.File);
    assert.equal(first.cursor.position, current.Position);
    const idle = await server.pullBinlog(await connect(), first.cursor);
    assert.deepEqual(idle, {transactions:0, changes:0, cursor:first.cursor});
    await sql("INSERT INTO incoming.fixture VALUES(10,'live',3)");
    // Drop the first socket just after COM_BINLOG_DUMP is sent. The next
    // connection must request the same file position and apply the row once.
    let attempts = 0, interrupted = false;
    const reconnect = async () => {
      const client = await connect();
      if (++attempts === 1) {
        const socket = client.connection.stream;
        const write = socket.write.bind(socket);
        socket.write = (chunk, ...args) => {
          const result = write(chunk, ...args);
          if (chunk[4] === 0x12) {
            interrupted = true;
            socket.destroy();
          }
          return result;
        };
      }
      return client;
    };
    for await (const batch of server.followBinlog(reconnect, first.cursor, {sourceRetries:1, intervalMs:10})) {
      assert.ok(interrupted);
      assert.equal(attempts,2);
      assert.equal(batch.transactions, 1);
      assert.equal(batch.changes, 1);
      break;
    }
    assert.deepEqual(await server.query(select), await sql(select));
    await sql(typedTable);
    await server.query(typedTable);
    await sql("SET time_zone='+00:00'");
    const [{File:file,Position:position}] = await sql("SHOW BINARY LOG STATUS");
    for (const statement of typedWrites) await sql(statement);
    const batch = await server.pullBinlog(await connect(), {file,position});
    assert.equal(batch.changes,7);
    const reference = await connect();
    const local = await server.connect({dateStrings:true});
    try {
      await reference.query("SET time_zone='+00:00'");
      const [expected] = await reference.query({sql:typedSelect,dateStrings:true});
      assert.deepEqual((await local.query(typedSelect))[0], expected);
      await sql(jsonTable);
      await server.query(jsonTable);
      const [start] = await sql("SHOW BINARY LOG STATUS");
      for (const statement of jsonWrites) await sql(statement);
      await sql("INSERT INTO incoming.documents VALUES(5,?,0)", [JSON.stringify(["a".repeat(70000),32768,{},false])]);
      const jsonBatch = await server.pullBinlog(await connect(), {file:start.File,position:start.Position});
      assert.equal(jsonBatch.changes,11);
      const [original] = await reference.query(jsonSelect);
      const [imported] = await local.query(jsonSelect);
      assert.deepEqual(imported,original);
      const [raw] = await local.query({sql:jsonSelect,jsonStrings:true});
      assert.match(raw[0].doc,/18446744073709551615/);
      assert.equal(raw[1].doc,"null");
      assert.equal(raw[2].doc,null);
    } finally {
      await reference.end();
      await local.end();
    }
    const executed = async () => (await sql("SELECT @@global.gtid_executed AS g"))[0].g;
    const initial = {gtidSet:await executed()};
    await sql("INSERT INTO incoming.fixture VALUES(11,'first',4)");
    await sql("FLUSH BINARY LOGS");
    await sql("INSERT INTO incoming.fixture VALUES(12,'second',5)");
    const pull = async cursor => server.pullBinlog(await connect(),cursor);
    const applied = await pull(initial);
    assert.equal(applied.transactions,2);
    assert.equal(applied.cursor.gtidSet,await executed());
    assert.deepEqual(await pull(applied.cursor),{transactions:0,changes:0,cursor:applied.cursor});
    await sql("UPDATE incoming.fixture SET msg='resumed' WHERE id=11");
    const continued = await pull(applied.cursor);
    assert.equal(continued.changes,1);
    assert.equal(continued.cursor.gtidSet,await executed());
    assert.deepEqual(await server.query(select),await sql(select));
    const [latest] = await sql("SHOW BINARY LOG STATUS");
    await sql("PURGE BINARY LOGS TO ?",[latest.File]);
    await assert.rejects(pull(initial), {errno:1236});
    assert.equal((await pull(continued.cursor)).changes,0);
    const taggedWrite = async (tag,id) => {
      await sql("SET GTID_NEXT=?",["AUTOMATIC:"+tag]);
      try {
        await sql("INSERT INTO incoming.fixture VALUES(?,?,0)",[id,tag]);
      } finally {
        await sql("SET GTID_NEXT='AUTOMATIC'");
      }
    };
    await taggedWrite("Blue",13);
    await taggedWrite("green",14);
    await sql("FLUSH BINARY LOGS");
    await taggedWrite("blue",15);
    const tagged = await pull(continued.cursor);
    assert.equal(tagged.transactions,3);
    assert.equal(tagged.cursor.gtidSet,await executed());
    assert.equal((await pull(tagged.cursor)).changes,0);
    await taggedWrite("green",16);
    await sql("INSERT INTO incoming.fixture VALUES(17,'untagged',7)");
    const mixed = await pull(tagged.cursor);
    assert.equal(mixed.transactions,2);
    assert.equal(mixed.cursor.gtidSet,await executed());
    assert.deepEqual(await server.query(select),await sql(select));
    const beforeMigration = {gtidSet:await executed()};
    await sql("CREATE DATABASE inbound_ddl");
    await sql("USE inbound_ddl");
    await sql("CREATE TABLE items (id INT NOT NULL, label VARCHAR(40), PRIMARY KEY (id)) ENGINE=InnoDB");
    await sql("INSERT INTO items VALUES(1,'first'),(2,'second')");
    await sql("ALTER TABLE items ADD COLUMN score INT DEFAULT 5");
    await sql("CREATE INDEX ix_score ON items(score)");
    await sql("UPDATE items SET score=8 WHERE id=2");
    const expectedSet = await executed();
    const counts = [];
    for await (const batch of server.followBinlog(connect,beforeMigration,{ddlSchema:"inbound_ddl",checkpoint:"migration",signal:AbortSignal.timeout(15000)})) {
      counts.push(batch.changes);
      if (batch.cursor.gtidSet===expectedSet) break;
    }
    assert.deepEqual(counts,[0,0,2,0,0,1]);
    await server.crash();
    await server.restart();
    assert.equal((await server.getBinlogCheckpoint("migration")).gtidSet,expectedSet);
    const recovered = await server.pullBinlog(await connect(),beforeMigration,{checkpoint:"migration"});
    assert.equal(recovered.transactions,0);
    const rows = "SELECT * FROM inbound_ddl.items ORDER BY id";
    assert.deepEqual(await server.query(rows),await sql(rows));
  }, { version, executable: process.env.MYLITEDB_TEST_BINARY });
}

async function relayOrigin(primary, replica, version, password, dataDir) {
  const source = primary.query, sink = replica.query;
  const connect = () => mysql.createConnection({socketPath:primary.socketPath,user:"root",password});
  await source("CREATE DATABASE IF NOT EXISTS ddl_test");
  await source("USE ddl_test");
  const [{gtidSet}] = await source("SELECT @@global.gtid_executed AS gtidSet");
  const origin = async () => (await source("SELECT GTID_SUBTRACT(@@global.gtid_executed,?) AS delta",[gtidSet]))[0].delta;
  const config = {version,binlog:true,dataDir,executable:process.env.MYLITEDB_TEST_BINARY};
  const secret=randomBytes(16).toString("hex");
  const options = {checkpoint:"upstream",preserveGtid:true,ddlSchema:"ddl_test"};
  const resume = async relay => relay.pullBinlog(await connect(),{gtidSet},options);
  const pointAt = relay => sink("CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1', SOURCE_PORT=?, SOURCE_USER='forward', SOURCE_PASSWORD=?, SOURCE_SSL=0, GET_SOURCE_PUBLIC_KEY=1, SOURCE_CONNECT_RETRY=1, SOURCE_AUTO_POSITION=1",[relay.port,secret]);
  const verify = async relay => {
    const delta = await origin();
    assert.equal((await relay.query("SELECT @@global.gtid_executed AS g"))[0].g,delta);
    await sink("START REPLICA");
    const [{pending}] = await sink("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,8) AS pending",[delta]);
    if (pending) {
      const [s] = await sink("SHOW REPLICA STATUS");
      throw Error("relay timed out with IO "+s.Last_IO_Errno+" SQL "+s.Last_SQL_Errno);
    }
    const select = "SELECT * FROM ddl_test.relay_origin ORDER BY id";
    assert.deepEqual(await sink(select),await source(select));
    await sink("STOP REPLICA");
  };
  let checkpoint;
  await withServer(async relay => {
    await relay.query("CREATE USER 'forward'@'%' IDENTIFIED BY ?",[secret]);
    await relay.query("GRANT REPLICATION SLAVE ON *.* TO 'forward'@'%'");
    await relay.query("RESET BINARY LOGS AND GTIDS");
    await source("CREATE TABLE relay_origin(id INT PRIMARY KEY, label VARCHAR(24))");
    const created = await resume(relay);
    assert.equal(created.changes,0);
    await pointAt(relay);
    await verify(relay);
    // Leave one transaction in the old file while the replica is stopped.
    await source("INSERT INTO relay_origin VALUES(0,'before crash')");
    const held = await resume(relay);
    assert.equal(held.changes,1);
    checkpoint = held.cursor;
    process.kill(relay.pid,"SIGKILL");
  },config);
  await source("INSERT INTO relay_origin VALUES(1,'first')");
  await withServer(async relay => {
    assert.deepEqual(await relay.getBinlogCheckpoint("upstream"),checkpoint);
    const pull = () => resume(relay);
    assert.equal((await pull()).changes,1);
    assert.equal((await pull()).transactions,0);
    await pointAt(relay);
    await verify(relay);
    const tagged = async (tag,id) => {
      await source("SET GTID_NEXT=?",["AUTOMATIC:"+tag]);
      try {
        await source("INSERT INTO relay_origin VALUES(?,?)",[id,tag]);
      } finally {
        await source("SET GTID_NEXT='AUTOMATIC'");
      }
      assert.equal((await pull()).changes,1);
    };
    await tagged("orders",2);
    await tagged("returns",3);
    await verify(relay);
    await tagged("orders",4);
    await verify(relay);
    // DDL needs the Query event status. Each row event in one transaction
    // can have different check flags, regardless of the settings at COMMIT.
    await source("SET foreign_key_checks=0,unique_checks=0");
    try {
      await source("CREATE TABLE relay_child(id INT PRIMARY KEY,pid INT,CONSTRAINT relay_fk FOREIGN KEY(pid) REFERENCES relay_parent(id) ON UPDATE CASCADE ON DELETE CASCADE)");
      assert.equal((await pull()).transactions,1);
      await source("CREATE TABLE relay_parent(id INT PRIMARY KEY)");
      assert.equal((await pull()).transactions,1);
      await source("BEGIN");
      await source("INSERT INTO relay_child VALUES(1,99)");
      await source("SET foreign_key_checks=1");
      await source("INSERT INTO relay_child VALUES(2,NULL)");
      await source("SET unique_checks=1");
      await source("INSERT INTO relay_child VALUES(3,NULL)");
      await source("COMMIT");
      assert.equal((await pull()).changes,3);
    } finally {
      await source("ROLLBACK");
      await source("SET foreign_key_checks=1,unique_checks=1");
    }
    const writes = (await relay.query("SHOW BINLOG EVENTS IN 'binlog.000002'")).filter(e=>e.Event_type==="Write_rows");
    assert.deepEqual(writes.slice(-3).map(e=>e.Info.split("flags: ")[1]),[
      "STMT_END_F NO_FOREIGN_KEY_CHECKS_F RELAXED_UNIQUE_CHECKS_F",
      "STMT_END_F RELAXED_UNIQUE_CHECKS_F", "STMT_END_F",
    ].map(label => version==="8.4" ? label : label+" USE_SQL_FOREIGN_KEY_F"));
    await verify(relay);
    const children = "SELECT * FROM ddl_test.relay_child ORDER BY id";
    assert.deepEqual(await sink(children),await source(children));
    assert.deepEqual(await relay.query(children),await source(children));
    await assert.rejects(relay.query("INSERT INTO relay_child VALUES(4,99)"),{errno:1452});
    console.log(version, "relayed child-first DDL and mixed row check flags");
    // The child sorts before the parent. Replaying in table order or
    // emitting cascaded updates a second time breaks this transaction.
    await source("BEGIN");
    await source("INSERT INTO relay_parent VALUES(10)");
    await source("INSERT INTO relay_child VALUES(4,10)");
    await source("UPDATE relay_parent SET id=11 WHERE id=10");
    await source("SAVEPOINT keep_parent");
    await source("DELETE FROM relay_parent WHERE id=11");
    await source("ROLLBACK TO SAVEPOINT keep_parent");
    await source("SET unique_checks=0");
    await source("UPDATE relay_parent SET id=12 WHERE id=11");
    await source("SET unique_checks=1");
    await source("UPDATE relay_child SET id=5 WHERE pid=12");
    await source("COMMIT");
    assert.equal((await pull()).changes,version==="8.4" ? 5 : 7);
    await verify(relay);
    assert.deepEqual(await sink(children),await source(children));
    assert.deepEqual(await relay.query(children),await source(children));
    await source("DELETE FROM relay_parent WHERE id=12");
    assert.equal((await pull()).changes,version==="8.4" ? 1 : 2);
    await verify(relay);
    assert.deepEqual(await sink(children),await source(children));
    assert.deepEqual(await relay.query(children),await source(children));
    console.log(version, "relayed ordered writes, savepoint rollback and cascades");
    await relay.query("FLUSH BINARY LOGS");
    await relay.query("PURGE BINARY LOGS TO 'binlog.000003'");
    await tagged("returns",5);
    await source("UPDATE relay_origin SET label='resumed' WHERE id=1");
    assert.equal((await pull()).changes,1);
    await verify(relay);
    await sink("RESET REPLICA ALL");
  },config);
}
