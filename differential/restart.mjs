// Compare simulated node restarts to clean mysqld shutdown/startup cycles.
// All phases share one newly initialized, private MySQL data directory.
import assert from "node:assert/strict";
import { spawn, execFile } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { promisify } from "node:util";
import mysql from "mysql2/promise";
import { withCluster, withServer } from "mylitedb/testing";
import { selectedReleases } from "./releases.mjs";

const [release] = selectedReleases();
const [root, parent] = process.argv.slice(2);
if (!root || !parent || !process.env.MYLITEDB_REFERENCE_RELEASE) throw Error("Run via npm run test:differential");
const dir = await mkdtemp(resolve(parent,"restart-"));
const socketPath = join(dir,"m.s");
const bin = join(root,"bin","mysqld");
// --no-defaults also disables loading mysqld-auto.cnf.
const config = join(dir,"my.cnf");
await writeFile(config,"",{mode:0o600});
const args = [`--defaults-file=${config}`,`--plugin-dir=${root}/lib/plugin`,`--basedir=${root}`,`--datadir=${dir}/data`,
  "--disconnect-on-expired-password=OFF","--skip-networking","--mysqlx=OFF","--log-bin=binlog","--gtid-mode=ON","--enforce-gtid-consistency=ON","--event-scheduler=OFF",
  "--secure-file-priv=NULL","--innodb-buffer-pool-size=48M","--innodb-flush-log-at-trx-commit=2"];
await promisify(execFile)(bin,[...args,"--initialize-insecure"],{timeout:45000});

async function boot(run) {
  const child = spawn(bin,[...args,"--skip-replica-start",`--socket=${socketPath}`,`--pid-file=${dir}/mysqld.pid`],{stdio:["ignore","ignore","pipe"]});
  const exit = once(child,"exit");
  let log = "";
  child.stderr.on("data", chunk=>{log=(log+chunk).slice(-4000);});
  const connect = (options={}) => mysql.createConnection({socketPath,user:"root",...options});
  let db;
  try {
    for(let i=0;i<300 && child.exitCode===null;i++) {
      try { db=await connect(); break; } catch { await sleep(100); }
    }
    if (!db) throw Error(log || "MySQL startup timed out");
    await run(db,connect);
  } finally {
    db?.destroy();
    if (child.exitCode===null) child.kill("SIGTERM");
    const [code]=await exit;
    assert.equal(code,0,log);
  }
}

const snapshots = [];
async function logState(client) {
  const [files] = await client.query("SHOW BINARY LOGS");
  const [[{purged}]] = await client.query("SELECT @@global.gtid_purged AS purged");
  return {files:files.map(row=>row.Log_name),purged};
}
const identities = new Map();
async function executed(client, name) {
  const [[{uuid, ids}]] = await client.query("SELECT @@server_uuid AS uuid, @@global.gtid_executed AS ids");
  if (!identities.has(name)) identities.set(name, uuid);
  assert.equal(uuid, identities.get(name), name + " changed UUID across startup");
  return ids.replaceAll(uuid, "local").replaceAll(/\s/g, "");
}
const afterRestart = "CALL ddl_test.record_restart(2)";

async function readAsRole(open) {
  const conn = await open({user:"archive_app",password:"restart-fixture",database:"ddl_test"});
  try {
    const [rows] = await conn.query("SELECT id FROM restart_rows ORDER BY id");
    await assert.rejects(conn.query("INSERT INTO restart_rows VALUES(99)"), {errno:1142});
    return rows;
  } finally { await conn.end(); }
}

const activate = "ALTER EVENT ddl_test.restart_timer ON SCHEDULE AT CURRENT_TIMESTAMP + INTERVAL 1 SECOND ENABLE";
async function awaitTimer(db) {
  for (let i=0;i<150;i++) {
    const [rows] = await db.query("SELECT n FROM ddl_test.timer_rows");
    if (rows.length) {
      assert.deepEqual(rows,[{n:17}]);
      return;
    }
    await sleep(100);
  }
  throw Error("Restored event did not fire");
}

