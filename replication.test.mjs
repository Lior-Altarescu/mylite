import { test } from "node:test";
import assert from "node:assert/strict";
import { MyLiteDBServer } from "mylitedb/server";
import { withCluster, withServer } from "mylitedb/testing";
const executable = process.env.MYLITEDB_TEST_BINARY;
const start = (alias, extra) => MyLiteDBServer.start({executable, alias, ...extra});

async function replicationUser(server) {
  await server.query("CREATE USER 'repl'@'%' IDENTIFIED BY 'fixture'");
  await server.query("GRANT REPLICATION SLAVE ON *.* TO 'repl'@'%'");
}

async function follow(replica, source, password = "fixture") {
  await replica.query(
    "CHANGE REPLICATION SOURCE TO SOURCE_HOST=?, SOURCE_PORT=?, SOURCE_USER='repl', SOURCE_PASSWORD=?, SOURCE_AUTO_POSITION=1",
    [source.getHost(), source.advertisedPort, password],
  );
  await replica.startReplication();
}

test("independent servers bootstrap and follow a chain with their own credentials", async (t) => {
  const [a, b, c] = await Promise.all([start("mysql-primary"), start("middle"), start()]);
  t.after(() => Promise.all([a.stop(), b.stop(), c.stop()]));
  await assert.rejects(start("MYSQL-PRIMARY"), /duplicate/i);
  await replicationUser(a);
  await a.query("CREATE TABLE item(id INT PRIMARY KEY)");
  await a.query("INSERT INTO item VALUES (1)");
  await assert.rejects(follow(b, a, "wrong"), { errno: 1045 });
  await assert.rejects(b.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='mysql-primary'"), {errno:1045});
  await follow(b, a);
  await follow(c, b);
  const [status] = await b.query("SHOW REPLICA STATUS");
  assert.equal(status.Source_Host, "mysql-primary");
  assert.equal(status.Source_Port, 3306);
  assert.equal((await a.query("SHOW REPLICAS"))[0].Host, "middle");
  assert.deepEqual(await c.query("SELECT * FROM item"), [{id:1}]);
  await a.query("INSERT INTO item VALUES (2)");
  assert.deepEqual(await c.query("SELECT * FROM item ORDER BY id"), [{id:1},{id:2}]);
  await assert.rejects(b.connect({password:a.getPassword()}),{errno:1045});
  const fresh = await b.connect();
  await fresh.end();
  await a.stop();
  assert.equal(a.online, false);
  await b.query("INSERT INTO item VALUES (3)");
  assert.deepEqual(await c.query("SELECT id FROM item WHERE id=3"), [{id:3}]);
  await assert.rejects(a.connect(), /stopped/i);
});

test("loopback source by port, RESET MASTER and bidirectional replication", async (t) => {
  const [a,b] = await Promise.all([start(undefined, {version:"8.4"}),start()]);
  t.after(() => Promise.all([a.stop(), b.stop()]));
  for (const [i,server] of [a,b].entries()) {
    await replicationUser(server);
    assert.ok((await server.query("SHOW BINARY LOG STATUS"))[0].Executed_Gtid_Set);
    await server.query(i ? "RESET BINARY LOGS AND GTIDS" : "RESET MASTER");
    const [status] = await server.query("SHOW BINARY LOG STATUS");
    assert.equal(status.Position, 158);
    assert.equal(status.Executed_Gtid_Set, "");
    assert.deepEqual(await server.query("SELECT @@global.gtid_executed AS e, @@global.gtid_purged AS p"), [{e:"",p:""}]);
  }
  await follow(a,b);
  await follow(b,a);
  await a.query("CREATE TABLE dual_write(k INT)");
  await b.query("INSERT INTO dual_write VALUES (42)");
  assert.deepEqual(await a.query("SELECT * FROM dual_write"), [{k:42}]);
  await assert.rejects(a.query("RESET MASTER"), {errno:3081});
});

test("cluster aliases survive promotion, support explicit ports and never resolve arbitrary hosts", async () => {
  await withCluster(async (cluster) => {
    const [a,b,c] = cluster.nodes;
    assert.deepEqual(cluster.nodes.map(n=>n.getHost()),["alpha","beta","gamma"]);
    assert.equal(a.connectionOptions.host,"127.0.0.1");
    await c.stopReplication();
    await assert.rejects(c.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='external.example',SOURCE_PORT=?", [a.port]), {errno:1200});
    await assert.rejects(c.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='beta',SOURCE_PORT=3306"),{errno:1200});
    await c.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='beta',SOURCE_PORT=3307");
    await c.startReplication();
    await a.query("CREATE TABLE table1 (i INT)");
    await cluster.waitForReplication();
    await cluster.promote(0);
    for (const replica of [a,c]) {
      const [s] = await replica.query("SHOW REPLICA STATUS");
      assert.equal(s.Source_Host,"beta");
      assert.equal(s.Source_Port,3307);
    }
    assert.equal(b, cluster.primary);
  },{executable,nodes:[{alias:"alpha"},{alias:"beta",advertisedPort:3307},{alias:"gamma"}]});
});

test("an ordinary session cannot clear the server log", async () => withServer(async s=>{
  await s.query("CREATE USER 'limited'@'%' IDENTIFIED BY 'pw'");
  await s.query("GRANT SELECT ON *.* TO 'limited'@'%'");
  const c=await s.connect({user:"limited",password:"pw"});
  try { await assert.rejects(c.query("RESET BINARY LOGS AND GTIDS"), {errno:1227}); }
  finally { await c.end(); }
},{executable}));

test("stopping one server releases its port and alias before stop resolves", async (t) => {
  const keeper = await start("keeper");
  t.after(() => keeper.stop());
  const first = await start("reusable");
  t.after(() => first.stop());
  await first.query("CREATE TABLE old_state(i INT)");
  const { port } = first;
  await first.stop();
  const replacement = await start("reusable", { port });
  t.after(() => replacement.stop());
  assert.equal(replacement.port, port);
  assert.deepEqual(await replacement.query("SHOW TABLES"), []);
  assert.deepEqual(await keeper.query("SELECT 1 AS n"), [{ n: 1 }]);
});

test("a cluster detects a one-sided log reset and resumes after both histories reset", async () => {
  await withCluster(async ({ primary, replicas: [replica] }) => {
    await primary.query("CREATE TABLE retained(i INT)");
    await replica.stopReplication();
    await primary.query("RESET BINARY LOGS AND GTIDS");
    await replica.startReplication();
    const [status] = await replica.query("SHOW REPLICA STATUS");
    assert.equal(status.Replica_SQL_Running, "No");
    await replica.stopReplication();
    await replica.query("RESET BINARY LOGS AND GTIDS");
    await replica.startReplication();
    await primary.query("INSERT INTO retained VALUES (8)");
    assert.deepEqual(await replica.query("SELECT * FROM retained"), [{ i: 8 }]);
  }, { executable });
});

test("independent replicas can reparent by alias after their primary stops", async (t) => {
  const [source, next, leaf] = await Promise.all([
    start("source"), start("next"), start("leaf"),
  ]);
  t.after(() => Promise.all([source.stop(), next.stop(), leaf.stop()]));
  await replicationUser(source);
  await follow(next, source);
  await follow(leaf, source);
  await source.query("CREATE TABLE failover(id INT)");
  await source.stop();
  await assert.rejects(follow(leaf, source), { errno: 1200 });
  await follow(leaf, next);
  await next.query("INSERT INTO failover VALUES (42)");
  assert.deepEqual(await leaf.query("SELECT * FROM failover"), [{ id: 42 }]);
  assert.equal((await leaf.query("SHOW REPLICA STATUS"))[0].Source_Host, "next");
});

test("named channels preserve source configuration across RESET and isolate the default channel", async () => {
  await withCluster(async ({ primary, replicas: [replica] }) => {
    const client = await replica.connect();
    const query = async sql => (await client.query(sql))[0];
    try {
      await query("STOP REPLICA FOR CHANNEL ''");
      await query("RESET REPLICA ALL FOR CHANNEL ''");
      const change = "CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1', SOURCE_PORT=" +
        primary.port + ", SOURCE_AUTO_POSITION=1, SOURCE_DELAY=5 FOR CHANNEL ";
      await assert.rejects(query(change + "'" + "x".repeat(65) + "'"), { errno: 3076 });
      await assert.rejects(query(change + "'group_replication_applier'"), { errno: 3139 });
      await query(change + "'East'");
      await assert.rejects(query(change + "'West'"), { errno: 1235 });
      assert.deepEqual(await query("SHOW REPLICA STATUS FOR CHANNEL ''"), []);
      const status = async () => (await query("SHOW REPLICA STATUS FOR CHANNEL 'EAST'"))[0];
      assert.equal((await status()).Channel_Name, "east");
      assert.equal((await status()).SQL_Delay, 5);
      await query("RESET REPLICA FOR CHANNEL 'east'");
      assert.equal((await status()).SQL_Delay, 0);
      assert.equal((await status()).Source_Port, primary.port);
      await query("START REPLICA FOR CHANNEL 'east'");
      await assert.rejects(query("RESET REPLICA FOR CHANNEL 'east'"), { errno: 3081 });
      await query("START REPLICA SQL_THREAD FOR CHANNEL 'east'");
      assert.equal((await query("SHOW WARNINGS"))[0].Code, 3083);
      await query("STOP REPLICA IO_THREAD FOR CHANNEL 'east'");
      await query("STOP REPLICA IO_THREAD FOR CHANNEL 'east'");
      assert.deepEqual(await query("SHOW WARNINGS"), [{
        Level: "Note", Code: 3084, Message: "Replication thread(s) for channel 'east' are already stopped.",
      }]);
      assert.equal((await status()).Replica_SQL_Running, "Yes");
      await query("STOP REPLICA FOR CHANNEL 'east'");
      await query("RESET REPLICA ALL FOR CHANNEL 'east'");
      await assert.rejects(status(), { errno: 3074 });
      assert.deepEqual(await query("SHOW REPLICA STATUS"), []);
    } finally {
      await client.end();
    }
  }, { executable });
});

test("replication operators can configure channels without RELOAD or monitor access", async () => {
  await withCluster(async ({ primary, replicas: [replica] }) => {
    await primary.query("CREATE USER 'rpl_operator'@'%'");
    await primary.query("GRANT SELECT ON ddl_test.* TO 'rpl_operator'@'%'");
    await primary.query("GRANT REPLICATION_SLAVE_ADMIN ON *.* TO 'rpl_operator'@'%'");
    const client = await replica.connect({ user: "rpl_operator", password: "" });
    try {
      await client.query("STOP REPLICA");
      await client.query("CHANGE REPLICATION SOURCE TO SOURCE_DELAY=1 FOR CHANNEL ''");
      await assert.rejects(client.query("RESET REPLICA"), { errno: 1227 });
      await assert.rejects(client.query("SHOW REPLICA STATUS"), { errno: 1227 });
      await assert.rejects(client.query("SHOW REPLICAS"), { errno: 1227 });
      assert.equal((await replica.query("SHOW REPLICA STATUS"))[0].SQL_Delay, 1);
      await client.query("START REPLICA");
    } finally {
      await client.end();
    }
  }, { executable });
});

test("replication configuration tracks source defaults, option changes, warnings and resets", async () => {
  await withCluster(async ({ primary, replicas: [r] }) => {
    const connection = "performance_schema.replication_connection_configuration";
    const applier = "performance_schema.replication_applier_configuration";
    const config = async () => (await r.query("SELECT * FROM " + connection))[0];
    const change = options => r.query("CHANGE REPLICATION SOURCE TO " + options);
    await r.query("STOP REPLICA");
    await r.query("RESET REPLICA ALL");
    await r.query("SET GLOBAL replica_net_timeout=9");
    assert.deepEqual(await r.query("SELECT * FROM " + connection), []);
    assert.deepEqual(await r.query("SELECT * FROM " + applier), []);
    await change("SOURCE_HOST='origin', SOURCE_PORT=3307, SOURCE_DELAY=3");
    const initial = await config();
    assert.equal(initial.HOST, primary.getHost());
    assert.equal(initial.PORT, 3307);
    assert.equal(initial.SSL_ALLOWED, "NO");
    assert.equal(initial.HEARTBEAT_INTERVAL, 4.5);
    await change("SOURCE_CONNECT_RETRY=8, SOURCE_RETRY_COUNT=27, SOURCE_HEARTBEAT_PERIOD=1.25, " +
      "GET_SOURCE_PUBLIC_KEY=1, SOURCE_SSL=1");
    const saved = await config();
    assert.equal(saved.CONNECTION_RETRY_INTERVAL, 8);
    assert.equal(saved.CONNECTION_RETRY_COUNT, 27);
    assert.equal(saved.GET_PUBLIC_KEY, "YES");
    assert.equal(saved.SSL_ALLOWED, "YES");
    assert.equal(saved.HEARTBEAT_INTERVAL, 1.25);
    await assert.rejects(change("SOURCE_RETRY_COUNT=6, SOURCE_DELAY=2147483648"), { errno: 1729 });
    assert.deepEqual(await config(), saved);
    await r.query("RESET REPLICA");
    assert.deepEqual(await config(), saved);
    assert.deepEqual(await r.query("SELECT DESIRED_DELAY FROM " + applier), [{ DESIRED_DELAY: 0 }]);
    await change("SOURCE_HEARTBEAT_PERIOD=0.0001");
    assert.equal((await r.query("SHOW WARNINGS"))[0].Code, 1703);
    assert.equal((await config()).HEARTBEAT_INTERVAL, 0);
    await change("SOURCE_HEARTBEAT_PERIOD=10");
    assert.equal((await r.query("SHOW WARNINGS"))[0].Code, 1704);
    await assert.rejects(r.query("SELECT @@session.replica_net_timeout"), { errno: 1238 });
  }, { executable, version: "8.4", nodes: [{ alias: "origin", advertisedPort: 3307 }, { alias: "copy" }] });
});

async function clusterDirectory(t) {
  const {mkdtemp,rm}=await import("node:fs/promises");
  const {tmpdir}=await import("node:os");
  const {join}=await import("node:path");
  const path=await mkdtemp(join(tmpdir(),"mylitedb-cluster-"));
  t.after(()=>rm(path,{recursive:true,force:true}));
  return path;
}

test("clusterDir restores a named chain, stopped receiver and promoted primary across processes",async t=>{
  const clusterDir=await clusterDirectory(t);
  const opts={executable,clusterDir,binlog:true,nodes:[{alias:"west"},{alias:"east"},{alias:"leaf"}],
    initSql:"CREATE TABLE saved_rows(id INT PRIMARY KEY); INSERT INTO saved_rows VALUES(1)"};
  const identities=cluster=>Promise.all(cluster.nodes.map(async n=>(await n.query("SELECT @@server_uuid AS uuid"))[0].uuid));
  const rows="SELECT id FROM saved_rows ORDER BY id";
  let uuids;
  await withCluster(async cluster=>{
    uuids=await identities(cluster);
    assert.equal(new Set(uuids).size,3);
    await assert.rejects(withCluster(async()=>{},opts),/Cannot lock cluster/);
    const [primary,,leaf]=cluster.nodes;
    await primary.query("INSERT INTO saved_rows VALUES(2)");
    await cluster.waitForReplication();
    await leaf.stopReplication();
    await leaf.query("RESET REPLICA ALL");
    await leaf.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='east', SOURCE_PORT=3306, SOURCE_AUTO_POSITION=1, SOURCE_CONNECT_RETRY=7, SOURCE_RETRY_COUNT=19 FOR CHANNEL 'mirror'");
    await leaf.query("START REPLICA FOR CHANNEL 'mirror'");
    await leaf.query("STOP REPLICA IO_THREAD FOR CHANNEL 'mirror'");
    process.kill(primary.pid,"SIGKILL");
  },opts);
  await assert.rejects(withCluster(async()=>{},{...opts,nodes:[opts.nodes[1],opts.nodes[0],opts.nodes[2]]}),/Incompatible cluster topology/);
  await withCluster(async cluster=>{
    assert.deepEqual(await identities(cluster),uuids);
    const [primary,east,leaf]=cluster.nodes;
    const [status]=await leaf.query("SHOW REPLICA STATUS");
    assert.equal(status.Source_Host,"east");
    assert.equal(status.Source_UUID,uuids[1]);
    assert.equal(status.Channel_Name,"mirror");
    assert.equal(status.Connect_Retry,7);
    assert.equal(status.Source_Retry_Count,19);
    assert.equal(status.Replica_IO_Running,"No");
    assert.equal(status.Replica_SQL_Running,"Yes");
    await primary.query("INSERT INTO saved_rows VALUES(3)");
    assert.deepEqual(await leaf.query(rows),[{id:1},{id:2}]);
    await leaf.query("START REPLICA IO_THREAD FOR CHANNEL 'mirror'");
    await cluster.waitForReplication();
    assert.deepEqual(await leaf.query(rows),[{id:1},{id:2},{id:3}]);
    for(const n of [east,leaf]) assert.equal((await n.query("SHOW BINLOG EVENTS IN 'binlog.000002'")).filter(e=>e.Event_type==="Write_rows").length,1);
    assert.equal(await cluster.promote(0),east);
    await east.query("INSERT INTO saved_rows VALUES(4)");
    await cluster.waitForReplication();
  },opts);
  await withCluster(async cluster=>{
    assert.deepEqual(await identities(cluster),uuids);
    assert.equal(cluster.primary,cluster.nodes[1]);
    await cluster.primary.query("INSERT INTO saved_rows VALUES(5)");
    await cluster.waitForReplication();
    for (const node of cluster.nodes) {
      assert.deepEqual(await node.query(rows),[1,2,3,4,5].map(id=>({id})));
      const [vars]=await node.query("SELECT @@global.read_only AS ro");
      assert.equal(vars.ro,Number(node!==cluster.primary));
    }
  },opts);
});

test("clusterDir keeps a lagging replica separate until explicit reseed",async t=>{
  const opts={executable,clusterDir:await clusterDirectory(t),initSql:"CREATE TABLE behind(id INT PRIMARY KEY)"};
  await withCluster(async ({primary,replicas:[replica]})=>{
    await replica.stopReplication();
    await primary.query("INSERT INTO behind VALUES(1)");
  },opts);
  await withCluster(async cluster=>{
    const [replica]=cluster.replicas;
    await replica.startReplication();
    assert.equal((await replica.query("SHOW REPLICA STATUS"))[0].Last_IO_Errno,13114);
    assert.deepEqual(await replica.query("SELECT * FROM behind"),[]);
    await assert.rejects(cluster.promote(0),/stale/);
    await replica.crash();
    await cluster.reseed(0);
    await replica.restart();
    await cluster.waitForReplication();
    assert.deepEqual(await replica.query("SELECT * FROM behind"),[{id:1}]);
  },opts);
  await withCluster(async cluster=>{
    await cluster.primary.query("INSERT INTO behind VALUES(2)");
    await cluster.waitForReplication();
    assert.deepEqual(await cluster.replicas[0].query("SELECT * FROM behind ORDER BY id"),[{id:1},{id:2}]);
  },opts);
});

test("clusterDir rejects failed topology saves and corrupted records",async t=>{
  const {mkdir,rename,rmdir,writeFile}=await import("node:fs/promises");
  const {join}=await import("node:path");
  const clusterDir=await clusterDirectory(t);
  const opts={executable,clusterDir};
  await withCluster(async cluster=>{
    const [primary,replica]=cluster.nodes;
    // Windows locks the parent of an open cluster. Block the atomic
    // replacement at its destination without moving any open files.
    const topology = join(clusterDir, "mylitedb-cluster-v1.json");
    await rename(topology, topology + ".saved");
    await mkdir(topology);
    try {
      await assert.rejects(cluster.promote(0),/Failed to save cluster topology/);
      await assert.rejects(replica.stopReplication(),/Failed to save cluster topology/);
      assert.equal(cluster.primary,primary);
      const [status]=await replica.query("SHOW REPLICA STATUS");
      assert.equal(status.Replica_IO_Running,"Yes");
      assert.equal(status.Replica_SQL_Running,"Yes");
    } finally {
      await rmdir(topology);
      await rename(topology + ".saved", topology);
    }
    await replica.stopReplication();
  },opts);
  await writeFile(join(clusterDir,"mylitedb-cluster-v1.json"),"corrupt");
  await assert.rejects(withCluster(async()=>{},opts),/Invalid cluster topology/);
});

test("clusterDir isolates unlogged rows when recovered histories have the same GTIDs",async t=>{
  const opts={executable,clusterDir:await clusterDirectory(t),initSql:"CREATE TABLE private_rows(id INT PRIMARY KEY)"};
  await withCluster(async ({primary})=>{
    await primary.query("SET SESSION sql_log_bin=0");
    await primary.query("INSERT INTO private_rows VALUES(1)");
  },opts);
  await withCluster(async cluster=>{
    const [primary,replica]=cluster.nodes;
    await primary.query("INSERT INTO private_rows VALUES(2)");
    const [status]=await replica.query("SHOW REPLICA STATUS");
    assert.match(status.Last_SQL_Error,/diverged/);
    assert.deepEqual(await replica.query("SELECT * FROM private_rows"),[]);
    await assert.rejects(cluster.promote(0),/divergent/);
  },opts);
});

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version + " single-member group lifecycle", async () => {
    const {groupLifecycle} = await import("./differential/group-replication.mjs");
    await withServer(async server=>{
      const events = await groupLifecycle(server.query.bind(server),version,33061);
      const online = events.flat().find(row=>row?.MEMBER_STATE==="ONLINE");
      assert.equal(online.MEMBER_ROLE,"PRIMARY");
      assert.equal(online.MEMBER_COMMUNICATION_STACK,version.startsWith("26.") ? "MySQL" : "XCom");
    },{version,executable});
  });
}

test("single-member MySQL stack checks recovery identity and operator privileges at startup", async () => {
  await withServer(async server => {
    const query = server.query.bind(server);
    const startGroup = "START GROUP_REPLICATION";
    const configure = password => query(
      "CHANGE REPLICATION SOURCE TO SOURCE_USER='recovery', SOURCE_PASSWORD=? FOR CHANNEL 'group_replication_recovery'",
      [password],
    );
    await assert.rejects(query("INSTALL PLUGIN group_replication SONAME 'other.so'"));
    await query("INSTALL PLUGIN group_replication SONAME 'group_replication.so'");
    await query("SET GLOBAL group_replication_group_name='b4551d96-03a7-11f1-a56b-0242ac120002'");
    await query("SET GLOBAL group_replication_local_address=?", ["127.0.0.1:" + server.port]);
    await query("SET GLOBAL group_replication_bootstrap_group=ON");
    await query("CREATE USER 'recovery'@'127.0.0.1' IDENTIFIED BY 'fixture'");
    await query("GRANT REPLICATION SLAVE, CONNECTION_ADMIN ON *.* TO 'recovery'@'127.0.0.1'");
    await configure("fixture");
    await assert.rejects(query(startGroup), {errno:3092});
    await query("GRANT GROUP_REPLICATION_STREAM ON *.* TO 'recovery'@'127.0.0.1'");
    await configure("wrong");
    await assert.rejects(query(startGroup), {errno:3092});
    await configure("fixture");
    await query("CREATE USER 'operator'@'%' IDENTIFIED BY 'fixture'");
    await query("GRANT SELECT ON *.* TO 'operator'@'%'");
    const denied = await server.connect({user:"operator",password:"fixture"});
    try {
      await assert.rejects(denied.query(startGroup), {errno:1227});
    } finally { await denied.end(); }
    await query("GRANT GROUP_REPLICATION_ADMIN ON *.* TO 'operator'@'%'");
    const client = await server.connect({user:"operator",password:"fixture"});
    try {
      await client.query(startGroup);
      await assert.rejects(query("UNINSTALL PLUGIN group_replication"), {errno:3093});
      await client.query("STOP GROUP_REPLICATION");
    } finally { await client.end(); }
    await assert.rejects(query("CREATE TABLE blocked(id INT)"), {errno:1290});
    await query("SET GLOBAL read_only=OFF");
    await query("DROP USER 'recovery'@'127.0.0.1'");
    await assert.rejects(query(startGroup), {errno:3092});
    await server.restart();
    assert.deepEqual(await query("SELECT MEMBER_STATE FROM performance_schema.replication_group_members"), [{MEMBER_STATE:"OFFLINE"}]);
    await assert.rejects(query(startGroup), {errno:3092});
  }, {version:"26.10",executable});
});

test("group settings survive simulated and process restarts until reset", async t => {
  const {groupStartup} = await import("./differential/group-replication.mjs");
  const options = {version:"8.4",executable};
  const snapshots = [];
  await withServer(async server=>{
    for (let phase=0;phase<3;phase++) {
      if (phase) await server.restart();
      snapshots.push(await groupStartup(server.query.bind(server),phase));
    }
  },options);
  const dataDir = await clusterDirectory(t);
  const durable = {...options, dataDir, persistedGlobalsDir:dataDir};
  for (let phase=0;phase<3;phase++) {
    await withServer(async server=>{
      assert.deepEqual(await groupStartup(server.query.bind(server),phase),snapshots[phase]);
    },durable);
  }
  await withServer(async server=>{
    assert.deepEqual(await server.query("SELECT MEMBER_STATE FROM performance_schema.replication_group_members"),[]);
  },durable);
});

test("group plugin changes are atomic and settings outlive uninstall", async t=>{
  const {mkdir,rename,writeFile} = await import("node:fs/promises");
  const {join} = await import("node:path");
  const parent = await clusterDirectory(t);
  const dataDir = join(parent,"store");
  await mkdir(dataDir);
  const options = {version:"8.4",executable,dataDir,persistedGlobalsDir:dataDir};
  const install = "INSTALL PLUGIN group_replication SONAME 'group_replication.so'";
  const uninstall = "UNINSTALL PLUGIN group_replication";
  const weight = "SELECT @@group_replication_member_weight AS wt";
  await withServer(async server=>{
    await server.query(install);
    await server.query("SET PERSIST group_replication_member_weight=70");
    if (process.platform !== "win32") {
      const moved = join(parent,"moved");
      await rename(dataDir,moved);
      try {
        await assert.rejects(server.query("SET PERSIST group_replication_member_weight=28"),{errno:1105});
        await assert.rejects(server.query(uninstall),{errno:1105});
        assert.deepEqual(await server.query(weight),[{wt:70}]);
      } finally {
        await rename(moved,dataDir);
      }
    }
    await server.query(uninstall);
  },options);
  await withServer(async server=>{
    await assert.rejects(server.query(weight),{errno:1193});
    await server.query(install);
    assert.deepEqual(await server.query(weight),[{wt:70}]);
  },options);
  await writeFile(join(dataDir,"mylitedb-group-plugin-v1"),"X");
  await assert.rejects(MyLiteDBServer.start(options), /Invalid group plugin/);
});

test("single-member GTIDs survive reopening a durable binlog", async t => {
  const options = {version:"8.4", executable, binlog:true, dataDir:await clusterDirectory(t)};
  const {groupLifecycle} = await import("./differential/group-replication.mjs");
  const group = "b4551d96-03a7-11f1-a56b-0242ac120002";
  await withServer(async server => {
    await groupLifecycle(server.query.bind(server),"8.4",33061);
    const [status] = await server.query("SHOW BINARY LOG STATUS");
    assert.ok(status.Executed_Gtid_Set.includes(group + ":1-3"));
  }, options);
  await withServer(async server => {
    const [status] = await server.query("SHOW BINARY LOG STATUS");
    assert.ok(status.Executed_Gtid_Set.includes(group + ":1-3"));
    assert.deepEqual(await server.query("SELECT id FROM gr_test.items"), [{id:1}]);
    await server.query("INSERT INTO gr_test.items VALUES(2)");
    const [next] = await server.query("SHOW BINARY LOG STATUS");
    assert.ok(next.Executed_Gtid_Set.split(/,\s*/).includes(group + ":1-3"));
    assert.notEqual(next.Executed_Gtid_Set, status.Executed_Gtid_Set);
  }, options);
});

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version + " group pair recovers existing data and switches primary", async () => {
    const {simulatedPair} = await import("./differential/group-replication.mjs");
    await simulatedPair(version);
  });
}

