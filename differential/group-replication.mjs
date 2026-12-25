import assert from "node:assert/strict";
import {randomBytes} from "node:crypto";
import {withServer} from "mylitedb/testing";

const install = "INSTALL PLUGIN group_replication SONAME 'group_replication.so'";
const uninstall = "UNINSTALL PLUGIN group_replication";
const start = "START GROUP_REPLICATION";
const stop = "STOP GROUP_REPLICATION";
const group = "b4551d96-03a7-11f1-a56b-0242ac120002";

export async function groupLifecycle(query, version, xcomPort) {
  const result = [];
  const [{uuid, port}] = await query("SELECT @@server_uuid AS uuid, @@port AS port");
  const mysqlStack = version.startsWith("26.");
  const address = "127.0.0.1:" + (mysqlStack ? port : xcomPort);
  async function failure(sql, errno) {
    await assert.rejects(query(sql), e => {
      assert.equal(e.errno, errno, sql + " " + e.message);
      result.push([e.errno,e.sqlState]);
      return true;
    });
  }
  async function state(expected) {
    const plugins = await query("SELECT PLUGIN_NAME, PLUGIN_TYPE, PLUGIN_LIBRARY, PLUGIN_VERSION, PLUGIN_STATUS, LOAD_OPTION FROM information_schema.PLUGINS WHERE PLUGIN_NAME='group_replication'");
    const members = await query("SELECT * FROM performance_schema.replication_group_members");
    const stats = await query("SELECT CHANNEL_NAME, MEMBER_ID, VIEW_ID, COUNT_TRANSACTIONS_IN_QUEUE, COUNT_CONFLICTS_DETECTED FROM performance_schema.replication_group_member_stats");
    assert.equal(members.length,expected ? 1 : 0);
    assert.equal(stats.length,members.length);
    assert.equal(plugins.length,members.length);
    if (expected) {
      assert.equal(members[0].MEMBER_STATE,expected);
      for (const row of [members[0],stats[0]]) {
        if (row.MEMBER_ID) {
          assert.equal(row.MEMBER_ID,uuid);
          row.MEMBER_ID = "local";
        }
      }
      if (members[0].MEMBER_PORT !== null) {
        assert.equal(members[0].MEMBER_PORT,port);
        members[0].MEMBER_PORT = "local";
      }
      if (expected==="ONLINE") {
        assert.match(stats[0].VIEW_ID,/^\d+:1$/);
        stats[0].VIEW_ID="first";
      }
      result.push(await query("SELECT @@read_only AS ro, @@super_read_only AS sro, @@group_replication_communication_stack AS stack_name, @@group_replication_bootstrap_group AS boot, @@group_replication_group_name AS group_id, @@group_replication_single_primary_mode AS single_mode, @@group_replication_recovery_get_public_key AS pub"));
    }
    result.push(plugins,members,stats);
  }
  await state(null);
  await failure(start,3092);
  await failure(stop,3092);
  await failure(uninstall,1305);
  await query(install);
  await failure(install,1125);
  await state("OFFLINE");
  await query(stop);
  await failure(start,3092);
  await failure("SET GLOBAL group_replication_group_name='bad'",1231);
  await query(`SET GLOBAL group_replication_group_name='${group}'`);
  await query(`SET GLOBAL group_replication_local_address='${address}'`);
  if (mysqlStack) {
    const secret = randomBytes(16).toString("hex");
    await query("CREATE USER 'recovery'@'127.0.0.1' IDENTIFIED BY ?",[secret]);
    await query("GRANT REPLICATION SLAVE, GROUP_REPLICATION_STREAM, CONNECTION_ADMIN ON *.* TO 'recovery'@'127.0.0.1'");
    await query("SET GLOBAL group_replication_recovery_get_public_key=ON");
    await query("CHANGE REPLICATION SOURCE TO SOURCE_USER='recovery', SOURCE_PASSWORD=? FOR CHANNEL 'group_replication_recovery'",[secret]);
  }
  await query("SET GLOBAL group_replication_bootstrap_group=ON");
  try { await query(start); } finally { await query("SET GLOBAL group_replication_bootstrap_group=OFF"); }
  await failure(start,3093);
  await failure(`SET GLOBAL group_replication_group_name='${group.slice(0,-1)}3'`,3093);
  await state("ONLINE");
  await query("CREATE DATABASE gr_test");
  await query("CREATE TABLE gr_test.items (id INT PRIMARY KEY)");
  await query("INSERT INTO gr_test.items VALUES (1)");
  const history = await query("SELECT GTID_SUBSET(?,@@global.gtid_executed) AS applied", [group + ":1-3"]);
  assert.equal(history[0].applied,1);
  result.push(history);
  await query(stop);
  await state("OFFLINE");
  await failure(uninstall,1290);
  await query("SET GLOBAL read_only=OFF");
  await query(uninstall);
  await state(null);
  return result;
}