const queries = [
  "SELECT @@global.disconnect_on_expired_password AS disconnect_expired",
  "SELECT n FROM ddl_test.timer_rows",
  "SELECT EVENT_NAME,EVENT_TYPE,STATUS,ON_COMPLETION,EVENT_COMMENT,LAST_EXECUTED IS NOT NULL AS fired FROM information_schema.EVENTS WHERE EVENT_SCHEMA='ddl_test' ORDER BY EVENT_NAME",
  `SELECT @@global.max_connections AS connections_limit,@@global.max_execution_time AS query_limit,
     @@max_execution_time AS session_limit,@@global.time_zone AS zone_default,@@time_zone AS zone_local,
     @@global.sync_binlog AS sync_value,@@global.foreign_key_checks AS fk_default,
     @@unique_checks AS unique_local,@@event_scheduler AS scheduler,@@innodb_lock_wait_timeout AS lock_timeout`,
  "SELECT VARIABLE_NAME,VARIABLE_VALUE FROM performance_schema.persisted_variables ORDER BY VARIABLE_NAME",
  "SELECT VARIABLE_NAME,VARIABLE_SOURCE FROM performance_schema.variables_info WHERE VARIABLE_NAME IN ('time_zone','max_connections','max_execution_time','sync_binlog','disconnect_on_expired_password') ORDER BY VARIABLE_NAME",
];
queries.push("SELECT id FROM ddl_test.restart_rows ORDER BY id",
  "SELECT n FROM ddl_test.restart_audit ORDER BY n",
  "SELECT ROUTINE_NAME,SECURITY_TYPE,ROUTINE_COMMENT FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA='ddl_test' ORDER BY ROUTINE_NAME",
  "SELECT id FROM ddl_test.restart_visible ORDER BY id",
  "SELECT SECURITY_TYPE,CHECK_OPTION,IS_UPDATABLE FROM information_schema.VIEWS WHERE TABLE_SCHEMA='ddl_test' AND TABLE_NAME='restart_visible'");
const moveTriggeredTable = "ALTER TABLE ddl_test.restart_rows RENAME TO restart_other.moved";
const changes = [
  "CREATE TABLE ddl_test.restart_rows(id INT PRIMARY KEY)",
  "INSERT INTO ddl_test.restart_rows VALUES(1)",
  "CREATE SQL SECURITY INVOKER VIEW ddl_test.restart_visible AS SELECT id FROM ddl_test.restart_rows WHERE id>1 WITH CASCADED CHECK OPTION",
  "USE ddl_test",
  "CREATE DATABASE restart_other",
  "CREATE TABLE restart_audit(n INT)",
  "CREATE TABLE timer_rows(n INT)",
  "CREATE EVENT restart_timer ON SCHEDULE AT '2036-01-01' ON COMPLETION PRESERVE DISABLE COMMENT 'test' DO INSERT INTO timer_rows VALUES(17)",
  "CREATE EVENT periodic ON SCHEDULE EVERY 2 DAY STARTS '2036-01-01' ENDS '2036-02-01' DISABLE DO SELECT 1",
  "CREATE TRIGGER audit_restart AFTER INSERT ON restart_rows FOR EACH ROW INSERT INTO restart_audit VALUES(NEW.id)",
  "CREATE FUNCTION next_restart(n INT) RETURNS INT DETERMINISTIC RETURN n+1",
  "CREATE PROCEDURE record_restart(n INT) BEGIN INSERT INTO restart_visible VALUES(next_restart(n)); END",
  "ALTER PROCEDURE record_restart SQL SECURITY INVOKER COMMENT 'recovered'",
  "CREATE ROLE 'archive_reader'",
  "CREATE USER 'archive_app'@'%' IDENTIFIED BY 'restart-fixture'",
  "GRANT SELECT ON ddl_test.restart_rows TO 'archive_reader'",
  "GRANT 'archive_reader' TO 'archive_app'@'%'",
  "SET DEFAULT ROLE ALL TO 'archive_app'@'%'",
  "SET PERSIST max_connections=190",
  "SET GLOBAL max_connections=245",
  "SET PERSIST_ONLY max_execution_time=20000",
  "SET PERSIST_ONLY disconnect_on_expired_password=ON",
  "SET PERSIST_ONLY time_zone='+5:30'",
  "SET GLOBAL sync_binlog=22",
  "SET PERSIST foreign_key_checks=OFF",
  "SET PERSIST_ONLY unique_checks=OFF",
  "SET PERSIST_ONLY event_scheduler=ON",
  "SET PERSIST_ONLY innodb_lock_wait_timeout=85",
];