for (const size of [1,3,7,1000000,9223372036854775807n]) {
  test("planned group switches reserve and reclaim GTID blocks of "+size, async () => {
    const {simulatedPair,groupBlocks} = await import("./differential/group-replication.mjs");
    await simulatedPair("8.4",groupBlocks,size);
  });
}

test("group joins validate the donor, protect local data and keep replica channels separate", async () => {
  const options = {version:"8.4",executable};
  await withServer(a => withServer(async b => {
    for (const [i,node] of [a,b].entries()) {
      await node.query("INSTALL PLUGIN group_replication SONAME 'group_replication.so'");
      await node.query("SET GLOBAL group_replication_group_name='b4551d96-03a7-11f1-a56b-0242ac120002'");
      await node.query("SET GLOBAL group_replication_local_address=?", ["127.0.0.1:" + (33061+i)]);
    }
    await a.query("SET SESSION sql_log_bin=OFF");
    await a.query("CREATE USER 'recover'@'127.0.0.1' IDENTIFIED BY 'fixture'");
    await a.query("GRANT REPLICATION SLAVE, GROUP_REPLICATION_STREAM ON *.* TO 'recover'@'127.0.0.1'");
    await a.query("SET SESSION sql_log_bin=ON");
    await a.query("SET GLOBAL group_replication_bootstrap_group=ON");
    await a.query("START GROUP_REPLICATION");
    await a.query("SET GLOBAL group_replication_bootstrap_group=OFF");
    const configure = password => b.query("CHANGE REPLICATION SOURCE TO SOURCE_USER='recover', SOURCE_PASSWORD=? FOR CHANNEL 'group_replication_recovery'",[password]);
    await configure("fixture");
    await assert.rejects(b.query("START GROUP_REPLICATION"), {errno:3092});
    await b.query("SET GLOBAL group_replication_group_seeds='127.0.0.1:33061'");
    await configure("wrong");
    await assert.rejects(b.query("START GROUP_REPLICATION"), {errno:3092});
    await configure("fixture");
    await b.query("START GROUP_REPLICATION");
    assert.deepEqual(await b.query("SHOW REPLICA STATUS"), []);
    assert.deepEqual(await a.query("SHOW REPLICAS"), []);
    const stats = "SELECT MEMBER_ID, VIEW_ID FROM performance_schema.replication_group_member_stats ORDER BY MEMBER_ID";
    const rows = await a.query(stats);
    assert.equal(rows.length,2);
    assert.equal(rows[0].VIEW_ID,rows[1].VIEW_ID);
    assert.deepEqual(await b.query(stats),rows);
    const [{uuid}] = await b.query("SELECT @@server_uuid AS uuid");
    const recovery = await a.connect({user:"recover",password:"fixture",database:undefined});
    try {
      await assert.rejects(recovery.query("SELECT group_replication_set_as_primary(?)",[uuid]),{errno:1227});
    } finally { await recovery.end(); }
    await a.query("CREATE TABLE after_join(id INT PRIMARY KEY)");
    const counts = "SELECT COUNT_TRANSACTIONS_CHECKED AS n, COUNT_TRANSACTIONS_LOCAL_PROPOSED AS proposed, COUNT_TRANSACTIONS_REMOTE_APPLIED AS applied FROM performance_schema.replication_group_member_stats ORDER BY COUNT_TRANSACTIONS_LOCAL_PROPOSED DESC";
    await a.query("START TRANSACTION");
    await a.query("INSERT INTO after_join VALUES (8)");
    await a.query("ROLLBACK");
    await a.query("START TRANSACTION");
    await a.query("INSERT INTO after_join VALUES (6)");
    await a.query("UPDATE after_join SET id=7 WHERE id=6");
    await a.query("COMMIT");
    for (const server of [a,b]) {
      assert.deepEqual(await server.query(counts), [
        {n:2,proposed:2,applied:0}, {n:2,proposed:0,applied:2},
      ]);
    }
    assert.deepEqual(await b.query("SELECT * FROM after_join"), [{id:7}]);
    await b.query("STOP GROUP_REPLICATION");
    for (let id=10; id<266; id++) {
      await a.query("INSERT INTO after_join VALUES (?)",[id]);
    }
    await b.query("START GROUP_REPLICATION");
    assert.deepEqual(await b.query("SELECT COUNT(*) AS n FROM after_join"), [{n:257}]);
    assert.deepEqual(await b.query(counts), [
      {n:258,proposed:258,applied:0}, {n:0,proposed:0,applied:0},
    ]);
    await b.query("STOP GROUP_REPLICATION");
    await b.query("SET GLOBAL read_only=OFF");
    await b.query("INSERT INTO after_join VALUES (8)");
    await assert.rejects(b.query("START GROUP_REPLICATION"), {errno:3092});
    assert.deepEqual(await b.query("SELECT * FROM after_join WHERE id < 10 ORDER BY id"), [{id:7},{id:8}]);
    assert.deepEqual(await a.query("SELECT MEMBER_ROLE FROM performance_schema.replication_group_members"), [{MEMBER_ROLE:"PRIMARY"}]);
  },options),options);
});

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version + " group election promotes a weighted survivor and fences a minority", async () => {
    const {simulatedElection} = await import("./differential/group-replication.mjs");
    await simulatedElection(version);
  });
}