export async function compareGroup(reference,version,xcomPort) {
  const expected = await groupLifecycle(reference.query,version,xcomPort);
  await withServer(async server=>{
    const actual = await groupLifecycle(server.query.bind(server),version,xcomPort);
    assert.deepEqual(actual,expected);
    console.log(version,"Group Replication bootstrap, membership and shutdown matched",actual.length,"observations");
  },{version,executable:process.env.MYLITEDB_TEST_BINARY});
}

// Shared assertions for live MySQL servers and standalone simulator nodes.
export async function configureGroup(nodes, version, freePort) {
  const password = randomBytes(16).toString("hex");
  const addresses = [];
  for (const node of nodes) {
    const port = version.startsWith("26.") ? node.port : await freePort();
    addresses.push("127.0.0.1:" + port);
  }
  for (const [i, {query}] of nodes.entries()) {
    // All members must start with the same empty transaction history.
    await query("SET SESSION sql_log_bin=OFF");
    try {
      await query(install);
      await query("CREATE USER 'recovery'@'127.0.0.1' IDENTIFIED BY ?", [password]);
      await query("GRANT REPLICATION SLAVE, GROUP_REPLICATION_STREAM, CONNECTION_ADMIN ON *.* TO 'recovery'@'127.0.0.1'");
    } finally {
      await query("SET SESSION sql_log_bin=ON");
    }
    await query("CHANGE REPLICATION SOURCE TO SOURCE_USER='recovery', SOURCE_PASSWORD=? FOR CHANNEL 'group_replication_recovery'", [password]);
    await query("SET GLOBAL group_replication_recovery_get_public_key=ON");
    await query("SET GLOBAL group_replication_group_name=?", [group]);
    await query("SET GLOBAL group_replication_local_address=?", [addresses[i]]);
    await query("SET GLOBAL group_replication_group_seeds=?", [addresses.join(",")]);
  }
}