// Keep this channel stopped throughout. The private reference never dials out.
const configure = "CHANGE REPLICATION SOURCE TO SOURCE_HOST='west', SOURCE_PORT=3306, SOURCE_AUTO_POSITION=1, SOURCE_DELAY=3, SOURCE_CONNECT_RETRY=7, SOURCE_RETRY_COUNT=19 FOR CHANNEL 'mirror'";
const status = "SHOW REPLICA STATUS FOR CHANNEL 'mirror'";
function channel(row) {
  const fields = ["Channel_Name","Source_Host","Source_Port","Auto_Position","SQL_Delay",
    "Connect_Retry","Source_Retry_Count","Replica_IO_Running","Replica_SQL_Running"];
  return Object.fromEntries(fields.map(key=>[key,row[key]]));
}
let restored;
await withServer(async server=>{
  for(let phase=0;phase<3;phase++) {
    if (phase===1) await server.crash();
    if (phase) await server.restart();
    await boot(async (ref,open)=>{
      if (!phase) {
        await ref.query("CREATE DATABASE ddl_test");
        await ref.query("RESET BINARY LOGS AND GTIDS");
        await ref.query(configure);
      }
      const [channels]=await ref.query(status);
      if (!phase) restored=channel(channels[0]);
      else assert.deepEqual(channel(channels[0]),restored);
      const client=await server.connect();
      const both=async sql=>{await ref.query(sql);await client.query(sql);};
      try {
        if (!phase) for(const sql of changes) await both(sql);
        const check=async()=>{
          const a=await open(), b=await server.connect();
          try {
            await assert.rejects(a.query(moveTriggeredTable),{errno:1435});
            await assert.rejects(b.query(moveTriggeredTable),{errno:1435});
            const snapshot = [];
            for (const sql of queries) {
              const [expected]=await a.query(sql), [actual]=await b.query(sql);
              snapshot.push(expected);
              assert.deepEqual(actual,expected,`startup ${phase+1}: ${sql}`);
            }
            const ids = await executed(a, "reference");
            assert.equal(await executed(b, "simulated"), ids);
            const visible = await readAsRole(open);
            assert.deepEqual(await readAsRole(opts=>server.connect(opts)), visible);
            snapshots.push({rows:snapshot, ids,logs:await logState(a),visible});
          } finally { await Promise.all([a.end(),b.end()]); }
        };
        await check();
        if (phase===0) {
          await both("BEGIN");
          await both("INSERT INTO ddl_test.restart_rows VALUES(2)");
          // Leave a transaction open for the shutdown to roll back.
          client.on("error",()=>{});
        }
        if(phase===1) {
          await both(afterRestart);
          await both(activate);
          await Promise.all([awaitTimer(ref),awaitTimer(client)]);
          await both("RESET PERSIST");
          await check();
        }
      } finally { if(phase) await client.end(); }
    });
  }
},{disconnectOnExpiredPassword:false, version:release.slice(0,release.lastIndexOf(".")),executable:process.env.MYLITEDB_TEST_BINARY});

// The simulated server above has stopped. Run a fresh dedicated wire process
// for each boot and compare committed rows alongside restored settings.
const persistedGlobalsDir = await mkdtemp(join(dir, "settings-"));
const executable = process.env.MYLITEDB_TEST_BINARY;
const version = release.slice(0, release.lastIndexOf("."));
for (let phase = 0; phase < 3; phase++) {
  await withServer(async server => {
    if (!phase) {
      for (const sql of changes) await server.query(sql);
    }
    const check = async () => {
      const client = await server.connect();
      try {
        await assert.rejects(client.query(moveTriggeredTable),{errno:1435});
        const {rows:expected, ids,logs,visible} = snapshots.shift();
        assert.deepEqual(await readAsRole(opts=>server.connect(opts)), visible);
        assert.deepEqual(await logState(client),logs, "recovered binary log index");
        assert.equal(await executed(client, "persistent"), ids);
        for (const [i, sql] of queries.entries()) {
          assert.deepEqual((await client.query(sql))[0], expected[i], `process ${phase+1}: ${sql}`);
        }
      } finally { await client.end(); }
    };
    await check();
    if (!phase) {
      await server.query("BEGIN");
      await server.query("INSERT INTO ddl_test.restart_rows VALUES(2)");
      // No shutdown hooks can flush rows or settings. withServer waits for exit.
      process.kill(server.pid, "SIGKILL");
    } else if (phase === 1) {
      await server.query(afterRestart);
      await server.query(activate);
      const timerClient = await server.connect();
      try {await awaitTimer(timerClient);} finally {await timerClient.end();}
      await server.query("RESET PERSIST");
      await check();
    }
  }, {version, executable, disconnectOnExpiredPassword:false, persistedGlobalsDir, dataDir:persistedGlobalsDir, binlog:true, binlogAccounts:true});
}
assert.equal(snapshots.length, 0);
const clusterDir=await mkdtemp(join(dir,"cluster-"));
for(let phase=0;phase<3;phase++) {
  await withCluster(async ({replicas:[replica]})=>{
    if(!phase) {
      await replica.stopReplication();
      await replica.query("RESET REPLICA ALL");
      await replica.query(configure);
    }
    const [row]=await replica.query(status);
    assert.deepEqual(channel(row),restored,`replication channel boot ${phase+1}`);
  },{version,executable,clusterDir,nodes:[{alias:"west"},{alias:"east"}]});
}
console.log(release,"scheduled events, routine and trigger execution, view metadata and writes, account access, persisted settings, variable sources, rollback, two restarts, UUID, GTID and log rotation and stopped channel recovery matched");

if (process.env.MYLITEDB_GROUP_REPLICATION === "1") {
  const {groupStartup} = await import("./group-replication.mjs");
  const dataDir = await mkdtemp(join(dir,"plugin-"));
  for (let phase=0;phase<3;phase++) {
    await boot(async ref=>{
      const expected = await groupStartup(async (...args)=>(await ref.query(...args))[0],phase);
      await withServer(async server=>{
        const actual = await groupStartup(server.query.bind(server),phase);
        assert.deepEqual(actual, expected);
      },{version, executable, dataDir, persistedGlobalsDir:dataDir});
    });
  }
  console.log(release,"Group Replication plugin and persisted settings matched after two restarts");
}
