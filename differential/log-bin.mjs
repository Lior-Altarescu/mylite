import assert from "node:assert/strict";

export async function sessionLogging(query, connect) {
  const setting = "SELECT @@sql_log_bin AS b, @@session.sql_log_bin AS s";
  assert.deepEqual(await query(setting), [{b:1,s:1}]);
  assert.deepEqual(await query("SHOW GLOBAL VARIABLES LIKE 'sql_log_bin'"), []);
  for (const [sql, errno] of [
    ["SELECT @@global.sql_log_bin",1238],["SET GLOBAL sql_log_bin=0",1228],
    ["SET sql_log_bin=2",1231],["SET sql_log_bin=NULL",1231],["SET sql_log_bin='1'",1231]
  ]) await assert.rejects(query(sql), {errno});
  await query("BEGIN");
  await assert.rejects(query("SET sql_log_bin=OFF"), {errno:1694});
  await query("ROLLBACK");
  await query("CREATE USER 'log_writer'@'%'");
  await query("GRANT SELECT ON ddl_test.* TO 'log_writer'@'%'");
  await query("CREATE TABLE logged_data(id INT PRIMARY KEY)");
  const client = await connect();
  try {
    const plan = await client.prepare("SET sql_log_bin=?");
    await assert.rejects(plan.execute(["OFF"]), {errno:1227});
    await assert.rejects(client.query("SET sql_log_bin=0"), {errno:1227});
    await query("GRANT SESSION_VARIABLES_ADMIN ON *.* TO 'log_writer'@'%'");
    await plan.execute(["OFF"]);
    assert.deepEqual((await client.query(setting))[0], [{b:0,s:0}]);
    await plan.execute(["ON"]);
    await client.query("SET SESSION sql_log_bin='OFF'");
    await query("REVOKE SESSION_VARIABLES_ADMIN ON *.* FROM 'log_writer'@'%'");
    await assert.rejects(plan.execute(["ON"]), {errno:1227});
    await plan.close();
    assert.deepEqual((await client.query(setting))[0], [{b:0,s:0}]);
    assert.deepEqual(await query(setting), [{b:1,s:1}]);
  } finally { await client.end(); }
  await query("SET @MYSQLDUMP_TEMP_LOG_BIN=@@SESSION.SQL_LOG_BIN");
  await query("SET @@SESSION.SQL_LOG_BIN=0");
  assert.deepEqual(await query("SHOW VARIABLES LIKE 'sql_log_bin'"), [{Variable_name:"sql_log_bin",Value:"OFF"}]);
  const history = "SELECT @@global.gtid_executed AS e";
  const before = await query(history);
  await query("BEGIN");
  await query("INSERT INTO logged_data VALUES(1)");
  await query("COMMIT");
  assert.deepEqual(await query(history), before);
  await query("SET @@SESSION.SQL_LOG_BIN=@MYSQLDUMP_TEMP_LOG_BIN");
  assert.deepEqual(await query(setting), [{b:1,s:1}]);
  await query("INSERT INTO logged_data VALUES(2)");
  assert.notDeepEqual(await query(history), before);
  assert.deepEqual(await query("SELECT * FROM logged_data ORDER BY id"), [{id:1},{id:2}]);
  await query("SET sql_log_bin=FALSE");
  const id = "edcbabcd-1234-4300-aaaa-123456781234:22";
  await query("SET GTID_NEXT='" + id + "'");
  await query("INSERT INTO logged_data VALUES(3)");
  assert.deepEqual(await query("SELECT @@session.gtid_owned AS held"), [{held:id}]);
  const [{p}] = await query("SELECT @@global.gtid_purged AS p");
  await query("COMMIT");
  assert.ok((await query(history))[0].e.includes(id));
  assert.deepEqual(await query("SELECT @@global.gtid_purged AS p"), [{p}]);
  await query("SET GTID_NEXT=AUTOMATIC");
  await query("SET sql_log_bin=DEFAULT");
  assert.deepEqual(await query(setting), [{b:1,s:1}]);
}

export async function preparedLogging(c) {
  const check = async expected => {
    assert.deepEqual((await c.query("SELECT @@sql_log_bin AS enabled"))[0], [{enabled:expected}]);
  };
  await assert.rejects(c.prepare("SET GLOBAL sql_log_bin=?"), {errno:1228});
  const p = await c.prepare("SET @@SESSION.sql_log_bin=?");
  try {
    assert.deepEqual(p.statement.parameters.map(f => [f.type,f.characterSet]), [[253,224]]);
    await assert.rejects(p.execute([null]), {errno:1231});
    await assert.rejects(p.execute(["1"]), {errno:1231});
    await p.execute(["OFF"]);
    await check(0);
    await c.query("BEGIN");
    await assert.rejects(p.execute(["ON"]), {errno:1694});
    await c.query("ROLLBACK");
    await p.execute(["ON"]);
    await check(1);
    // mysql2 binds booleans as TINY and JavaScript numbers as DOUBLE.
    await p.execute([false]);
    await check(0);
    await p.execute([true]);
    await check(1);
    await p.execute(["ON"]);
    await check(0);
    await p.execute(["1"]);
    await check(1);
    await assert.rejects(p.execute([0]), {errno:1232});
    await assert.rejects(p.execute(["OFF"]), {errno:1232});
    await check(1);
  } finally { await p.close(); }
  await c.execute("SET SESSION sql_log_bin=OFF");
  await check(0);
  await c.execute("SET sql_log_bin=DEFAULT");
  await check(1);
  await c.query("PREPARE log_cfg FROM 'SET sql_log_bin=?'");
  try {
    for (const [v,n] of [["'OFF'",0],["'ON'",1],[0,0],[1,1],["'ON'",0],["'1'",1]]) {
      await c.query("SET @logging="+v);
      await c.query("EXECUTE log_cfg USING @logging");
      await check(n);
    }
  } finally { await c.query("DEALLOCATE PREPARE log_cfg"); }
}