export async function groupPair(nodes, version, freePort) {
  await configureGroup(nodes,version,freePort);
  const [a,b] = nodes.map(node => node.query);
  await a("SET GLOBAL group_replication_bootstrap_group=ON");
  try { await a(start); } finally { await a("SET GLOBAL group_replication_bootstrap_group=OFF"); }
  await a("CREATE DATABASE gr_test");
  await a("CREATE TABLE gr_test.items (id INT PRIMARY KEY)");
  await a("INSERT INTO gr_test.items VALUES (1)");
  const memberIds = await Promise.all([a,b].map(async q => (await q("SELECT @@server_uuid AS uuid"))[0].uuid));
  async function counters(q, expected) {
    // Peers advertise their aggregate counters asynchronously. Only the
    // local member reports the last conflict-free transaction.
    const deadline = Date.now()+15000;
    const wanted = expected.map(([proposed,applied,last],i) => ({
      MEMBER_ID:memberIds[i], COUNT_TRANSACTIONS_CHECKED:proposed+applied,
      COUNT_TRANSACTIONS_REMOTE_APPLIED:applied, COUNT_TRANSACTIONS_LOCAL_PROPOSED:proposed,
      LAST_CONFLICT_FREE_TRANSACTION:q===[a,b][i] && last ? group+":"+last : "",
    }));
    for (;;) {
      const rows = await q("SELECT MEMBER_ID, COUNT_TRANSACTIONS_CHECKED, COUNT_TRANSACTIONS_REMOTE_APPLIED, COUNT_TRANSACTIONS_LOCAL_PROPOSED, LAST_CONFLICT_FREE_TRANSACTION FROM performance_schema.replication_group_member_stats");
      rows.sort((x,y)=>memberIds.indexOf(x.MEMBER_ID)-memberIds.indexOf(y.MEMBER_ID));
      if (JSON.stringify(rows)===JSON.stringify(wanted)) return;
      if (Date.now()>=deadline) return assert.deepEqual(rows,wanted);
      await new Promise(resolve=>setTimeout(resolve,200));
    }
  }
  await counters(a,[[3,0,3]]);
  async function rejectMismatchedBlock(joiner, primary) {
    const state = "SELECT @@read_only AS ro, @@super_read_only AS sro, @@gtid_executed AS ids";
    const members = "SELECT MEMBER_ROLE, MEMBER_STATE FROM performance_schema.replication_group_members";
    const before = await joiner(state);
    await joiner("SET GLOBAL group_replication_gtid_assignment_block_size=7");
    await assert.rejects(joiner(start), {errno:3092,sqlState:"HY000"});
    assert.deepEqual(await joiner(state),before);
    assert.deepEqual(await joiner(members),[{MEMBER_ROLE:"",MEMBER_STATE:"OFFLINE"}]);
    assert.deepEqual(await primary(members),[{MEMBER_ROLE:"PRIMARY",MEMBER_STATE:"ONLINE"}]);
    await joiner("SET GLOBAL group_replication_gtid_assignment_block_size=1000000");
  }
  await rejectMismatchedBlock(b,a);
  await b(start);
  async function verify(primary, secondary) {
    const deadline = Date.now() + 30000;
    for (const query of [primary, secondary]) {
      const expected = query === primary ? 0 : 1;
      const roles = [a,b].map(q => q === primary ? "PRIMARY" : "SECONDARY");
      for (;;) {
        const members = await query("SELECT MEMBER_PORT, MEMBER_ROLE, MEMBER_STATE FROM performance_schema.replication_group_members");
        const [{ro,sro}] = await query("SELECT @@read_only AS ro, @@super_read_only AS sro");
        const online = members.length === 2 && nodes.every(({port}, i) =>
          members.some(m => m.MEMBER_PORT === port && m.MEMBER_ROLE === roles[i] && m.MEMBER_STATE === "ONLINE"));
        if (online && ro === expected && sro === expected) break;
        assert.ok(Date.now() < deadline, JSON.stringify({members,ro,sro,roles}));
        await new Promise(resolve => setTimeout(resolve, 100));
      }
    }
    await assert.rejects(secondary("INSERT INTO gr_test.items VALUES (99)"), {errno:1290});
  }
  await verify(a,b);
  for (const q of [a,b]) await counters(q,[[3,0,3],[0,0,0]]);
  const read = "SELECT id FROM gr_test.items ORDER BY id";
  assert.deepEqual(await b(read), [{id:1}]);
  // With no majority and the default timeout, the secondary retains its
  // role until the original primary is reachable again.
  await nodes[0].partition();
  try {
    const deadline = Date.now()+30000;
    for (;;) {
      const rows = await b("SELECT MEMBER_PORT, MEMBER_ROLE, MEMBER_STATE FROM performance_schema.replication_group_members");
      const primary = rows.find(r=>r.MEMBER_PORT===nodes[0].port);
      if (primary?.MEMBER_STATE==="UNREACHABLE") {
        assert.equal(primary.MEMBER_ROLE,"PRIMARY");
        assert.ok(rows.some(r=>r.MEMBER_PORT===nodes[1].port && r.MEMBER_STATE==="ONLINE" && r.MEMBER_ROLE==="SECONDARY"));
        break;
      }
      assert.ok(Date.now()<deadline,JSON.stringify(rows));
      await new Promise(resolve=>setTimeout(resolve,100));
    }
    await assert.rejects(b("INSERT INTO gr_test.items VALUES(99)"), {errno:1290});
  } finally {
    await nodes[0].heal();
  }
  await verify(a,b);
  const [{uuid}] = await b("SELECT @@server_uuid AS uuid");
  const [{promotion}] = await a("SELECT group_replication_set_as_primary(?) AS promotion", [uuid]);
  assert.equal(promotion, "Primary server switched to: " + uuid);
  await verify(b,a);
  await b("INSERT INTO gr_test.items VALUES (2)");
  const [{history}] = await b("SELECT @@gtid_executed AS history");
  assert.deepEqual(await a("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,10) AS pending", [history]), [{pending:0}]);
  assert.deepEqual(await a(read), [{id:1},{id:2}]);
  for (const q of [a,b]) await counters(q,[[3,1,4],[1,0,4]]);
  const promote = "SELECT group_replication_set_as_primary(?) AS promotion";
  assert.deepEqual(await a(promote,[uuid]), [
    {promotion:"The requested member is already the current group primary."},
  ]);
  for (const invalid of ["foo","c4551d96-03a7-11f1-a56b-0242ac120002"]) {
    await assert.rejects(a(promote,[invalid]), {errno:1123,sqlState:"HY000"});
  }
  await a(stop);
  await counters(a,[[0,0,0]]);
  await b("INSERT INTO gr_test.items VALUES(3)");
  await rejectMismatchedBlock(a,b);
  await a(start);
  await verify(b,a);
  for (const q of [a,b]) await counters(q,[[0,0,0],[2,0,5]]);
  assert.deepEqual(await a(read), [{id:1},{id:2},{id:3}]);
  await b(stop);
  const deadline = Date.now()+30000;
  for (;;) {
    const rows = await a("SELECT MEMBER_ROLE, MEMBER_STATE FROM performance_schema.replication_group_members");
    const [{ro,sro}] = await a("SELECT @@read_only AS ro, @@super_read_only AS sro");
    if (rows.length===1 && rows[0].MEMBER_ROLE==="PRIMARY" && rows[0].MEMBER_STATE==="ONLINE" && ro===0 && sro===0) break;
    assert.ok(Date.now()<deadline,"remaining member did not take over");
    await new Promise(resolve => setTimeout(resolve,100));
  }
  await a("INSERT INTO gr_test.items VALUES(4)");
  assert.deepEqual(await a("SELECT @@gtid_executed AS applied"), [{applied:group+":1-6"}]);
  await a(stop);
  console.log(version, "group recovered, switched primary, replicated in reverse and rejoined");
}

