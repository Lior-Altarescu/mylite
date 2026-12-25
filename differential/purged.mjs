import assert from "node:assert/strict";

// Only for a disposable server with no active replicas.
export async function seedHistory(query, connect) {
  const [{uuid}] = await query("SELECT @@server_uuid AS uuid");
  const set = v => query("SET GLOBAL gtid_purged='" + v + "'");
  const state = async (executed, purged = executed) => {
    assert.deepEqual(await query("SELECT @@global.gtid_executed AS e, @@global.gtid_purged AS p"),
      [{e:executed, p:purged}]);
  };
  await query("CREATE TABLE seed_data(id INT PRIMARY KEY)");
  await query("CREATE USER 'seed_writer'@'%'");
  await query("GRANT SELECT ON ddl_test.* TO 'seed_writer'@'%'");
  const writer = await connect();
  try {
    const add = "SET GLOBAL gtid_purged='+" + uuid + ":8'";
    await assert.rejects(writer.query(add), {errno:1227});
    await query("GRANT SYSTEM_VARIABLES_ADMIN ON *.* TO 'seed_writer'@'%'");
    await assert.rejects(writer.query("SET GLOBAL gtid_purged='+" + uuid + ":blue:10'"), {errno:1227});
    await query("RESET BINARY LOGS AND GTIDS");
    const [before] = await query("SHOW BINARY LOG STATUS");
    await set(uuid + ":1-3");
    await query("SET @@GLOBAL.GTID_PURGED=/*!80000 '+'*/ '" + uuid + ":Blue:1-2'");
    const initial = uuid + ":1-3:blue:1-2";
    await state(initial);
    assert.equal((await query("SHOW BINARY LOG STATUS"))[0].Position, before.Position);
    await set(initial);
    await assert.rejects(set(uuid + ":1-2"), {errno:3546});
    await assert.rejects(set("+" + uuid + ":2"), {errno:3546});
    await assert.rejects(set("bad"), {errno:1231});
    await assert.rejects(query("SET SESSION gtid_purged=''"), {errno:1229});
    await assert.rejects(query("SELECT @@session.gtid_purged"), {errno:1238});
    await assert.rejects(query("SET GLOBAL gtid_purged=DEFAULT"), {errno:1230});
    await query("BEGIN");
    await assert.rejects(query(add), {errno:1766});
    await query("ROLLBACK");
    await query("SET GTID_NEXT='" + uuid + ":8'");
    await assert.rejects(writer.query(add), {errno:3546});
    await query("ROLLBACK");
    await query("SET GTID_NEXT=AUTOMATIC");
    await writer.query(add);
    await query("INSERT INTO seed_data VALUES(1)");
    const executed = uuid + ":1-4:8:blue:1-2";
    await assert.rejects(set(executed), {errno:3546});
    await state(executed, uuid + ":1-3:8:blue:1-2");
    await query("FLUSH BINARY LOGS");
    const events = await query("SHOW BINLOG EVENTS IN 'binlog.000002'");
    assert.equal(events.find(e => e.Event_type === "Previous_gtids").Info, uuid + ":4");
    await query("PURGE BINARY LOGS TO 'binlog.000002'");
    await state(executed);
    await query("RESET BINARY LOGS AND GTIDS");
    await state("");
    return uuid;
  } finally {
    await writer.end();
  }
}