test("equal group weights use UUID order and preserve unreachable peers with no majority timeout", async () => {
  const {simulatedElection} = await import("./differential/group-replication.mjs");
  await simulatedElection("8.4","tie");
});

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version + " group healing replays missed writes on the expelled primary", async () => {
    const {simulatedElection} = await import("./differential/group-replication.mjs");
    await simulatedElection(version,"heal");
  });
}

for (const reason of ["disabled", "revoked"]) {
  test("group healing keeps an expelled secondary read-only when recovery is " + reason, async () => {
    const {configureGroup} = await import("./differential/group-replication.mjs");
    const options = {version:"8.4",executable};
    await withServer(a => withServer(b => withServer(async c => {
      const nodes = [a,b,c].map(server=>({port:server.port,query:server.query.bind(server)}));
      let port=33060;
      await configureGroup(nodes,"8.4",()=>++port);
      if (reason==="disabled") await b.query("SET GLOBAL group_replication_autorejoin_tries=0");
      await a.query("SET GLOBAL group_replication_bootstrap_group=ON");
      try { await a.query("START GROUP_REPLICATION"); }
      finally { await a.query("SET GLOBAL group_replication_bootstrap_group=OFF"); }
      await b.query("START GROUP_REPLICATION");
      await c.query("START GROUP_REPLICATION");
      await a.query("CREATE TABLE before_split (id INT PRIMARY KEY)");
      await b.partition();
      await a.query("INSERT INTO before_split VALUES(5)");
      if (reason==="revoked") {
        await a.query("SET SESSION sql_log_bin=OFF");
        try { await a.query("REVOKE GROUP_REPLICATION_STREAM ON *.* FROM 'recovery'@'127.0.0.1'"); }
        finally { await a.query("SET SESSION sql_log_bin=ON"); }
      }
      await b.heal();
      assert.deepEqual(await b.query("SELECT MEMBER_STATE FROM performance_schema.replication_group_members"),[{MEMBER_STATE:"ERROR"}]);
      assert.deepEqual(await b.query("SELECT id FROM before_split"),[]);
      await assert.rejects(b.query("INSERT INTO before_split VALUES(6)"),{errno:1290});
      assert.deepEqual(await c.query("SELECT id FROM before_split"),[{id:5}]);
      if (reason==="revoked") {
        await assert.rejects(b.query("START GROUP_REPLICATION"),{errno:3092});
      } else {
        await b.query("START GROUP_REPLICATION");
        assert.deepEqual(await b.query("SELECT id FROM before_split"),[{id:5}]);
      }
    },options),options),options);
  });
}
for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version+" persisted group bootstrap restores the local primary", async t=>{
    const {autoBootstrap} = await import("./differential/group-replication.mjs");
    const {readFile} = await import("node:fs/promises");
    const {join} = await import("node:path");
    const dataDir = await clusterDirectory(t);
    const options = {version,executable,dataDir,persistedGlobalsDir:dataDir};
    const password = version.startsWith("26.") ? "test-only-recovery-secret" : null;
    await withServer(async server=>{
      options.port = server.port;
      await autoBootstrap(server.query.bind(server),version,server.port,0,password);
    },options);
    if (password) {
      const marker = await readFile(join(dataDir,"mylitedb-group-plugin-v1"));
      assert.ok(!marker.includes(password));
    }
    await withServer(async server=>{
      await autoBootstrap(server.query.bind(server),version,server.port,1,password);
    },options);
  });
}