// Recorded with three transactions before the second member joined.
// The first post-join block begins at 4, even for a non-aligned size.
const consecutive = Array.from({length:24}, (_,i)=>i+4);
const blockSequences = new Map([
  [9223372036854775807n, consecutive],
  [1n, consecutive],
  [3n, [4, 5, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15, 16, 19, 20, 17, 18, 21, 22, 25, 26, 23, 27, 28]],
  [7n, [4, 5, 11, 12, 6, 7, 13, 8, 9, 14, 15, 16, 17, 10, 18, 19, 20, 25, 26, 21, 22, 23, 27, 28]],
  [1000000n, [4, 5, 1000004, 1000005, 6, 7, 1000006, 1000007, 1000008, 8, 9, 10, 11, 1000009, 1000010, 1000011, 1000012, 12, 13, 1000013, 1000014, 14, 1000015, 1000016]],
]);

export async function groupBlocks(nodes, version, freePort, size=7) {
  await configureGroup(nodes, version, freePort);
  const [a,b] = nodes.map(node=>node.query);
  const expected = blockSequences.get(BigInt(size));
  assert.ok(expected, "unknown block size fixture");
  const ids = new Map();
  for (const query of [a,b]) {
    await query("SET GLOBAL group_replication_gtid_assignment_block_size="+size);
    ids.set(query,(await query("SELECT @@server_uuid AS uuid"))[0].uuid);
  }
  await a("SET GLOBAL group_replication_bootstrap_group=ON");
  try { await a(start); } finally { await a("SET GLOBAL group_replication_bootstrap_group=OFF"); }
  await a("CREATE DATABASE gr_test");
  await a("CREATE TABLE gr_test.items(id INT PRIMARY KEY)");
  await a("INSERT INTO gr_test.items VALUES (1)");
  await b(start);
  const history = "SELECT @@gtid_executed AS executed";
  let previous = group+":1-3";
  let index = 0;
  async function recovered(q) {
    const deadline = Date.now()+40000;
    const members = "SELECT MEMBER_STATE FROM performance_schema.replication_group_members";
    while ((await q(history))[0].executed !== previous ||
           (await q(members)).filter(row=>row.MEMBER_STATE==="ONLINE").length !== 2) {
      assert.ok(Date.now()<deadline,"block fixture failed to recover");
      await new Promise(resolve=>setTimeout(resolve,100));
    }
  }
  async function promote(next, current) {
    if (current) await current("SELECT group_replication_set_as_primary(?) AS promotion",[ids.get(next)]);
    const until = Date.now()+30000;
    while ((await next("SELECT @@super_read_only AS ro"))[0].ro) {
      assert.ok(Date.now()<until,"primary switch timed out");
      await new Promise(resolve=>setTimeout(resolve,100));
    }
  }
  async function write(writer,count) {
    for (let k=0;k<count;k++) {
      await writer("INSERT INTO gr_test.items VALUES (?)",[index+2]);
      const [{executed}] = await writer(history);
      const delta = await writer("SELECT GTID_SUBTRACT(?,?) AS added, GTID_SUBTRACT(?,?) AS lost",[executed,previous,previous,executed]);
      assert.deepEqual(delta,[{added:group+":"+expected[index],lost:""}],version+" block "+size+" write "+(index+1));
      previous = executed;
      index++;
    }
  }
  await recovered(b);
  let writer = a;
  for (const [next,count] of [[a,2],[b,2],[a,2],[b,3],[a,4],[b,4],[a,2]]) {
    if (next !== writer) await promote(next,writer);
    writer = next;
    await write(writer,count);
  }
  // The surviving writer retains its reservation on departure. Rejoining
  // the group reclaims the unexecuted gaps in the shared GTID history.
  await a(stop);
  await promote(b);
  await write(b,2);
  await a(start);
  await recovered(a);
  await write(b,1);
  await promote(a,b);
  await write(a,2);
  assert.equal(index,expected.length);
  assert.deepEqual(await b("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,10) AS pending",[previous]),[{pending:0}]);
  assert.deepEqual(await b(history),[{executed:previous}]);
  assert.deepEqual(await b("SELECT COUNT(*) AS n FROM gr_test.items"),[{n:index+1}]);
  await b(stop);
  await a(stop);
}

export async function simulatedPair(version, scenario=groupPair, size) {
  const options = {version, executable:process.env.MYLITEDB_TEST_BINARY};
  return withServer(a => withServer(b => {
    const nodes = [a,b].map(n => ({port:n.port, query:n.query.bind(n), partition:n.partition.bind(n), heal:n.heal.bind(n)}));
    let port = 33060;
    return scenario(nodes, version, () => ++port, size);
  },options),options);
}

