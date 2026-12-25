import { createAccounts, verifyAccounts } from "./binlog-accounts.mjs";
import { randomBytes } from "node:crypto";
import { createPrograms, verifyPrograms } from "./binlog-programs.mjs";
// run.sh supplies a private, disposable MySQL socket and matching client tools.
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { readFile, stat, mkdtemp } from "node:fs/promises";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { promisify } from "node:util";
import mysql from "mysql2/promise";
import { withServer } from "mylitedb/testing";
import { selectedReleases } from "./releases.mjs";

const [release] = selectedReleases();
const [root, socketPath, directory] = process.argv.slice(2);
if (!root || !socketPath || !directory || !process.env.MYLITEDB_REFERENCE_RELEASE) {
  throw Error("Run via npm run test:differential");
}
const run = promisify(execFile);
const reference = await mysql.createConnection({socketPath, user:"root", dateStrings:true});
const ddl = "CREATE TABLE stream_data (id INT PRIMARY KEY, label VARCHAR(100), payload VARBINARY(100), amount BIGINT)";
const typed = `CREATE TABLE stream_types (
  id INT PRIMARY KEY, price DECIMAL(12,2), large_value DECIMAL(50,15), ratio DECIMAL(5,5),
  f FLOAT, d DOUBLE, day_value DATE, instant TIMESTAMP(6) NULL, local_time DATETIME(3),
  elapsed TIME(5), code CHAR(80), fixed_bytes BINARY(8), note TEXT, payload BLOB,
  tiny_bytes TINYBLOB, medium_bytes MEDIUMBLOB, long_bytes LONGBLOB, flags BIT(12),
  choice ENUM('left','right'), selected SET('red','green','blue'), doc JSON, location POINT
) CHARACTER SET utf8mb4`;
const writes = [
  `INSERT INTO stream_types VALUES(1,-1234567890.12,12345678901234567890123456789.123456789012345,
    -0.12345,1.125,-123.625,'2024-02-29','2030-01-02 03:04:05.123456','1999-12-31 23:59:59.987',
    '-123:45:56.12345','café 🚀',X'00ABFF','a café',X'00FF80',X'01',X'0203',X'000004',2748,'right','red,blue',
    '{"longer":[-20000,true,null,false,1.125,{},[],{"nested":"café"}],"k":1234567890123,"id":18446744073709551615}',POINT(-1.25,4.5))`,
  "INSERT INTO stream_types(id,price,ratio,elapsed) VALUES(2,0,0,'-00:00:00.00001'),(3,5,0.1,'838:59:58.99999')",
  "UPDATE stream_types SET price=900.01, large_value=-0.000000000000001, instant='2000-01-01 00:00:00.100001', note='updated' WHERE id=2",
  `UPDATE stream_types SET doc='["${"abc".repeat(80)}", -1, null]', location=POINT(0,0) WHERE id=2`,
  "UPDATE stream_types SET doc='null' WHERE id=3",
  "INSERT INTO stream_types(id,elapsed) VALUES(4,'-01:00:00')",
  "DELETE FROM stream_types WHERE id=4",
];
const select = "SELECT id, label, HEX(payload) AS bytes, amount FROM stream_data ORDER BY id";
try {
  await reference.query("CREATE DATABASE IF NOT EXISTS ddl_test");
  await reference.query("USE ddl_test");
  await reference.query(typed.replace("stream_types","expected_types"));
  await reference.query("SET time_zone='+00:00'");
  for (const write of writes) await reference.query(write.replace("stream_types", "expected_types"));
  await withServer(async server => {
    const password = randomBytes(16).toString("hex");
    const reader = join(root, "bin/mysqlbinlog");
    const remote = ["--no-defaults", "--read-from-remote-server", "--host=127.0.0.1",
      "--port=" + server.port, "--user=" + server.getUsername(), "--ssl-mode=DISABLED",
      "--verify-binlog-checksum"];
    const options = { env: { ...process.env, MYSQL_PWD: server.getPassword() }, timeout: 15000 };
    const live = await mkdtemp(join(directory, "live-"));
    const child = spawn(reader, [...remote, "--raw", "--stop-never", "--result-file=" + live + "/", "binlog.000001"],
      { ...options, stdio: ["ignore", "ignore", "pipe"] });
    let failure = "";
    child.stderr.on("data", data => { failure += data; });
    const closed = new Promise(resolve => {
      child.on("error", error => { failure = error.message; });
      child.on("close", resolve);
    });
    async function caughtUp() {
      const files = await server.query("SHOW BINARY LOGS");
      for (let i = 0; i < 200; i++) {
        if (child.exitCode !== null || child.signalCode !== null || !child.pid)
          throw Error("Live reader exited early " + failure);
        const sizes = await Promise.all(files.map(async f => {
          try { return (await stat(join(live, f.Log_name))).size; }
          catch (e) { if (e.code !== "ENOENT") throw e; }
        }));
        if (files.every((f,j) => f.File_size === sizes[j])) return files;
        await sleep(25);
      }
      throw Error("Live reader failed to catch up " + failure);
    }
    let files;
    try {
      await caughtUp();
      await createPrograms(server);
      await createAccounts(server, password);
      await server.query(ddl);
      await server.query(typed);
      await server.query("CREATE TABLE stream_ids (id INT PRIMARY KEY, u CHAR(36) DEFAULT (UUID()), s BIGINT UNSIGNED DEFAULT (UUID_SHORT()))");
      await server.query("INSERT INTO stream_ids(id) VALUES (1),(2)");
      await server.query("CREATE DATABASE captured");
      await server.query("USE captured");
      await server.query("CREATE TABLE staging(id INT PRIMARY KEY)");
      await server.query("INSERT INTO staging VALUES(7)");
      await server.query("RENAME TABLE staging TO migrated");
      await server.query("TRUNCATE TABLE migrated");
      await server.query("ALTER TABLE migrated ADD COLUMN note VARCHAR(20) DEFAULT 'café'");
      await server.query("INSERT INTO migrated(id) VALUES(8)");
      await server.query("CREATE TABLE discarded(id INT)");
      await server.query("DROP TABLE discarded");
      await server.query("USE ddl_test");
      for (const write of writes) await server.query(write);
      await server.query("START TRANSACTION");
      await server.query("INSERT INTO stream_data VALUES(99,'rolled back',NULL,123)");
      await server.query("ROLLBACK");
      const client = await server.connect();
      try {
        await client.execute("INSERT INTO stream_data VALUES(?,?,?,?)", [1, "alpha", Buffer.from([0,255,128]), -12]);
      } finally {
        await client.end();
      }
      await server.query("INSERT INTO stream_data VALUES(2,'beta',NULL,25),(3,'gamma',NULL,NULL)");
      await server.query("START TRANSACTION");
      await server.query("UPDATE stream_data SET label='changed', amount=42 WHERE id=2");
      await server.query("DELETE FROM stream_data WHERE id=3");
      await server.query("COMMIT");
      await server.query("FLUSH BINARY LOGS");
      await server.query("UPDATE stream_ids SET u=UUID(),s=UUID_SHORT() WHERE id=2");
      await server.query("INSERT INTO stream_data VALUES(4,'after rotation',NULL,0)");
      // Force the classic packet sequence counter through 255 on one connection.
      for (let n = 1; n <= 52; n++)
        await server.query("UPDATE stream_data SET amount=? WHERE id=4", [n]);
      files = await caughtUp();
      assert.equal(files.length, 2);
    } finally {
      child.kill();
      await closed;
    }
    for (const { Log_name, File_size } of files) {
      await run(reader, [...remote, "--raw", "--result-file=" + directory + "/", Log_name], options);
      const file = await readFile(join(directory, Log_name));
      assert.equal(file.length, File_size);
      assert.ok(!file.includes(password));
      assert.deepEqual(await readFile(join(live, Log_name)), file);
      assert.equal(file.subarray(0,4).toString("hex"), "fe62696e");
    }
    const paths = files.map(f => join(live, f.Log_name));
    const {stdout: decoded} = await run(reader, ["--no-defaults", "--verify-binlog-checksum",
      "--base64-output=DECODE-ROWS", "-vv", ...paths]);
    for (const type of ["INSERT INTO", "UPDATE", "DELETE FROM"]) assert.ok(decoded.includes("### " + type));
    assert.ok(!decoded.includes("rolled back"));
    const {stdout: sql} = await run(reader, ["--no-defaults", "--verify-binlog-checksum", "--skip-gtids", ...paths]);
    await new Promise((resolve, reject) => {
      const child = execFile(join(root, "bin/mysql"), ["--no-defaults", "--socket=" + socketPath,
        "--user=root", "--binary-mode", "ddl_test"], {timeout:15000}, error => error ? reject(error) : resolve());
      child.stdin.end(sql);
    });
    assert.deepEqual((await reference.query("SELECT * FROM captured.migrated"))[0], [{id:8,note:"café"}]);
    assert.deepEqual((await reference.query("SHOW TABLES FROM captured"))[0].map(Object.values), [["migrated"]]);
    // Compare the exact row images before exercising the restored defaults locally.
    const readIds = "SELECT id,u,CAST(s AS CHAR) AS short_id FROM stream_ids ORDER BY id";
    const ids = await server.query(readIds);
    assert.deepEqual((await reference.query(readIds))[0], ids);
    await reference.query("INSERT INTO stream_ids(id) VALUES (3)");
    const [local] = await reference.query("SELECT IS_UUID(u) AS valid_id, s IS NOT NULL AS generated_short FROM stream_ids WHERE id=3");
    assert.deepEqual(local, [{valid_id:1, generated_short:1}]);
    await verifyAccounts(socketPath, password);
    await verifyPrograms(async sql => (await reference.query(sql))[0]);
    // Exercise the restored procedure and trigger on a fresh local write.
    await reference.query("CALL add_qty(3)");
    assert.deepEqual((await reference.query("SELECT qty FROM inventory_audit ORDER BY qty"))[0], [{qty:7},{qty:8},{qty:12}]);
    assert.deepEqual((await reference.query("SELECT * FROM inventory_history ORDER BY previous_qty"))[0],
      [{previous_qty:4,next_qty:7},{previous_qty:7,next_qty:8},{previous_qty:8,next_qty:12}]);
    const [expectedTypes] = await reference.query("SELECT *,CAST(doc AS CHAR) AS json_text, ST_AsText(location) AS wkt FROM expected_types ORDER BY id");
    const [actualTypes] = await reference.query("SELECT *,CAST(doc AS CHAR) AS json_text, ST_AsText(location) AS wkt FROM stream_types ORDER BY id");
    assert.deepEqual(actualTypes, expectedTypes);
    const [actual] = await reference.query(select);
    assert.deepEqual(actual, await server.query(select));
    assert.deepEqual(actual.map(r => r.id), [1,2,4]);
    console.log(release, "mysqlbinlog checksum, live rotation, decoding and replay matched", actual.length + actualTypes.length + ids.length + 1, "rows including schema changes");
  }, { binlog:true, binlogAccounts:true, version:release.slice(0,release.lastIndexOf(".")), executable:process.env.MYLITEDB_TEST_BINARY });
} finally {
  await reference.end();
}
