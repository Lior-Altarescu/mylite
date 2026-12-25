import assert from "node:assert/strict";

// Only for cluster-live's disposable primary, after disconnecting the replica.
export async function binaryLogCases(query) {
  const result = [];
  const status = async () => (await query("SHOW BINARY LOG STATUS"))[0];
  await query("RESET BINARY LOGS AND GTIDS TO 7");
  result.push(await status(), await query("SHOW BINARY LOGS"));
  result.push(await query("SELECT @@global.log_bin, @@global.binlog_format, @@global.binlog_row_image, @@global.binlog_checksum, @@global.log_replica_updates"));
  for (const suffix of ["", " FROM 5", " LIMIT 1,1", " FROM 10000"]) {
    result.push(await query("SHOW BINLOG EVENTS" + suffix));
  }
  await query("FLUSH BINARY LOGS");
  result.push(await query("SHOW BINARY LOGS"), await query("SHOW BINLOG EVENTS"), await status());
  for (const [sql, errno] of [
    ["PURGE BINARY LOGS TO 'missing'", 1373],
    ["SHOW BINLOG EVENTS IN 'missing'", 1220],
    ["RESET BINARY LOGS AND GTIDS TO 0", 3567],
    ["RESET BINARY LOGS AND GTIDS TO 2147483648", 3567],
  ]) {
    await assert.rejects(query(sql), { errno, sqlState: "HY000" });
  }
  const before = await status();
  await query("START TRANSACTION");
  await query("INSERT INTO sample.t VALUES(5)");
  await query("ROLLBACK");
  assert.deepEqual(await status(), before);
  await query("INSERT INTO sample.t VALUES(6)");
  const committed = await status();
  assert.ok(committed.Position > before.Position);
  const [{ uuid }] = await query("SELECT @@server_uuid AS uuid");
  assert.equal(committed.Executed_Gtid_Set, uuid + ":1");
  const [gtid] = await query("SHOW BINLOG EVENTS IN 'binlog.000008' FROM 158 LIMIT 1");
  assert.equal(gtid.Event_type, "Gtid");
  assert.equal(gtid.Info, "SET @@SESSION.GTID_NEXT= '" + uuid + ":1'");
  await query("FLUSH LOGS");
  const rotated = await status();
  assert.equal(rotated.Executed_Gtid_Set, committed.Executed_Gtid_Set);
  result.push(rotated.File, rotated.Position);
  const [, previous] = await query("SHOW BINLOG EVENTS IN 'binlog.000009'");
  assert.equal(previous.Info, committed.Executed_Gtid_Set);
  await query("PURGE BINARY LOGS TO 'binlog.000009'");
  result.push(await query("SHOW BINARY LOGS"));
  const [{ purged }] = await query("SELECT @@global.gtid_purged AS purged");
  assert.equal(purged, committed.Executed_Gtid_Set);
  await query("RESET BINARY LOGS AND GTIDS");
  result.push(await status(), await query("SELECT @@global.gtid_purged AS purged"), await query("SELECT id FROM sample.t ORDER BY id"));
  return result;
}