test("automatic MYSQL stack bootstrap checks recovery credentials on each restart",async ()=>{
  const {autoBootstrap} = await import("./differential/group-replication.mjs");
  await withServer(async server=>{
    const q = server.query.bind(server);
    await autoBootstrap(q,"26.10",server.port,0,null);
    const members = "SELECT MEMBER_STATE FROM performance_schema.replication_group_members";
    const failed = async () => {
      await server.restart();
      assert.deepEqual(await q(members),[{MEMBER_STATE:"OFFLINE"}]);
      assert.deepEqual(await q("SELECT @@read_only AS ro, @@super_read_only AS sro"),[{ro:1,sro:1}]);
      await assert.rejects(q("CREATE DATABASE blocked"),{errno:1290});
      await q("SET GLOBAL read_only=OFF");
    };
    await failed();
    await q("CREATE USER 'recover'@'127.0.0.1' IDENTIFIED BY 'fixture'");
    await q("GRANT REPLICATION SLAVE,GROUP_REPLICATION_STREAM ON *.* TO 'recover'@'127.0.0.1'");
    const setPassword = password=>q("CHANGE REPLICATION SOURCE TO SOURCE_USER='recover', SOURCE_PASSWORD=? FOR CHANNEL 'group_replication_recovery'",[password]);
    await setPassword("wrong");
    await failed();
    await setPassword("fixture");
    await server.restart();
    assert.deepEqual(await q(members),[{MEMBER_STATE:"ONLINE"}]);
    await q("STOP GROUP_REPLICATION");
    await q("SET GLOBAL read_only=OFF");
    await q("DROP USER 'recover'@'127.0.0.1'");
    await failed();
  },{version:"26.10",executable});
});

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version+" crashed group primary returns as a read-only secondary", async ()=>{
    const {simulatedElection} = await import("./differential/group-replication.mjs");
    await simulatedElection(version,"crash-rejoin");
  });
  test(version+" restarted group secondary automatically rejoins and applies retained commits",async ()=>{
    const {simulatedGroupRestart} = await import("./differential/group-replication.mjs");
    await simulatedGroupRestart(version);
  });
}

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version+" group discovery and rejoin through a secondary seed", async ()=>{
    const {simulatedElection} = await import("./differential/group-replication.mjs");
    await simulatedElection(version,"seed");
  });
  test(version+" stopped member catches up through a new primary after the old donor leaves", async ()=>{
    const {simulatedElection} = await import("./differential/group-replication.mjs");
    await simulatedElection(version,"donor");
  });
}