async function persistGroupConnection(query) {
  for (const key of ["group_name","local_address","group_seeds","recovery_get_public_key"]) {
    const [{v}] = await query("SELECT @@group_replication_"+key+" AS v");
    await query("SET PERSIST group_replication_"+key+"=?",[v]);
  }
}

export async function groupElection(nodes,version,freePort,scenario="weighted") {
  const restart = scenario === "crash-rejoin";
  const tie = scenario === "tie";
  const retry = scenario === "retry";
  const heal = retry || scenario === "heal";
  // Make weight and UUID order disagree in the weighted case. The third
  // member should win both cases, regardless of random server identities.
  const ids = await Promise.all(nodes.map(async node => {
    const [{uuid}] = await node.query("SELECT @@server_uuid AS uuid");
    return uuid;
  }));
  if ((ids[2] < ids[1]) !== tie) nodes = [nodes[0],nodes[2],nodes[1]];
  await configureGroup(nodes,version,freePort);
  let [a,b,c] = nodes.map(node => node.query);
  if (restart) await persistGroupConnection(a);
  const sql = "SELECT MEMBER_PORT, MEMBER_ROLE, MEMBER_STATE FROM performance_schema.replication_group_members ORDER BY MEMBER_PORT";
  const flags = "SELECT @@read_only AS ro, @@super_read_only AS sro";
  const wait = () => new Promise(resolve=>setTimeout(resolve,250));
  assert.deepEqual(await a("SELECT @@group_replication_member_weight AS wt, @@group_replication_member_expel_timeout AS et, @@group_replication_unreachable_majority_timeout AS mt, @@group_replication_autorejoin_tries AS retries"), [{wt:50,et:5,mt:0,retries:3}]);
  for (const q of [a,b,c]) {
    if (tie) {
      const setBlock = "SET GLOBAL group_replication_gtid_assignment_block_size=";
      await assert.rejects(q(setBlock+"0"),{errno:1231});
      await q(setBlock+"4294967296");
      assert.deepEqual(await q("SELECT @@group_replication_gtid_assignment_block_size AS n"),[{n:4294967296}]);
      await assert.rejects(q(setBlock+"DEFAULT"),{errno:1231});
      assert.deepEqual(await q("SELECT @@group_replication_gtid_assignment_block_size AS n"),[{n:4294967296}]);
      await q(setBlock+"7");
    } else await q("SET GLOBAL group_replication_member_weight=?", [q===c?90:20]);
    await q("SET GLOBAL group_replication_member_expel_timeout=0");
    if (!tie) await q("SET GLOBAL group_replication_unreachable_majority_timeout=3");
    if (!heal) await q("SET GLOBAL group_replication_autorejoin_tries=0");
  }
  let seeds;
  if (retry) {
    [{seeds}] = await a("SELECT @@group_replication_group_seeds AS seeds");
    let missing;
    do { missing = "127.0.0.1:" + await freePort(); }
    while (seeds.split(",").includes(missing));
    // The bootstrap member needs no seeds until it is expelled.
    await a("SET GLOBAL group_replication_autorejoin_tries=2");
    await a("SET GLOBAL group_replication_group_seeds=?", [missing]);
  }
  await a("SET GLOBAL group_replication_bootstrap_group=ON");
  try { await a(start); } finally { await a("SET GLOBAL group_replication_bootstrap_group=OFF"); }
  if (tie) await assert.rejects(a("SET GLOBAL group_replication_gtid_assignment_block_size=11"),{errno:3093});
  async function online(q,count,primary,timeout=40000) {
    const deadline=Date.now()+timeout;
    for (;;) {
      const rows=await q(sql);
      const peers = count === 3 ? nodes : primary === nodes[0] ? nodes.slice(0,2) : nodes.slice(1);
      const expected = peers.map(node=>({
        MEMBER_PORT:node.port,
        MEMBER_ROLE:node === primary ? "PRIMARY" : "SECONDARY",
        MEMBER_STATE:"ONLINE",
      })).sort((x,y)=>x.MEMBER_PORT-y.MEMBER_PORT);
      const ro = q === primary.query ? 0 : 1;
      const [state] = await q(flags);
      if (state.ro === ro && state.sro === ro && JSON.stringify(rows) === JSON.stringify(expected)) return;
      assert.ok(Date.now()<deadline,JSON.stringify(rows));
      await wait();
    }
  }
  await b(start);
  await online(b,2,nodes[0]);
  if (scenario==="seed") {
    const [{seed}] = await b("SELECT @@group_replication_local_address AS seed");
    await c("SET GLOBAL group_replication_group_seeds=?",[seed]);
  }
  await c(start);
  for (const q of [a,b,c]) {
    await online(q,3,nodes[0]);
    assert.deepEqual(await q("SELECT @@gtid_executed AS applied"),[{applied:""}]);
  }
  await a("CREATE DATABASE gr_test");
  await a("CREATE TABLE gr_test.items(id INT PRIMARY KEY)");
  await a("INSERT INTO gr_test.items VALUES(1)");
  const read="SELECT id FROM gr_test.items ORDER BY id";
  for (const q of [b,c]) assert.deepEqual(await q("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,10) AS pending",[group+":1-3"]),[{pending:0}]);
  if (scenario==="seed") {
    await c(stop);
    await a("INSERT INTO gr_test.items VALUES(2)");
    await caughtUp(b,a);
    await c(start);
    for (const q of [a,b,c]) await online(q,3,nodes[0]);
    await caughtUp(c,a);
    assert.deepEqual(await c(read),[{id:1},{id:2}]);
    await a("INSERT INTO gr_test.items VALUES(3)");
    await caughtUp(c,a);
    assert.deepEqual(await c(read),await a(read));
    await assert.rejects(c("INSERT INTO gr_test.items VALUES(99)"),{errno:1290});
    await c(stop);
    await b(stop);
    await a(stop);
    return;
  }
  if (scenario==="donor") {
    // B misses writes on both sides of the switch. Stop A before B returns
    // so that C is the only possible recovery donor.
    await b(stop);
    await a("INSERT INTO gr_test.items VALUES(2)");
    await caughtUp(c,a);
    const [{uuid}] = await c("SELECT @@server_uuid AS uuid");
    await a("SELECT group_replication_set_as_primary(?) AS p",[uuid]);
    const deadline=Date.now()+30000;
    while ((await c(flags))[0].sro) {
      assert.ok(Date.now()<deadline,"new primary remained read-only");
      await wait();
    }
    await c("INSERT INTO gr_test.items VALUES(3)");
    await caughtUp(a,c);
    await a(stop);
    await c("INSERT INTO gr_test.items VALUES(4)");
    await b(start);
    await online(b,2,nodes[2]);
    await online(c,2,nodes[2]);
    await caughtUp(b,c);
    assert.deepEqual(await b(read),[{id:1},{id:2},{id:3},{id:4}]);
    await assert.rejects(b("INSERT INTO gr_test.items VALUES(99)"),{errno:1290});
    await c("INSERT INTO gr_test.items VALUES(5)");
    await caughtUp(b,c);
    assert.deepEqual(await b(read),await c(read));
    await b(stop);
    await c(stop);
    return;
  }
  async function caughtUp(replica,primary) {
    const sql = "SELECT @@gtid_executed AS executed";
    const [{executed}] = await primary(sql);
    assert.deepEqual(await replica("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,10) AS pending",[executed]),[{pending:0}]);
    assert.deepEqual(await replica(sql),[{executed}]);
  }
  if (heal) await nodes[0].partition();
  else await nodes[0].crash();
  try {
    await online(c,2,nodes[2]);
    await online(b,2,nodes[2]);
    await assert.rejects(b("INSERT INTO gr_test.items VALUES(99)"),{errno:1290});
    await c("INSERT INTO gr_test.items VALUES(2)");
    const [{executed}]=await c("SELECT @@gtid_executed AS executed");
    assert.equal(executed,group+":1-3:"+(tie ? 8 : 1000001));
    assert.deepEqual(await b("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,10) AS pending",[executed]),[{pending:0}]);
    assert.deepEqual(await b(read),[{id:1},{id:2}]);
  } finally {
    if (heal) await nodes[0].heal();
  }
  if (restart) a = await nodes[0].restart();
  if (heal || restart) {
    const resumed = Date.now();
    if (retry) {
      // Let the first connection attempt fail before repairing the seed list.
      await new Promise(resolve => setTimeout(resolve,55000));
      const rows = await a(sql);
      assert.ok(rows.some(row=>row.MEMBER_PORT===nodes[0].port && row.MEMBER_STATE==="ERROR"));
      assert.deepEqual(await a(flags),[{ro:1,sro:1}]);
      await a("SET GLOBAL group_replication_group_seeds=?", [seeds]);
    }
    for (const q of [a,b,c]) await online(q,3,nodes[2],retry ? 390000 : 110000);
    if (retry) {
      const elapsed = Date.now()-resumed;
      assert.ok(elapsed >= 295000,"unexpected early retry after " + elapsed + "ms");
      console.log(version,"automatic rejoin completed after",elapsed,"ms");
    }
    assert.deepEqual(await a(read),[{id:1},{id:2}]);
    await assert.rejects(a("INSERT INTO gr_test.items VALUES(99)"),{errno:1290});
    await c("INSERT INTO gr_test.items VALUES(3)");
    const [{applied}]=await c("SELECT @@gtid_executed AS applied");
    assert.equal(applied,group+":1-4:1000001");
    assert.deepEqual(await a("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,10) AS pending",[applied]),[{pending:0}]);
    assert.deepEqual(await a(read),[{id:1},{id:2},{id:3}]);
    await a(stop);
    await b(stop);
    await c(stop);
    return;
  }
  await nodes[2].crash();
  let suspected;
  const deadline = Date.now()+40000;
  for (;;) {
    const rows = await b(sql);
    const survivor = rows.find(r=>r.MEMBER_PORT===nodes[1].port);
    const failed = rows.find(r=>r.MEMBER_PORT===nodes[2].port);
    if (failed?.MEMBER_STATE==="UNREACHABLE" && survivor?.MEMBER_STATE==="ONLINE") {
      suspected ??= Date.now();
    }
    if (tie && failed?.MEMBER_STATE==="UNREACHABLE") {
      assert.equal(survivor.MEMBER_STATE,"ONLINE");
      assert.equal(survivor.MEMBER_ROLE,"SECONDARY");
      break;
    }
    if (!tie && survivor?.MEMBER_STATE==="ERROR") {
      // Allow for MySQL's one-second timer granularity and the polling interval.
      assert.ok(suspected && Date.now()-suspected>=1500, "quorum timeout did not elapse");
      assert.equal(survivor.MEMBER_ROLE,"");
      await b("SET GLOBAL group_replication_unreachable_majority_timeout=0");
      const local = (await b(sql)).find(r=>r.MEMBER_PORT===nodes[1].port);
      assert.equal(local.MEMBER_STATE,"ERROR");
      assert.equal(local.MEMBER_ROLE,"");
      if (failed) assert.equal(failed.MEMBER_STATE,"UNREACHABLE");
      break;
    }
    assert.ok(Date.now()<deadline,JSON.stringify(rows));
    await wait();
  }
  assert.deepEqual(await b(flags),[{ro:1,sro:1}]);
  await assert.rejects(b("INSERT INTO gr_test.items VALUES(3)"),{errno:1290});
  await b(stop);
}