// Exercise binary COM_STMT_PREPARE and repeated COM_STMT_EXECUTE on one connection.
export async function preparedHistory(c) {
  const [[{uuid}]] = await c.query("SELECT @@server_uuid AS uuid");
  await c.query("RESET BINARY LOGS AND GTIDS");
  const purged = await c.prepare("SET GLOBAL gtid_purged=?");
  const next = await c.prepare("SET @@session.gtid_next=?");
  try {
    for (const plan of [purged, next]) {
      assert.deepEqual(plan.statement.parameters.map(p => [p.type,p.characterSet]), [[253,224]]);
    }
    await c.query("BEGIN");
    await assert.rejects(purged.execute([uuid + ":1-2"]), {errno:1766});
    await c.query("ROLLBACK");
    await purged.execute([uuid + ":1-2"]);
    await purged.execute(["+" + uuid + ":5"]);
    await assert.rejects(purged.execute(["+" + uuid + ":5"]), {errno:3546});
    await assert.rejects(purged.execute([null]), {errno:1231});
    await assert.rejects(purged.execute(["bad"]), {errno:1231});
    await c.execute("SET @@global.gtid_purged=CONCAT('+',?)",[uuid + ":6"]);
    await c.execute("SET GLOBAL gtid_purged='+" + uuid + ":7'");
    await next.execute(["AUTOMATIC:Job"]);
    await c.query("INSERT INTO seed_data VALUES(10)");
    await next.execute([uuid + ":4"]);
    await c.query("INSERT INTO seed_data VALUES(11)");
    await next.execute([uuid + ":4"]);
    await c.query("INSERT INTO seed_data VALUES(12)");
    await next.execute(["automatic"]);
    await assert.rejects(next.execute(["bad"]), {errno:1774});
    await assert.rejects(next.execute([null]), {errno:1231});
    await c.execute("SET SESSION gtid_next=CONCAT('AUTOMATIC:',?)", ["FiLe"]);
    await c.query("BEGIN");
    await assert.rejects(next.execute(["AUTOMATIC"]), {errno:1766});
    await c.query("ROLLBACK");
    await c.query("BEGIN");
    await c.query("INSERT INTO seed_data VALUES(13)");
    await purged.execute(["+" + uuid + ":8"]);
    await c.query("ROLLBACK");
    await c.query("BEGIN");
    await c.query("INSERT INTO seed_data VALUES(14)");
    await assert.rejects(purged.execute(["+" + uuid + ":8"]), {errno:3546});
    await c.query("ROLLBACK");
    const [[{n,p,e}]] = await c.query("SELECT @@gtid_next AS n, @@gtid_purged AS p, @@gtid_executed AS e");
    assert.equal(n, "AUTOMATIC:file");
    assert.equal(p, uuid + ":1-2:5-8");
    assert.equal(e, uuid + ":1-2:4-8:file:1-2:job:1");
    assert.deepEqual((await c.query("SELECT id FROM seed_data ORDER BY id"))[0], [{id:1},{id:10},{id:11},{id:13},{id:14}]);
    await c.execute("SET gtid_next=DEFAULT");
    await assert.rejects(c.prepare("SET GLOBAL gtid_next=?"), {errno:1228});
    await assert.rejects(c.prepare("SET SESSION gtid_purged=?"), {errno:1229});
    await assert.rejects(next.execute([1]), {errno:1232});
    await assert.rejects(purged.execute([1]), {errno:1232});
  } finally {
    await next.close();
    await purged.close();
  }
}

export async function namedHistory(query) {
  const [{uuid}] = await query("SELECT @@server_uuid AS uuid");
  await query("CREATE TABLE named_ids(id INT PRIMARY KEY)");
  await query("RESET BINARY LOGS AND GTIDS");
  await query("SET @statement_text='SET GLOBAL gtid_purged=?'");
  await query("PREPARE Seed FROM @statement_text");
  await query("SET @statement_text='SELECT 1'");
  await query("SET @ids='" + uuid + ":10'");
  await query("BEGIN");
  await assert.rejects(query("EXECUTE seed USING @ids"), {errno:1766});
  await query("ROLLBACK");
  await query("EXECUTE seed USING @IDS");
  await query("SET @ids='+" + uuid + ":12'");
  await query("BEGIN");
  await query("INSERT INTO named_ids VALUES(1)");
  await query("EXECUTE seed USING @ids");
  await query("ROLLBACK");
  assert.deepEqual(await query("SELECT * FROM named_ids"), [{id:1}]);
  assert.deepEqual(await query("SELECT @@gtid_purged AS p"), [{p:uuid + ":10:12"}]);
  await assert.rejects(query("EXECUTE seed"), {errno:1210});
  await assert.rejects(query("EXECUTE seed USING @unset"), {errno:1231});
  await query("PREPARE seed FROM 'SET GLOBAL gtid_purged=?'");
  await query("BEGIN");
  await assert.rejects(query("EXECUTE seed USING @ids"), {errno:1766});
  await query("ROLLBACK");
  await query("SET gtid_next='" + uuid + ":15'");
  await assert.rejects(query("EXECUTE seed USING @ids"), {errno:3138});
  assert.deepEqual(await query("SELECT @@gtid_owned AS held"), [{held:""}]);
  await query("SET gtid_next=AUTOMATIC");
  await query("DEALLOCATE PREPARE seed");
  await assert.rejects(query("EXECUTE seed USING @ids"), {errno:1243});
  await query("PREPARE tagger FROM 'SET SESSION gtid_next=?'");
  await query("SET @val='AUTOMATIC:Jobs'");
  await query("EXECUTE tagger USING @val");
  await query("INSERT INTO named_ids VALUES(2)");
  await query("SET @val='" + uuid + ":17'");
  await query("EXECUTE tagger USING @val");
  await query("SET @val='AUTOMATIC'");
  await assert.rejects(query("EXECUTE tagger USING @val"), {errno:1790});
  await assert.rejects(query("EXECUTE tagger USING @val"), {errno:1837});
  await query("SET gtid_next='AUTOMATIC'");
  assert.deepEqual(await query("SELECT @@gtid_executed AS ids"), [{ids:uuid + ":1:10:12:jobs:1"}]);
  await query("SET @statement_text=NULL");
  await assert.rejects(query("PREPARE tagger FROM @statement_text"), {errno:1064});
  await assert.rejects(query("EXECUTE tagger USING @val"), {errno:1243});
}