for (const reason of ["expired","purged","revoked","alternate"]) {
  test(reason==="alternate" ? "group uses a secondary donor after the primary purges history" :
    "group donor switch refuses replay when recovery is "+reason, async ()=>{
    const {configureGroup} = await import("./differential/group-replication.mjs");
    const options = {version:"8.4",executable,binlog:true};
    await withServer(a=>withServer(b=>withServer(async c=>{
      let port = 33060;
      const nodes = [a,b,c].map(server=>({port:server.port,query:server.query.bind(server)}));
      await configureGroup(nodes,options.version,()=>++port);
      await a.query("SET GLOBAL group_replication_bootstrap_group=ON");
      try { await a.query("START GROUP_REPLICATION"); }
      finally { await a.query("SET GLOBAL group_replication_bootstrap_group=OFF"); }
      await b.query("START GROUP_REPLICATION");
      await c.query("START GROUP_REPLICATION");
      await a.query("CREATE TABLE donor_log(id INT PRIMARY KEY)");
      await b.query("STOP GROUP_REPLICATION");
      const history = "SELECT @@gtid_executed AS applied";
      const before = await b.query(history);
      await a.query("INSERT INTO donor_log VALUES (1)");
      if (reason==="alternate") {
        await a.query("FLUSH BINARY LOGS");
        const [{File}] = await a.query("SHOW BINARY LOG STATUS");
        await a.query("PURGE BINARY LOGS TO ?",[File]);
        await b.query("START GROUP_REPLICATION");
        assert.deepEqual(await b.query(history),await a.query(history));
        await a.query("INSERT INTO donor_log VALUES (2)");
        assert.deepEqual(await b.query("SELECT * FROM donor_log ORDER BY id"),[{id:1},{id:2}]);
        return;
      }
      await a.query("STOP GROUP_REPLICATION");
      // configureGroup creates independent, unlogged recovery accounts.
      async function localGrant(sql) {
        await c.query("SET SESSION sql_log_bin=OFF");
        try { await c.query(sql); }
        finally { await c.query("SET SESSION sql_log_bin=ON"); }
      }
      if (reason==="expired") {
        for(let id=2;id<=257;id++) await c.query("INSERT INTO donor_log VALUES (?)",[id]);
      } else if (reason==="purged") {
        await c.query("FLUSH BINARY LOGS");
        const [{File}] = await c.query("SHOW BINARY LOG STATUS");
        await c.query("PURGE BINARY LOGS TO ?",[File]);
      } else {
        await localGrant("REVOKE GROUP_REPLICATION_STREAM ON *.* FROM 'recovery'@'127.0.0.1'");
      }
      await assert.rejects(b.query("START GROUP_REPLICATION"),{errno:3092});
      assert.deepEqual(await b.query(history),before);
      assert.deepEqual(await b.query("SELECT * FROM donor_log"),[]);
      await assert.rejects(b.query("INSERT INTO donor_log VALUES (99)"),{errno:1290});
      if (reason==="revoked") {
        await localGrant("GRANT GROUP_REPLICATION_STREAM ON *.* TO 'recovery'@'127.0.0.1'");
        await b.query("START GROUP_REPLICATION");
        assert.deepEqual(await b.query("SELECT * FROM donor_log"),[{id:1}]);
      }
    },options),options),options);
  });
}

