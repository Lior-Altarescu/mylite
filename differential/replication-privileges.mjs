import assert from "node:assert/strict";

// Use only the disposable, unconfigured servers from differential/run.sh.
// Resetting the binary log on a server with application data would be destructive.
const commands = [
  "SHOW REPLICA STATUS", "SHOW REPLICAS", "SHOW BINARY LOG STATUS",
  "START REPLICA", "STOP REPLICA", "RESET REPLICA", "RESET REPLICA ALL",
  "RESET BINARY LOGS AND GTIDS",
];
const grants = [
  ["USAGE", []],
  ["REPLICATION CLIENT", [0, 2]],
  ["REPLICATION_SLAVE_ADMIN", [3, 4]],
  ["RELOAD", [5, 6, 7]],
  ["REPLICATION SLAVE", [1]],
];

async function observe(admin, connect, user, grant) {
  const account = `'${user}'@'localhost'`;
  await admin.query(`CREATE USER ${account}`);
  let client;
  try {
    await admin.query(`GRANT SELECT ON ddl_test.* TO ${account}`);
    await admin.query(`GRANT ${grant} ON *.* TO ${account}`);
    client = await connect(user);
    const results = [];
    for (const sql of commands) {
      try {
        await client.query(sql);
        results.push("ok");
      } catch (e) {
        if (!e.errno || e.fatal) throw e;
        results.push([e.errno, e.sqlState]);
      }
    }
    return results;
  } finally {
    await client?.end();
    await admin.query(`DROP USER ${account}`);
  }
}

export async function replicationPrivilegeCases(reference, candidate, referenceConnect, candidateConnect) {
  const results = [];
  for (const [i, [grant, allowed]] of grants.entries()) {
    const user = "replica_ops_" + i;
    const expected = await observe(reference, referenceConnect, user, grant);
    const actual = await observe(candidate, candidateConnect, user, grant);
    for (const [j, sql] of commands.entries()) {
      const name = grant + " / " + sql;
      const permitted = sql === "START REPLICA" ? [1200, "HY000"] : "ok";
      assert.deepEqual(expected[j], allowed.includes(j) ? permitted : [1227, "42000"], name);
      results.push({ name, expected: expected[j], actual: actual[j] });
    }
  }
  return results;
}
