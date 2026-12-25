import assert from "node:assert/strict";

const read = async (db,sql) => (await db.query(sql))[0];
const state = db => read(db,"SELECT @@global.time_zone AS global_zone,@@time_zone AS local_zone,FROM_UNIXTIME(1) AS local_time");
const saved = db => read(db,"SELECT VARIABLE_VALUE FROM performance_schema.persisted_variables WHERE VARIABLE_NAME='time_zone'");

// Run only against the suite's freshly initialized private servers.
export async function globalZones(admin,connect) {
  const account = "'zone_reader'@'localhost'";
  const sessions = [];
  async function open(user) {
    const db = await connect(user);
    sessions.push(db);
    return db;
  }
  const result = {};
  try {
    const early = await open();
    await admin.query("SET GLOBAL time_zone='+5:30'");
    const late = await open();
    result.initial = await Promise.all([admin,early,late].map(state));
    await early.query("SET SESSION time_zone=DEFAULT");
    await admin.execute("SET @@global.time_zone=?",["-03:30"]);
    result.changed = await Promise.all([admin,early,late].map(state));
    await late.reset();
    result.reset = await state(late);
    await early.query("SET @saved_zone=@@time_zone");
    await early.query("SET time_zone=@@global.time_zone");
    result.copy = await state(early);
    await early.query("SET time_zone=@saved_zone");
    result.restored = await state(early);
    result.visible = await Promise.all([
      "SHOW GLOBAL VARIABLES LIKE 'time_zone'", "SHOW SESSION VARIABLES LIKE 'time_zone'",
      ...["global","session"].map(scope => "SELECT VARIABLE_NAME,VARIABLE_VALUE FROM performance_schema."+scope+"_variables WHERE VARIABLE_NAME IN ('system_time_zone','time_zone') ORDER BY VARIABLE_NAME"),
    ].map(sql=>read(early,sql)));
    await admin.query("SET PERSIST time_zone='+1:30'");
    result.persisted = [await state(admin),await saved(admin)];
    await admin.query("SET PERSIST_ONLY time_zone='-4:00'");
    result.staged = [await state(admin),await saved(admin),await state(await open())];
    await admin.query("RESET PERSIST time_zone");
    result.cleared = [await state(admin),await saved(admin)];
    await admin.query("CREATE USER "+account);
    await admin.query("GRANT SELECT ON ddl_test.* TO "+account);
    const reader = await open("zone_reader");
    await assert.rejects(reader.query("SET GLOBAL time_zone='+02:00'"),{errno:1227});
    await reader.query("SET time_zone='+02:00'");
    result.restricted = await state(reader);
    await admin.query("GRANT SYSTEM_VARIABLES_ADMIN ON *.* TO "+account);
    const operator = await open("zone_reader");
    await operator.query("SET GLOBAL time_zone='+04:00'");
    result.authorized = await state(operator);
    await assert.rejects(operator.query("SET PERSIST_ONLY time_zone='+05:00'"),{errno:3630,sqlState:"42000"});
    await operator.query("SET PERSIST time_zone='+6:00'");
    result.applied = [await state(operator),await saved(admin)];
    await operator.query("RESET PERSIST time_zone");
    await admin.query("GRANT PERSIST_RO_VARIABLES_ADMIN ON *.* TO "+account);
    const staging = await open("zone_reader");
    await staging.query("SET PERSIST_ONLY time_zone='+7:00'");
    result.delegated = [await state(staging),await saved(admin)];
    return result;
  } finally {
    await Promise.allSettled(sessions.map(c=>c.end()));
    await admin.query("SET GLOBAL time_zone=DEFAULT");
    await admin.query("RESET PERSIST IF EXISTS time_zone");
    await admin.query("DROP USER IF EXISTS "+account);
  }
}