for (const version of ["8.4","9.7","26.7","26.10"]) {
  for (const binlog of [false,true]) {
    test(version+" durable group writers preserve reservations and rows on reopen with binlog="+binlog, async t=>{
      const {groupBlocks} = await import("./differential/group-replication.mjs");
      const options = {version,executable,binlog};
      const first = {...options,dataDir:await clusterDirectory(t)};
      const second = {...options,dataDir:await clusterDirectory(t)};
      const state = "SELECT @@server_uuid AS uuid, @@gtid_executed AS ids, @@gtid_purged AS purged";
      const read = "SELECT id FROM gr_test.items ORDER BY id";
      const expected = Array.from({length:25},(_,i)=>({id:i+1}));
      const saved = [];
      await withServer(a=>withServer(async b=>{
        let port = 33060;
        const nodes = [a,b].map(n=>({port:n.port,query:n.query.bind(n)}));
        await groupBlocks(nodes,version,()=>++port,7);
        for (const server of [a,b]) {
          saved.push(await server.query(state));
          assert.deepEqual(await server.query(read),expected);
        }
        assert.equal(saved[0][0].ids,saved[1][0].ids);
      },second),first);
      for (const [i,config] of [first,second].entries()) {
        await withServer(async server=>{
          const [restored] = await server.query(state);
          assert.equal(restored.uuid,saved[i][0].uuid);
          assert.equal(restored.ids,saved[i][0].ids);
          assert.deepEqual(await server.query(read),expected);
          if (!binlog) return;
          assert.equal(restored.purged,saved[i][0].purged);
          const [status] = await server.query("SHOW BINARY LOG STATUS");
          assert.equal(status.Executed_Gtid_Set,saved[i][0].ids);
          assert.ok((await server.query("SHOW BINARY LOGS")).length>=2);
        },config);
      }
    });
  }
}