export async function simulatedElection(version,scenario="weighted") {
  const options = {version, executable:process.env.MYLITEDB_TEST_BINARY};
  const run = servers => {
    if (servers.length < 3) return withServer(server => run([...servers,server]), options);
    const nodes = servers.map(server => ({
      port:server.port,
      query:server.query.bind(server),
      crash:server.crash.bind(server),
      restart:async () => { await server.restart(); return server.query.bind(server); },
      partition:server.partition.bind(server),
      heal:server.heal.bind(server),
    }));
    let port = 33060;
    return groupElection(nodes,version,() => ++port,scenario);
  };
  return run([]);
}

// Run with the same data directory across three clean boots.
export async function groupStartup(query, phase) {
  if (phase === 0) {
    await query(install);
    await query("SET PERSIST group_replication_start_on_boot=OFF");
    await query("SET PERSIST group_replication_bootstrap_group=OFF");
    await query("SET PERSIST group_replication_group_name=?", [group]);
    await query("SET PERSIST group_replication_local_address='127.0.0.1:33061'");
    await query("SET PERSIST group_replication_group_seeds='127.0.0.1:33062'");
    await query("SET PERSIST group_replication_member_weight=74");
    await query("SET PERSIST group_replication_gtid_assignment_block_size=7");
    await query("SET PERSIST group_replication_recovery_get_public_key=ON");
    await query("SET PERSIST group_replication_member_expel_timeout=11");
    await query("SET PERSIST group_replication_unreachable_majority_timeout=4");
    await query("SET PERSIST_ONLY group_replication_member_weight=35");
    await query("SET PERSIST_ONLY group_replication_autorejoin_tries=7777");
  }
  const values = await query("SELECT @@group_replication_group_name AS g, @@group_replication_start_on_boot AS boot, @@group_replication_member_weight AS wt, @@group_replication_autorejoin_tries AS tries, @@group_replication_gtid_assignment_block_size AS sz");
  const state = await query("SELECT MEMBER_ROLE, MEMBER_STATE FROM performance_schema.replication_group_members");
  const records = await query("SELECT VARIABLE_NAME, VARIABLE_VALUE FROM performance_schema.persisted_variables ORDER BY VARIABLE_NAME");
  assert.deepEqual(values, [[{g:group,boot:0,wt:74,tries:3,sz:7}], [{g:group,boot:0,wt:35,tries:2016,sz:7}], [{g:null,boot:1,wt:50,tries:3,sz:1000000}]][phase]);
  assert.deepEqual(state,[{MEMBER_ROLE:"",MEMBER_STATE:"OFFLINE"}]);
  assert.equal(records.length,phase===2 ? 0 : 11);
  if (phase===1) await query("RESET PERSIST");
  if (phase===2) await query(uninstall);
  return {values,state,records};
}