test("failed durable group snapshots preserve membership, history and reservations",
  {skip:process.platform==="win32"},async t=>{
    const {mkdir,rename} = await import("node:fs/promises");
    const {join} = await import("node:path");
    const {configureGroup} = await import("./differential/group-replication.mjs");
    const parent = await clusterDirectory(t);
    const options = {version:"8.4",executable,binlog:true};
    const first = {...options,dataDir:join(parent,"first")};
    const second = {...options,dataDir:join(parent,"second")};
    for (const config of [first,second]) await mkdir(config.dataDir);
    async function failSnapshot(server,config,sql) {
      const before = await server.query("SHOW BINARY LOG STATUS");
      const moved = join(parent,"moved");
      await rename(config.dataDir,moved);
      try {
        await assert.rejects(server.query(sql),{errno:1105});
      } finally {
        await rename(moved,config.dataDir);
      }
      assert.deepEqual(await server.query("SHOW BINARY LOG STATUS"),before);
    }
    await withServer(a=>withServer(async b=>{
      let port = 33060;
      await configureGroup([a,b].map(n=>({port:n.port,query:n.query.bind(n)})),options.version,()=>++port);
      await a.query("SET GLOBAL group_replication_bootstrap_group=ON");
      try { await a.query("START GROUP_REPLICATION"); }
      finally { await a.query("SET GLOBAL group_replication_bootstrap_group=OFF"); }
      await a.query("CREATE TABLE group_rows(id INT PRIMARY KEY)");
      await failSnapshot(b,second,"START GROUP_REPLICATION");
      assert.deepEqual(await b.query("SELECT MEMBER_STATE FROM performance_schema.replication_group_members"),[{MEMBER_STATE:"OFFLINE"}]);
      await assert.rejects(b.query("SELECT * FROM group_rows"),{errno:1146});
      await b.query("START GROUP_REPLICATION");
      await a.query("INSERT INTO group_rows VALUES (1)");
      const sql = "INSERT INTO group_rows VALUES (2)";
      await failSnapshot(a,first,sql);
      for (const member of [a,b]) assert.deepEqual(await member.query("SELECT * FROM group_rows"),[{id:1}]);
      await a.query(sql);
      for (const member of [a,b]) {
        assert.deepEqual(await member.query("SELECT * FROM group_rows ORDER BY id"),[{id:1},{id:2}]);
        assert.match((await member.query("SHOW BINARY LOG STATUS"))[0].Executed_Gtid_Set,/:1-3$/);
      }
    },second),first);
  });