// Disposable single-member fixtures only. Never bootstrap an existing group
// on two members, even transiently.
export async function autoBootstrap(query, version, port, phase, password) {
  if (!phase) {
    await query(install);
    await query("SET PERSIST group_replication_group_name=?", [group]);
    await query("SET PERSIST group_replication_local_address=?", ["127.0.0.1:"+port]);
    await query("SET PERSIST group_replication_start_on_boot=ON");
    await query("SET PERSIST group_replication_bootstrap_group=ON");
    if (password) {
      await query("CREATE USER 'recovery'@'127.0.0.1' IDENTIFIED BY ?",[password]);
      await query("GRANT REPLICATION SLAVE, GROUP_REPLICATION_STREAM, CONNECTION_ADMIN ON *.* TO 'recovery'@'127.0.0.1'");
      await query("SET PERSIST group_replication_recovery_get_public_key=ON");
      await query("CHANGE REPLICATION SOURCE TO SOURCE_USER='recovery', SOURCE_PASSWORD=? FOR CHANNEL 'group_replication_recovery'",[password]);
    }
    return;
  }
  const deadline = Date.now()+35000;
  const members = "SELECT MEMBER_ROLE, MEMBER_STATE FROM performance_schema.replication_group_members";
  for (;;) {
    const rows = await query(members);
    const [flags] = await query("SELECT @@read_only AS ro, @@super_read_only AS sro");
    if (rows.length===1 && rows[0].MEMBER_ROLE==="PRIMARY" && rows[0].MEMBER_STATE==="ONLINE" && !flags.ro && !flags.sro) break;
    assert.ok(Date.now()<deadline,version+" automatic bootstrap failed "+JSON.stringify({rows,flags}));
    await new Promise(resolve=>setTimeout(resolve,150));
  }
  await query("SET PERSIST group_replication_bootstrap_group=OFF");
  await query("CREATE DATABASE gr_boot_test");
  const [{executed}] = await query("SELECT @@gtid_executed AS executed");
  assert.ok(executed.split(/,\s*/).includes(group+":1"),executed);
  await query(stop);
}