test("durable secondary can reopen the initial group snapshot before any subsequent writes",async t=>{
  const {configureGroup} = await import("./differential/group-replication.mjs");
  const options = {version:"8.4",executable,binlog:true};
  const secondary = {...options,dataDir:await clusterDirectory(t)};
  const state = "SELECT @@gtid_executed AS applied, @@gtid_purged AS purged";
  let saved;
  await withServer(a=>withServer(async b=>{
    let port = 33060;
    await configureGroup([a,b].map(n=>({port:n.port,query:n.query.bind(n)})),options.version,()=>++port);
    await a.query("SET GLOBAL group_replication_bootstrap_group=ON");
    try { await a.query("START GROUP_REPLICATION"); }
    finally { await a.query("SET GLOBAL group_replication_bootstrap_group=OFF"); }
    await a.query("CREATE TABLE seed_rows(id INT PRIMARY KEY)");
    await a.query("INSERT INTO seed_rows VALUES (42)");
    await b.query("START GROUP_REPLICATION");
    saved = await b.query(state);
    assert.equal(saved[0].applied,saved[0].purged);
    assert.match(saved[0].applied,/:1-2$/);
    await b.query("STOP GROUP_REPLICATION");
  },secondary),options);
  await withServer(async server=>{
    assert.deepEqual(await server.query(state),saved);
    assert.deepEqual(await server.query("SELECT * FROM seed_rows"),[{id:42}]);
    const logs = await server.query("SHOW BINARY LOGS");
    assert.equal(logs.length,2);
    const events = await server.query("SHOW BINLOG EVENTS");
    assert.ok(events.some(row=>row.Event_type==="Previous_gtids" && row.Info===saved[0].applied));
  },secondary);
});

test("replication preserves UUID defaults and explicit generators through a chain", async t => {
  const [source, middle, leaf] = await Promise.all([start(), start(), start()]);
  t.after(() => Promise.all([source.stop(), middle.stop(), leaf.stop()]));
  await replicationUser(source);
  await source.query("CREATE TABLE generated_ids (id INT PRIMARY KEY, u CHAR(36) DEFAULT (UUID()), s BIGINT UNSIGNED DEFAULT (UUID_SHORT()))");
  await source.query("INSERT INTO generated_ids(id) VALUES (1),(2)");
  await follow(middle, source);
  await follow(leaf, middle);
  const read = server => server.query("SELECT id,u,CAST(s AS CHAR) AS short_id FROM generated_ids ORDER BY id");
  const initial = await read(source);
  assert.deepEqual(await read(leaf), initial);
  await source.query("INSERT INTO generated_ids(id) VALUES (3),(4)");
  await source.query("UPDATE generated_ids SET u=UUID(),s=UUID_SHORT() WHERE id=1");
  const expected = await read(source);
  assert.equal(new Set(expected.map(row => row.u)).size, 4);
  assert.equal(new Set(expected.map(row => row.short_id)).size, 4);
  assert.notEqual(expected[0].u, initial[0].u);
  for (const replica of [middle, leaf]) assert.deepEqual(await read(replica), expected);
});