export async function groupRestart(nodes,version,freePort,restartSecondary) {
  await configureGroup(nodes,version,freePort);
  const a = nodes[0].query;
  let b = nodes[1].query;
  await persistGroupConnection(b);
  await a("SET GLOBAL group_replication_bootstrap_group=ON");
  try { await a(start); } finally { await a("SET GLOBAL group_replication_bootstrap_group=OFF"); }
  await b(start);
  async function waitOnline() {
    const deadline = Date.now()+45000;
    for (;;) {
      const members = await b("SELECT MEMBER_PORT, MEMBER_ROLE, MEMBER_STATE FROM performance_schema.replication_group_members");
      if (members.length===2 && members.every(row=>row.MEMBER_STATE==="ONLINE" &&
          row.MEMBER_ROLE===(row.MEMBER_PORT===nodes[0].port?"PRIMARY":"SECONDARY"))) return;
      assert.ok(Date.now()<deadline,JSON.stringify(members));
      await new Promise(resolve=>setTimeout(resolve,150));
    }
  }
  await waitOnline();
  await a("CREATE DATABASE gr_test");
  await a("CREATE TABLE gr_test.boot_log(id INT PRIMARY KEY)");
  const waitFor = async n => assert.deepEqual(await b("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,10) AS pending",[group+":1-"+n]),[{pending:0}]);
  await waitFor(2);
  await b(stop);
  await a("INSERT INTO gr_test.boot_log VALUES (1)");
  b = await restartSecondary();
  await waitOnline();
  await waitFor(3);
  await a("INSERT INTO gr_test.boot_log VALUES (2)");
  await waitFor(4);
  assert.deepEqual(await b("SELECT id FROM gr_test.boot_log ORDER BY id"),[{id:1},{id:2}]);
  await assert.rejects(b("INSERT INTO gr_test.boot_log VALUES (3)"),{errno:1290});
  await b("SET PERSIST group_replication_start_on_boot=OFF");
  await b(stop);
  b = await restartSecondary();
  assert.deepEqual(await b("SELECT MEMBER_STATE FROM performance_schema.replication_group_members"),[{MEMBER_STATE:"OFFLINE"}]);
  await a(stop);
}

export async function simulatedGroupRestart(version) {
  const options = {version,executable:process.env.MYLITEDB_TEST_BINARY};
  await withServer(a=>withServer(async b=>{
    let port=33060;
    const nodes = [a,b].map(server=>({port:server.port,query:server.query.bind(server)}));
    await groupRestart(nodes,version,()=>++port,async ()=>{
      await b.restart();
      return b.query.bind(b);
    });
  },options),options);
}
