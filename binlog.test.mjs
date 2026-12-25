import { columnPrivileges } from "./differential/column-privileges.mjs";
import { viewSecurity } from "./differential/view-security.mjs";
import { alterRoutines } from "./differential/routine-alter.mjs";
import { routineCreators, delegatedDefiners } from "./differential/routine-privileges.mjs";
import { routineDates, dateOptions } from "./differential/routine-dates.mjs";
import { routineDecimals } from "./differential/routine-decimals.mjs";
import { routineStrings } from "./differential/routine-strings.mjs";
import { routineIntegers, integerOptions } from "./differential/routine-integers.mjs";
import { procedureFailures } from "./differential/procedure-failures.mjs";
import { procedureResults, procedureOutputs } from "./differential/procedure-results.mjs";
import { gtidWaits } from "./differential/gtid-waits.mjs";
import { sessionLogging, preparedLogging } from "./differential/log-bin.mjs";
import { seedHistory, preparedHistory, namedHistory } from "./differential/purged.mjs";
import { explicitTransactions, explicitAccounts, explicitProcedures, localAssignments, assign, origin } from "./differential/explicit-gtid.mjs";
import { localTags, tagPrivileges } from "./differential/local-tags.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { withCluster, withServer } from "mylitedb/testing";
import { binaryLogCases } from "./differential/binlog.mjs";

const executable = process.env.MYLITEDB_TEST_BINARY;

test("file rotation preserves previous GTIDs and purge keeps its target", async () => {
  await withServer(async server => {
    await server.query("CREATE DATABASE sample");
    await server.query("CREATE TABLE sample.t(id INT PRIMARY KEY)");
    const results = await binaryLogCases(sql => server.query(sql));
    assert.equal(results[0].File, "binlog.000007");
    assert.equal(results[0].Position, 158);
    assert.deepEqual(results.at(-2), [{ purged: "" }]);
    assert.deepEqual(results.at(-1), [{ id: 6 }]);
  }, { executable });
});

test("only missing, unreceived transactions stop the receiver after purge", async () => {
  await withCluster(async cluster => {
    const { primary, replicas: [received, missed] } = cluster;
    await primary.query("CREATE TABLE t (id INT)");
    await received.query("STOP REPLICA SQL_THREAD");
    await missed.query("STOP REPLICA");
    await primary.query("INSERT INTO t VALUES(1)");
    await primary.query("FLUSH BINARY LOGS");
    const [file] = await primary.query("SHOW BINARY LOG STATUS");
    const [paused] = await received.query("SHOW REPLICA STATUS");
    assert.equal(paused.Source_Log_File, file.File);
    assert.notEqual(paused.Relay_Source_Log_File, file.File);
    await primary.query("PURGE BINARY LOGS TO ?", [file.File]);
    await received.query("START REPLICA SQL_THREAD");
    const [resumed] = await received.query("SHOW REPLICA STATUS");
    assert.equal(resumed.Relay_Source_Log_File, file.File);
    assert.equal(resumed.Exec_Source_Log_Pos, file.Position);
    assert.deepEqual(await received.query("SELECT * FROM t"), [{ id: 1 }]);
    await missed.query("START REPLICA");
    await assert.rejects(cluster.waitForReplication(), /purged/);
    const [failed] = await missed.query("SHOW REPLICA STATUS");
    assert.equal(failed.Last_IO_Errno, 13114);
    assert.equal(failed.Last_SQL_Errno, 0);
    assert.equal(failed.Replica_SQL_Running, "Yes");
    assert.equal(failed.Replica_IO_Running, "No");
    assert.deepEqual(await missed.query("SELECT * FROM t"), []);
    assert.deepEqual(await missed.query("SELECT SERVICE_STATE, LAST_ERROR_NUMBER FROM performance_schema.replication_connection_status"),
      [{ SERVICE_STATE: "OFF", LAST_ERROR_NUMBER: 13114 }]);
  }, { replicas: 2, executable });
});

test("listing, reading, rotating and purging logs use different privileges", async () => {
  await withServer(async server => {
    const grants = ["REPLICATION CLIENT", "REPLICATION SLAVE", "RELOAD", "BINLOG_ADMIN"];
    const commands = ["SHOW BINARY LOGS", "SHOW BINLOG EVENTS", "FLUSH BINARY LOGS",
      "PURGE BINARY LOGS TO 'binlog.000002'"];
    for (const [i, grant] of grants.entries()) {
      const user = "log_reader_" + i;
      await server.query("CREATE USER ?@'%'", [user]);
      await server.query("GRANT SELECT ON ddl_test.* TO ?@'%'", [user]);
      await server.query("GRANT " + grant + " ON *.* TO ?@'%'", [user]);
      const c = await server.connect({ user, password: "" });
      try {
        for (const [j, cmd] of commands.entries()) {
          if (i === j) await c.query(cmd);
          else await assert.rejects(c.query(cmd), { errno: 1227 });
        }
      } finally {
        await c.end();
      }
    }
  }, { executable });
});

import { commandPacket, rawCommand, u32 } from "./differential/command.mjs";
import * as zlib from "node:zlib";

function dump(client, from = 4, file = "binlog.000001", flags = 1) {
  return rawCommand(client, commandPacket(0x12,
    [...u32(from), flags, 0, ...u32(55), ...Buffer.from(file)]), packet => packet[0] === 0xfe);
}

test("finite log reads require opt-in and reject invalid requests", async () => {
  await withServer(async server => {
    const c = await server.connect();
    try {
      await assert.rejects(dump(c), { errno: 1236 });
      await assert.rejects(dump(c, 4, "binlog.000001", 4), { errno: 1235 });
      await assert.rejects(dump(c, 4, "missing"), { errno: 1236 });
      assert.deepEqual((await c.query("SELECT 1 AS n"))[0], [{ n: 1 }]);
    } finally {
      await c.end();
    }
  }, { executable });
});

test("v4 binlog events have consistent boundaries and include committed changes only", async () => {
  await withServer(async server => {
    await server.query("CREATE USER 'reader'@'%'");
    await server.query("GRANT SELECT ON ddl_test.* TO 'reader'@'%'");
    const reader = await server.connect({user:"reader", password:""});
    const admin = await server.connect();
    try {
      await assert.rejects(dump(reader), { errno: 1227 });
      await assert.rejects(dump(admin), { errno: 1236 });
      await server.query("GRANT REPLICATION SLAVE ON *.* TO 'reader'@'%'");
      await server.query("RESET BINARY LOGS AND GTIDS");
      await server.query("START TRANSACTION");
      await server.query("INSERT INTO stream_t VALUES(1, 'keep')");
      await server.query("SAVEPOINT s");
      await server.query("INSERT INTO stream_t VALUES(2, 'discarded')");
      await server.query("ROLLBACK TO SAVEPOINT s");
      const before = await dump(reader);
      assert.deepEqual(before.slice(0,-1).map(p => p[5]), [4, 15, 35]);
      await server.query("COMMIT");
      await server.query("UPDATE stream_t SET v=NULL WHERE id=1");
      await server.query("DELETE FROM stream_t");
      const events = await server.query("SHOW BINLOG EVENTS");
      const packets = await dump(reader);
      const content = packets.slice(1,-1);
      assert.deepEqual(content.map(p=>p[5]), [15,35,33,2,19,30,16,33,2,19,31,16,33,2,19,32,16]);
      assert.ok(!Buffer.concat(content).includes("discarded"));
      assert.ok(Buffer.concat(content).includes("keep"));
      assert.equal(events.length, content.length);
      for (const [i,p] of content.entries()) {
        assert.equal(p[0], 0);
        assert.equal(p.readUInt32LE(10), p.length-1);
        assert.equal(p.readUInt32LE(14), events[i].End_log_pos);
        assert.equal(events[i].Pos + p.length-1, events[i].End_log_pos);
        if (zlib.crc32) assert.equal(zlib.crc32(p.subarray(1,-4)),p.readUInt32LE(p.length-4));
      }
      assert.equal(events.at(-1).End_log_pos, (await server.query("SHOW BINARY LOG STATUS"))[0].Position);
      const resumed = await dump(reader, events[7].Pos);
      assert.deepEqual(resumed.slice(2,-1), content.slice(7));
      await assert.rejects(dump(reader, 5), { errno: 1236 });
      await server.query("CREATE TABLE unsupported(d VARCHAR(20) CHARACTER SET latin1)");
      assert.equal((await dump(reader)).at(-2)[5], 2);
      await server.query("FLUSH BINARY LOGS");
      await server.query("INSERT INTO unsupported VALUES('café')");
      await assert.rejects(dump(reader,4,"binlog.000002"), { errno: 1236 });
    } finally {
      await Promise.all([reader.end(),admin.end()]);
    }
  }, { executable, binlog:true, initSql:"CREATE TABLE stream_t(id INT PRIMARY KEY,v VARCHAR(100))" });
});

test("active dump stops on KILL QUERY or log replacement", { timeout: 10000 }, async () => {
  await withServer(async server => {
    for (const errno of [1317, 1236]) {
      const reader = await server.connect();
      try {
        const { promise: ready, resolve } = Promise.withResolvers();
        const stream = rawCommand(reader, commandPacket(0x12, [
          ...u32(4), 0, 0, ...u32(55), ...Buffer.from("binlog.000001"),
        ]), packet => {
          if (packet[5] === 35) resolve();
          return false;
        });
        const stopped = assert.rejects(stream, { errno });
        await Promise.race([ready, stream]);
        await server.query(errno === 1317 ? "KILL QUERY " + reader.threadId : "RESET BINARY LOGS AND GTIDS");
        await stopped;
      } finally {
        reader.destroy();
      }
    }
  }, { executable, binlog: true });
});

test("registration requires replication privileges and resets with the session", async () => {
  await withServer(async server => {
    await server.query("CREATE USER 'observer'@'%'");
    await server.query("GRANT SELECT ON ddl_test.* TO 'observer'@'%'");
    const client = await server.connect({ user: "observer", password: "" });
    try {
      const register = commandPacket(21, [...u32(9), 3, ...Buffer.from("rep"),
        1, 97, 1, 98, 234, 12, ...u32(0), ...u32(0)]);
      await assert.rejects(rawCommand(client, register), { errno: 1227 });
      await server.query("GRANT REPLICATION SLAVE ON *.* TO 'observer'@'%'");
      await client.query("SET @source_binlog_checksum=@@global.binlog_checksum");
      const [[row]] = await client.query("SELECT @source_binlog_checksum AS checksum, UNIX_TIMESTAMP() AS ts");
      assert.equal(row.checksum, "CRC32");
      assert.ok(Math.abs(row.ts - Date.now() / 1000) < 5);
      await rawCommand(client, register);
      assert.deepEqual(await server.query("SHOW REPLICAS"), [
        { Server_Id: 9, Host: "rep", Port: 3306, Source_Id: 1, Replica_UUID: "" },
      ]);
      await rawCommand(client, commandPacket(31));
      assert.deepEqual(await server.query("SHOW REPLICAS"), []);
    } finally {
      await client.end();
    }
  }, { executable });
});

function u64(n) {
  const bytes = Buffer.alloc(8);
  bytes.writeBigUInt64LE(BigInt(n));
  return [...bytes];
}

function autoDump(client, uuid, intervals, extra = []) {
  const data = intervals.length ? [...u64(1), ...Buffer.from(uuid.replaceAll("-", ""), "hex"),
    ...u64(intervals.length), ...intervals.flatMap(([lo, hi]) => [...u64(lo), ...u64(hi)])] : u64(0);
  return rawCommand(client, commandPacket(30,
    [3, 0, ...u32(55), ...u32(0), ...u64(4), ...u32(data.length), ...data, ...extra]),
    p => p[0] === 0xfe);
}

test("GTID dump skips complete transactions, preserves holes and rejects missing history", { timeout: 10000 }, async () => {
  await withServer(async server => {
    const c = await server.connect();
    try {
      const [{ uuid }] = await server.query("SELECT @@server_uuid AS uuid");
      for (let i = 1; i <= 4; i++) {
        await server.query("INSERT INTO stream_t VALUES(?)", [i]);
        if (i === 2) await server.query("FLUSH BINARY LOGS");
      }
      const sequences = packets => packets.filter(p => p[5] === 33).map(p => p.readBigUInt64LE(37));
      const packets = await autoDump(c, uuid, [[1,2], [3,4]]);
      assert.deepEqual(sequences(packets), [2n,4n]);
      assert.deepEqual(packets.filter(p => p[5] === 30).map(p => p.readInt32LE(p.length - 8)), [2,4]);
      assert.equal(packets.filter(p => p[5] === 16).length, 2);
      assert.deepEqual(sequences(await autoDump(c, uuid, [])), [1n,2n,3n,4n]);
      await server.query("PURGE BINARY LOGS TO 'binlog.000002'");
      await assert.rejects(autoDump(c, uuid, [[2,4]]), { errno: 1236 });
      await assert.rejects(autoDump(c, uuid, [[1,6]]), { errno: 1236 });
      await assert.rejects(autoDump(c, uuid, [[1,4], [3,5]]), { errno: 1835 });
      await assert.rejects(autoDump(c, uuid, [], [0]), { errno: 1835 });
      assert.deepEqual(sequences(await autoDump(c, uuid, [[1,3]])), [3n,4n]);
      assert.deepEqual(sequences(await autoDump(c, uuid, [[1,5]])), []);
      await c.ping();
    } finally {
      await c.end();
    }
  }, { executable, binlog: true, initSql: "CREATE TABLE stream_t(id INT PRIMARY KEY)" });
});

test("row events preserve UTC timestamps, decimal scale and binary lengths", async () => {
  await withServer(async server => {
    const c = await server.connect();
    try {
      await c.query("SET time_zone='+02:00'");
      await c.query("INSERT INTO typed VALUES('1970-01-01 02:00:01.123',-0.01,X'00FF80')");
      const events = await dump(c);
      const write = events.find(p => p[5] === 30);
      // Status + 19-byte header, 10-byte post-header, count and column bitmap.
      assert.deepEqual([...write.subarray(32,-4)], [
        0,                   // no NULLs
        0,0,0,1,4,206,       // epoch second 1, fraction 1230
        127,255,254,         // DECIMAL(5,2) -0.01
        3,0,0,255,128,       // two-byte BLOB length followed by three bytes
      ]);
    } finally {
      await c.end();
    }
  }, { executable, binlog: true, initSql: "CREATE TABLE typed(t TIMESTAMP(3),d DECIMAL(5,2),b BLOB)" });
});

test("DDL separates implicit commits and preserves quoted text without comments", async () => {
  await withServer(async server => {
    const c = await server.connect();
    try {
      await c.execute("CREATE /*ignored*/ TABLE log_ddl(id INT PRIMARY KEY)");
      await c.query("BEGIN");
      await c.query("INSERT INTO log_ddl VALUES(1)");
      await c.query("ALTER TABLE log_ddl ADD COLUMN label VARCHAR(40) DEFAULT 'café; /*literal*/'; -- ignored");
      await c.query("BEGIN");
      await c.query("INSERT INTO log_ddl(id) VALUES(2)");
      await assert.rejects(c.query("CREATE TABLE log_ddl(x INT)"));
      const packets = await dump(c);
      assert.deepEqual(packets.slice(1,-1).map(p => p[5]), [
        15,35,33,2,33,2,19,30,16,33,2,33,2,19,30,16,
      ]);
      const sql = Buffer.concat(packets);
      assert.ok(sql.includes("CREATE TABLE log_ddl(id INT PRIMARY KEY)"));
      assert.ok(sql.includes("DEFAULT 'café; /*literal*/'"));
      assert.ok(!sql.includes("ignored"));
      assert.ok(!sql.includes("log_ddl(x INT)"));
      const [{ uuid }] = await server.query("SELECT @@server_uuid AS uuid");
      const resumed = await autoDump(c, uuid, [[1,4]]);
      assert.deepEqual(resumed.slice(1,-1).map(p => p[5]), [15,35,33,2,19,30,16]);
      await server.query("CREATE USER 'hidden'@'%' IDENTIFIED BY 'hidden_value'");
      await assert.rejects(dump(c), { errno: 1236 });
      assert.ok(!JSON.stringify(await server.query("SHOW BINLOG EVENTS")).includes("hidden_value"));
    } finally {
      await c.end();
    }
  }, { executable, binlog: true });
});

test("a cluster replica re-exports DDL and the preceding committed rows in order", async () => {
  await withCluster(async ({primary, replicas:[replica]}) => {
    await replica.query("STOP REPLICA SQL_THREAD");
    await primary.query("CREATE TABLE forwarded(id INT PRIMARY KEY)");
    await primary.query("BEGIN");
    await primary.query("INSERT INTO forwarded VALUES(1)");
    await primary.query("ALTER TABLE forwarded ADD COLUMN n INT DEFAULT 3");
    await replica.query("START REPLICA SQL_THREAD");
    assert.deepEqual(await replica.query("SELECT * FROM forwarded"), [{id:1,n:3}]);
    const types = ["Format_desc","Previous_gtids","Gtid","Query","Gtid","Query","Table_map","Write_rows","Xid","Gtid","Query"];
    for (const node of [primary,replica]) {
      const events = await node.query("SHOW BINLOG EVENTS");
      assert.deepEqual(events.map(e => e.Event_type),types);
      assert.match(events.at(-1).Info, /ALTER TABLE forwarded/);
    }
  }, { executable, binlog:true, replicas:1 });
});

test("routine creators receive object grants after successful creation", async () => {
  await withServer(async server => {
    const admin = await server.connect();
    try {
      await routineCreators(admin, user => server.connect({user, password:""}));
    } finally {
      await admin.end();
    }
  }, {executable,binlog:true});
});

test("delegated definers require separate grants for missing and protected accounts", async () => {
  await withServer(async server => {
    const admin = await server.connect();
    try {
      await delegatedDefiners(admin, user => server.connect({user, password:""}));
    } finally {
      await admin.end();
    }
  }, {executable,binlog:true});
});

test("ALTER ROUTINE changes execution context and preserves the body and grants", async () => {
  await withServer(async server => {
    const admin = await server.connect();
    try {
      await alterRoutines(admin, user => server.connect({user, password:""}));
    } finally {
      await admin.end();
    }
  }, {executable,binlog:true});
});

test("view creation, security contexts and metadata visibility", async () => {
  await withServer(async server => {
    const admin = await server.connect();
    try {
      await viewSecurity(admin, user => server.connect({user, password:""}));
    } finally {
      await admin.end();
    }
  }, {executable,binlog:true});
});

test("column grants, visibility and revocation on prepared statements", async () => {
  await withServer(async server => {
    const admin = await server.connect();
    try {
      await columnPrivileges(admin, user => server.connect({user, password:""}));
    } finally {
      await admin.end();
    }
  }, {executable,binlog:true});
});

test("binary logging checks function creators and a skipped GTID preserves grants", async () => {
  await withServer(async server => {
    const user = "'function_writer'@'localhost'";
    await server.query("CREATE USER " + user);
    await server.query("GRANT CREATE ROUTINE ON ddl_test.* TO " + user);
    const writer = await server.connect({user:"function_writer",password:""});
    try {
      const create = "CREATE FUNCTION logged_fn() RETURNS INT DETERMINISTIC RETURN 42";
      await assert.rejects(writer.query(create), {errno:1419});
      await server.query("SET GLOBAL log_bin_trust_function_creators=ON");
      await writer.query(create);
      await server.query(assign(30));
      await server.query("CREATE TABLE marker(i INT)");
      await server.query(assign(30));
      await server.query("DROP FUNCTION logged_fn");
      await server.query("SET GTID_NEXT='AUTOMATIC'");
      assert.deepEqual((await writer.query("SELECT logged_fn() AS n"))[0],[{n:42}]);
      await writer.query("DROP FUNCTION logged_fn");
    } finally {
      await writer.end();
    }
  }, {executable,binlog:true});
});

test("DDL logs the full 64-bit creation mode and resets it between statements", async () => {
  await withServer(async server => {
    const c = await server.connect();
    try {
      for (const [i,mode] of ["'STRICT_ALL_TABLES,TIME_TRUNCATE_FRACTIONAL'", "''", "DEFAULT"].entries()) {
        await c.query("SET sql_mode=" + mode);
        await c.query(`CREATE FUNCTION mode_${i}() RETURNS INT DETERMINISTIC RETURN 1`);
      }
      const queries = (await dump(c)).filter(packet => packet[5] === 2);
      assert.deepEqual(queries.map(packet => {
        // Status byte, event header, Query post-header and Q_FLAGS2_CODE.
        const pos = 1 + 19 + 13 + 5;
        assert.equal(packet[pos], 1);
        assert.equal(packet[pos+9], 4);
        return packet.readBigUInt64LE(pos+1);
      }), [0x100400000n, 0n, 0x45a00020n]);
    } finally {
      await c.end();
    }
  }, { executable, binlog:true });
});

test("program DDL includes the definer and procedure delimiters while CALL exports only rows", async () => {
  await withServer(async server => {
    await server.query("CREATE TABLE counter_log(n INT)");
    await server.query("BEGIN");
    await server.query("INSERT INTO counter_log VALUES(4)");
    await server.query("CREATE /* skipped */ PROCEDURE change_n() BEGIN UPDATE counter_log SET n=n+2; UPDATE counter_log SET n=n+1; END;");
    await server.query("CALL change_n()");
    assert.deepEqual(await server.query("SELECT * FROM counter_log"), [{n:7}]);
    await server.query("create or replace view totals as SELECT * FROM counter_log");
    await server.query("DROP PROCEDURE change_n");
    await server.query("DROP VIEW totals");
    const events = await server.query("SHOW BINLOG EVENTS");
    const queries = events.filter(e => e.Event_type === "Query").map(e => e.Info);
    assert.equal(queries[1], "BEGIN");
    assert.match(queries[2], /CREATE DEFINER=`report@``writer`@`localhost` PROCEDURE change_n\(\) BEGIN .*; UPDATE .*; END$/);
    // The two autocommit updates in change_n each start a transaction.
    assert.deepEqual(queries.slice(3, 5), ["BEGIN", "BEGIN"]);
    assert.match(queries[5], /create or replace DEFINER=`report@``writer`@`localhost` view totals/);
    assert.match(queries[6], /DROP PROCEDURE change_n$/);
    assert.match(queries[7], /DROP VIEW totals$/);
    assert.equal(events.filter(e => e.Event_type === "Update_rows").length,2);
    assert.ok(!queries.some(q => q.includes("skipped") || q.includes("CALL")));
  }, { executable, binlog:true, user:"report@`writer" });
});

test("account capture is explicit and exports salted verifiers without plaintext", async () => {
  await assert.rejects(withServer(async () => {}, { executable, binlogAccounts:true }), /requires binlog/);
  await withServer(async server => {
    const c = await server.connect();
    try {
      const password = "fixture-only-pass";
      await c.query("BEGIN");
      await c.query("INSERT INTO before_user VALUES(1)");
      await c.query("CREATE USER 'test_member'@'%' IDENTIFIED BY ? REQUIRE SSL", [password]);
      await c.query("ALTER USER 'test_member'@'%' IDENTIFIED BY ? ACCOUNT LOCK", [password]);
      await c.query("GRANT SELECT, INSERT ON ddl_test.* TO 'test_member'@'%'");
      await c.query("REVOKE INSERT ON ddl_test.* FROM 'test_member'@'%'");
      const packets = await dump(c);
      assert.ok(!Buffer.concat(packets).includes(password));
      assert.deepEqual(packets.slice(1,-1).map(p=>p[5]), [15,35,33,2,19,30,16,33,2,33,2,33,2,33,2]);
      const events = await server.query("SHOW BINLOG EVENTS");
      assert.ok(!JSON.stringify(events).includes(password));
      assert.ok(!JSON.stringify(events).includes("$A$005$"));
      const hashes = packets.filter(p=>p[5]===2).map(p=>p.toString().match(/\$A\$005\$[./0-9A-Za-z]{63}/)?.[0]).filter(Boolean);
      assert.equal(hashes.length,2);
      assert.notEqual(hashes[0],hashes[1]);
      await assert.rejects(c.query("CREATE USER 'test_member'@'%' IDENTIFIED BY 'never_logged'"), {errno:1396});
      assert.deepEqual(await dump(c),packets);
    } finally {
      await c.end();
    }
  }, { executable, binlog:true, binlogAccounts:true, initSql:"CREATE TABLE before_user(n INT)" });
});

test("account events retain reuse policy and omit rejected password changes", () =>
  withServer(async server => {
    const admin = await server.connect();
    try {
      const account = "'history_export'@'localhost'";
      const password = "history-export-synthetic";
      await admin.query("CREATE USER " + account + " IDENTIFIED BY ? PASSWORD HISTORY 2 PASSWORD REUSE INTERVAL 7 DAY", [password]);
      await admin.query("ALTER USER " + account + " ACCOUNT LOCK PASSWORD HISTORY 65536 PASSWORD REUSE INTERVAL DEFAULT");
      const before = await dump(admin);
      const log = Buffer.concat(before);
      assert.ok(!log.includes(password));
      assert.ok(log.includes("PASSWORD HISTORY 2 PASSWORD REUSE INTERVAL 7 DAY"));
      assert.ok(log.includes("ACCOUNT LOCK PASSWORD HISTORY 65535 PASSWORD REUSE INTERVAL DEFAULT"));
      await assert.rejects(admin.query("ALTER USER " + account + " IDENTIFIED BY ? ACCOUNT UNLOCK", [password]), {errno:3638});
      assert.deepEqual(await dump(admin), before);
      assert.deepEqual((await admin.query("SELECT account_locked FROM mysql.user WHERE User='history_export'"))[0], [{account_locked:"Y"}]);
    } finally {
      await admin.end();
    }
  }, {executable, binlog:true, binlogAccounts:true}));

test("account events exclude old and new passwords from self-service changes", () =>
  withServer(async server => {
    const admin = await server.connect();
    const old = "previous-fixture-value";
    const next = "changed-fixture-value";
    try {
      await admin.query("CREATE USER 'replace_user'@'localhost' IDENTIFIED BY ? PASSWORD EXPIRE PASSWORD REQUIRE CURRENT", [old]);
      const user = await server.connect({user: "replace_user", password: old, database: undefined, flags: ["CAN_HANDLE_EXPIRED_PASSWORDS"]});
      try {
        await assert.rejects(user.query("SET PASSWORD = ?", [next]), {errno:3892});
        await assert.rejects(user.query("SET PASSWORD = ? REPLACE 'incorrect'", [next]), {errno:3891});
        await assert.rejects(user.query("SELECT 1"), {errno:1820});
        await user.query("SET PASSWORD = ? REPLACE ?", [next, old]);
        assert.deepEqual((await user.query("SELECT 1 AS n"))[0], [{n:1}]);
      } finally {
        await user.end();
      }
      const packets = await dump(admin);
      const log = Buffer.concat(packets);
      assert.ok(!log.includes(old) && !log.includes(next) && !log.includes("incorrect"));
      assert.ok(log.includes("PASSWORD EXPIRE PASSWORD REQUIRE CURRENT"));
      assert.ok(!log.includes(" REPLACE "));
      assert.equal(packets.filter(p => p[5] === 2 && p.includes("$A$005$")).length, 2);
    } finally {
      await admin.end();
    }
  }, {executable, binlog:true, binlogAccounts:true}));

test("a relay without account capture never re-exports credentials", async () => {
  await withServer(async source => {
    await withServer(async relay => {
      await relay.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1', SOURCE_PORT=?, SOURCE_USER=?, SOURCE_PASSWORD=?, SOURCE_AUTO_POSITION=1",
        [source.port, source.getUsername(), source.getPassword()]);
      await relay.startReplication();
      const c = await relay.connect();
      try {
        await dump(c);
        await source.query("CREATE USER 'relayed'@'%' IDENTIFIED BY 'fixture-only'");
        assert.equal((await relay.query("SELECT User FROM mysql.user WHERE User='relayed'")).length,1);
        await assert.rejects(dump(c), {errno:1236});
      } finally {
        await c.end();
      }
    }, { executable, binlog:true });
  }, { executable, binlog:true, binlogAccounts:true });
});

test("row file import verifies checksums, transaction boundaries and before images atomically", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const initSql = "CREATE TABLE inbound(id INT PRIMARY KEY, v VARCHAR(32));";
  await withServer(async source => {
    const client = await source.connect();
    try {
      await source.query("RESET BINARY LOGS AND GTIDS");
      await source.query("INSERT INTO inbound VALUES(1,'first'),(2,NULL)");
      await source.query("UPDATE inbound SET v='second' WHERE id=1");
      await source.query("DELETE FROM inbound WHERE id=2");
      const packets = await dump(client);
      const file = () => Buffer.concat([Buffer.from("fe62696e","hex"), ...packets.slice(1,-1).map(p=>p.subarray(1))]);
      await withServer(async server => {
        const select = "SELECT * FROM inbound";
        const bytes = file();
        const bad = Buffer.from(bytes);
        bad[bad.length-1] ^= 1;
        await assert.rejects(server.applyBinlog(bad), /checksum mismatch/);
        await assert.rejects(server.applyBinlog(bytes.subarray(0,bytes.length-31)), /incomplete file/);
        const update = packets.find(p=>p[5] === 31);
        update[update.indexOf("first")] ^= 1;
        update.writeUInt32LE(zlib.crc32(update.subarray(1,-4)),update.length-4);
        await assert.rejects(server.applyBinlog(file()), /before image mismatch/);
        assert.deepEqual(await server.query(select), []);
        assert.deepEqual(await server.applyBinlog(bytes), { transactions:3, changes:4 });
        assert.deepEqual(await server.query(select), await source.query(select));
      }, { executable, initSql });
    } finally { await client.end(); }
  }, { executable, initSql, binlog:true });
});

test("row import preserves binary values and wide integers and rejects incompatible targets", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const initSql = "CREATE TABLE wide_log(id INT UNSIGNED PRIMARY KEY, v VARBINARY(32), n BIGINT);";
  await withServer(async source => {
    const client = await source.connect();
    try {
      await source.query("RESET BINARY LOGS AND GTIDS");
      await source.query("INSERT INTO wide_log VALUES(17,X'00ff',9007199254740993)");
      await source.query("UPDATE wide_log SET n=-9007199254740993 WHERE id=17");
      const packets = await dump(client);
      const bytes = Buffer.concat([Buffer.from("fe62696e","hex"), ...packets.slice(1,-1).map(p=>p.subarray(1))]);
      await withServer(async server => {
        await assert.rejects(server.applyBinlog(bytes), /signedness mismatch/);
        await server.query("DROP TABLE wide_log");
        await server.query(initSql);
        await server.applyBinlog(bytes);
        const c = await server.connect({supportBigNumbers:true,bigNumberStrings:true});
        try {
          assert.deepEqual((await c.query("SELECT * FROM wide_log"))[0], [{id:17, v:Buffer.from([0,255]), n:"-9007199254740993"}]);
        } finally { await c.end(); }
      }, { executable, initSql:initSql.replace(" UNSIGNED","") });
    } finally { await client.end(); }
  }, { executable, initSql, binlog:true });
});

test("inbound pulls checkpoint committed rows, reconnect on rotation and stop on demand", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const initSql = "CREATE TABLE inbox(id INT PRIMARY KEY);";
  await withServer(async source => withServer(async target => {
    await source.query("RESET BINARY LOGS AND GTIDS");
    await source.query("INSERT INTO inbox VALUES(1)");
    const connect = () => source.connect();
    const first = await target.pullBinlog(await connect(), {file:"binlog.000001"});
    assert.equal(first.transactions,1);
    const {cursor} = first;
    assert.deepEqual(await target.pullBinlog(await connect(), cursor), {transactions:0,changes:0,cursor});
    await assert.rejects(target.pullBinlog(await connect(), {...cursor,uuid:"wrong"}), /source UUID mismatch/);
    await source.query("INSERT INTO inbox VALUES(2)");
    await source.query("FLUSH BINARY LOGS");
    await source.query("INSERT INTO inbox VALUES(3)");
    const controller = new AbortController();
    const stream = target.followBinlog(connect,cursor,{intervalMs:10,signal:controller.signal});
    const next = await stream.next();
    assert.equal(next.value.cursor.file,"binlog.000002");
    const pending = stream.next();
    await source.query("INSERT INTO inbox VALUES(4)");
    await pending;
    controller.abort();
    assert.equal((await stream.next()).done,true);
    const sql = "SELECT * FROM inbox ORDER BY id";
    assert.deepEqual(await target.query(sql),await source.query(sql));
  }, {executable,initSql}), {executable,initSql,binlog:true});
});

test("a failed inbound batch leaves its checkpoint reusable", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const initSql = "CREATE TABLE inbox(id INT PRIMARY KEY);";
  await withServer(async source => withServer(async target => {
    await source.query("RESET BINARY LOGS AND GTIDS");
    await source.query("INSERT INTO inbox VALUES(1)");
    await source.query("INSERT INTO inbox VALUES(2)");
    await target.query("INSERT INTO inbox VALUES(2)");
    const start = Object.freeze({file:"binlog.000001", position:4});
    await assert.rejects(target.pullBinlog(await source.connect(), {file:"missing"}), {errno:1236});
    await assert.rejects(target.pullBinlog(await source.connect(), start), {errno:1062});
    assert.deepEqual(await target.query("SELECT * FROM inbox"), [{id:2}]);
    await target.query("DELETE FROM inbox");
    const batch = await target.pullBinlog(await source.connect(), start);
    assert.equal(batch.transactions,2);
    assert.deepEqual(await target.query("SELECT * FROM inbox ORDER BY id"), [{id:1},{id:2}]);
  }, {executable,initSql}), {executable,initSql,binlog:true});
});

import { typedTable, typedWrites, typedSelect } from "./differential/inbound-types.mjs";

test("inbound decimal, floating point and temporal row images preserve exact values", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const initSql = "CREATE DATABASE incoming;" + typedTable;
  await withServer(async source => withServer(async target => {
    await source.query("RESET BINARY LOGS AND GTIDS");
    for (const sql of typedWrites) await source.query(sql);
    const result = await target.pullBinlog(await source.connect(), {file:"binlog.000001"});
    assert.equal(result.changes,7);
    const a = await source.connect({dateStrings:true});
    const b = await target.connect({dateStrings:true});
    try {
      assert.deepEqual((await b.query(typedSelect))[0], (await a.query(typedSelect))[0]);
    } finally {await a.end(); await b.end();}
  }, {executable,initSql}), {executable,initSql,binlog:true});
});

test("inbound metadata rejects incompatible decimal, temporal and string widths before writing", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const ddl = "CREATE TABLE widths(id INT PRIMARY KEY, amount DECIMAL(9,3), elapsed TIME(3), name VARCHAR(10), payload BLOB)";
  await withServer(async source => withServer(async target => {
    await source.query("RESET BINARY LOGS AND GTIDS");
    await source.query("INSERT INTO widths VALUES (1,0.125,'-00:00:00.123','abc',X'00ff')");
    for (const [from,to,error] of [
      ["9,3","9,2",/decimal precision mismatch/],
      ["TIME(3)","TIME(6)",/temporal precision mismatch/],
      ["VARCHAR(10)","VARCHAR(11)",/string width mismatch/],
      ["BLOB","MEDIUMBLOB",/blob width mismatch/],
    ]) {
      await target.query(ddl.replace(from,to));
      await assert.rejects(target.pullBinlog(await source.connect(), {file:"binlog.000001"}),error);
      assert.deepEqual(await target.query("SELECT * FROM widths"), []);
      await target.query("DROP TABLE widths");
    }
  }, {executable}), {executable,initSql:ddl,binlog:true});
});

import { jsonTable, jsonWrites, jsonSelect } from "./differential/inbound-types.mjs";
import { binaryJson } from "./binlog-json.mjs";

test("inbound JSON preserves nulls, nested values, full-width numbers and update images", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const initSql = "CREATE DATABASE incoming;" + jsonTable;
  await withServer(async source => withServer(async target => {
    await source.query("RESET BINARY LOGS AND GTIDS");
    for (const sql of jsonWrites) await source.query(sql);
    const result = await target.pullBinlog(await source.connect(), {file:"binlog.000001"});
    assert.equal(result.changes,10);
    const c = await target.connect({jsonStrings:true});
    try {
      const [rows] = await c.query(jsonSelect);
      assert.match(rows[0].doc,/18446744073709551615/);
      assert.equal(rows[1].doc,"null");
      assert.equal(rows[2].doc,null);
      assert.deepEqual(await target.query(jsonSelect), await source.query(jsonSelect));
    } finally {await c.end();}
  }, {executable,initSql}), {executable,initSql,binlog:true});
});

test("binary JSON rejects backward offsets, invalid literals and truncated strings", () => {
  for (const hex of ["0201000700020000","0403","0c0561","0c8080808080","040000"]) {
    assert.throws(()=>binaryJson(Buffer.from(hex,"hex")), /JSON/);
  }
});

test("inbound JSON detects adjacent uint64 and SQL NULL conflicts", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const initSql = "CREATE DATABASE incoming;" + jsonTable;
  await withServer(async source => withServer(async target => {
    const insert = "INSERT INTO incoming.documents VALUES (1,'18446744073709551615',0),(2,'null',0)";
    await source.query(insert);
    await target.query(insert.replace("615","614").replace("'null'","NULL"));
    await source.query("RESET BINARY LOGS AND GTIDS");
    await source.query("UPDATE incoming.documents SET revision=1 WHERE id=1");
    await source.query("UPDATE incoming.documents SET revision=1 WHERE id=2");
    const pull = async () => target.pullBinlog(await source.connect(),{file:"binlog.000001"});
    await assert.rejects(pull(), /before image mismatch/);
    await target.query("UPDATE incoming.documents SET doc='18446744073709551615' WHERE id=1");
    await assert.rejects(pull(), /before image mismatch/);
    assert.equal((await target.query(jsonSelect))[0].revision,0);
    await target.query("UPDATE incoming.documents SET doc='null' WHERE id=2");
    assert.equal((await pull()).changes,2);
  }, {executable,initSql}), {executable,initSql,binlog:true});
});

test("inbound GTID positioning fills holes across rotation and rejects missing history", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const initSql = "CREATE TABLE holes(id INT PRIMARY KEY)";
  await withServer(async source => withServer(async target => {
    const [{uuid}] = await source.query("SELECT @@server_uuid AS uuid");
    for(let i=1;i<=4;i++) {
      await source.query("INSERT INTO holes VALUES(?)",[i]);
      if(i===2) await source.query("FLUSH BINARY LOGS");
    }
    await target.query("INSERT INTO holes VALUES(1),(3)");
    const pull = async cursor => target.pullBinlog(await source.connect(),cursor);
    const first = await pull({gtidSet:uuid+":1:3"});
    assert.deepEqual(first,{transactions:2,changes:2,cursor:{uuid,gtidSet:uuid+":1-4"}});
    assert.deepEqual(await pull(first.cursor),{transactions:0,changes:0,cursor:first.cursor});
    await source.query("PURGE BINARY LOGS TO 'binlog.000002'");
    await assert.rejects(pull({gtidSet:""}),{errno:1236});
    await assert.rejects(pull({gtidSet:uuid+":1-5"}),{errno:1236});
    await source.query("INSERT INTO holes VALUES(5)");
    const resumed = await pull(first.cursor);
    assert.equal(resumed.cursor.gtidSet,uuid+":1-5");
    assert.deepEqual(await target.query("SELECT * FROM holes ORDER BY id"),await source.query("SELECT * FROM holes ORDER BY id"));
  }, {executable,initSql}), {executable,initSql,binlog:true});
});

import { GtidSet, taggedGtid } from "./binlog-gtid.mjs";

test("GTID checkpoints merge overlapping ranges without losing 64-bit precision", () => {
  const a = "11111111-2222-3333-4444-555555555555";
  const b = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
  const set = new GtidSet(`${b.toUpperCase()}:9007199254740993-9223372036854775806,\n${a}:5:2-4:3-4,${a}:1`);
  assert.equal(set.toString(),`${a}:1-5,${b}:9007199254740993-9223372036854775806`);
  const request = set.request();
  assert.equal(request.readBigUInt64LE(59),9007199254740993n);
  assert.equal(request.readBigUInt64LE(67),9223372036854775807n);
  for (const invalid of ["0","1:","-1","2-1","9223372036854775807","tag:","1.5"]) {
    assert.throws(()=>new GtidSet(a+":"+invalid),/GTID set/);
  }
});

test("failed GTID imports leave a reusable cursor for followBinlog", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const initSql = "CREATE TABLE resume_rows(id INT PRIMARY KEY)";
  await withServer(async source => withServer(async target => {
    await source.query("INSERT INTO resume_rows VALUES(1)");
    await source.query("INSERT INTO resume_rows VALUES(2)");
    await target.query("INSERT INTO resume_rows VALUES(2)");
    const cursor = Object.freeze({gtidSet:""});
    await assert.rejects(target.pullBinlog(await source.connect(),cursor),{errno:1062});
    assert.deepEqual(await target.query("SELECT * FROM resume_rows"),[{id:2}]);
    await target.query("DELETE FROM resume_rows");
    const stream = target.followBinlog(()=>source.connect(),cursor,{intervalMs:5});
    try {
      const first = (await stream.next()).value;
      assert.equal(first.changes,2);
      await source.query("INSERT INTO resume_rows VALUES(3)");
      const next = (await stream.next()).value;
      assert.equal(next.changes,1);
      assert.equal(next.cursor.gtidSet,next.cursor.uuid+":1-3");
    } finally {await stream.return();}
  }, {executable,initSql}), {executable,initSql,binlog:true});
});

test("tagged transaction IDs retain large sequence numbers and independent intervals", () => {
  const sid = "11111111-2222-3333-4444-555555555555";
  // MySQL 8.4.10 GTID_TAGGED_LOG_EVENT payloads for the same source and tag.
  const payloads = [
    "02620000000222222222444466668888aaaaaaaaaaaa0409100604686908040a100c7f038fa96468630610250412d3d009",
    "026e0000000222222222444466668888aaaaaaaaaaaa047f020000000000400604686908040a140c7f3c97a964686306103d0412d3d009",
    "02ac0000000222222222444466668888aaaaaaaaaaaa04fffcffffffffffffff0640613132333435363738393031323334353637383930313233343536373839303108000a040c7f44ee486568630610b90412d3d009",
  ].map(hex=>Buffer.from(hex,"hex"));
  const set = new GtidSet(sid+":1-514:Hi:512:514:next:513");
  for(const bytes of payloads) set.record(taggedGtid(bytes));
  assert.equal(set.toString(),sid+":1-514:a1234567890123456789012345678901:9223372036854775806:hi:512-514:9007199254740993:next:513");
  assert.throws(()=>set.record(taggedGtid(payloads[0])),/duplicate GTID/);
  assert.throws(()=>taggedGtid(payloads[1].subarray(0,-1)),/GTID/);
  for(const invalid of ["bad-tag:1","ok:next:1","1:tag","a".repeat(33)+":1"]) {
    assert.throws(()=>new GtidSet(sid+":"+invalid),/GTID/);
  }
});

test("a tagged checkpoint does not suppress untagged rows with the same sequence", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const initSql = "CREATE TABLE tagged_rows(id INT PRIMARY KEY)";
  await withServer(async source => withServer(async target => {
    const [{uuid}] = await source.query("SELECT @@server_uuid AS uuid");
    await source.query("INSERT INTO tagged_rows VALUES(1)");
    const pull = async cursor => target.pullBinlog(await source.connect(),cursor);
    const result = await pull({gtidSet:uuid+":blue:1"});
    assert.equal(result.changes,1);
    assert.equal(result.cursor.gtidSet,uuid+":1:blue:1");
    assert.equal((await pull(result.cursor)).changes,0);
    assert.deepEqual(await target.query("SELECT * FROM tagged_rows"),[{id:1}]);
  }, {executable,initSql}), {executable,initSql,binlog:true});
});

test("schema replay checkpoints each migration and write without executing unrelated SQL", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  await withServer(async source => withServer(async target => {
    const sourceSql = [
      "CREATE DATABASE migrate",
      "CREATE TABLE migrate.items(id INT PRIMARY KEY, name VARCHAR(40))",
      "INSERT INTO migrate.items VALUES(1,'a')",
      "ALTER TABLE migrate.items ADD COLUMN n INT DEFAULT 4",
      "UPDATE migrate.items SET n=9 WHERE id=1",
      "CREATE INDEX ix_n ON migrate.items(n)",
    ];
    for(const statement of sourceSql) await source.query(statement);
    await source.query("DROP TABLE migrate.items");
    let cursor = {file:"binlog.000001"};
    const pull = async options => target.pullBinlog(await source.connect(),cursor,options);
    await assert.rejects(pull(),/only row transactions/);
    await assert.rejects(pull({ddlSchema:"other"}),/schema mismatch/);
    for (const changes of [0,0,1,0,1,0]) {
      const batch = await pull({ddlSchema:"migrate"});
      assert.equal(batch.transactions,1);
      assert.equal(batch.changes,changes);
      assert.ok(batch.cursor.position>(cursor.position??4));
      cursor=batch.cursor;
    }
    await assert.rejects(pull({ddlSchema:"migrate"}),/unsupported DDL/);
    assert.deepEqual(await target.query("SELECT * FROM migrate.items"),[{id:1,name:"a",n:9}]);
  }, {executable}), {executable,binlog:true});
});

import { migration } from "./binlog-ddl.mjs";

test("schema replay rejects extra statements, destructive changes and out-of-scope names", () => {
  const parse = sql => migration(sql, "local_db", "local_db");
  for(const sql of [
    "DROP TABLE t","CREATE USER x","CREATE TABLE t AS SELECT 1",
    "CREATE TABLE t (id INT, FOREIGN KEY(id) REFERENCES other_db.parent(id))",
    "ALTER TABLE t ADD CONSTRAINT fk FOREIGN KEY(id) REFERENCES other_db.parent(id)",
    "CREATE TABLE t (id INT, FOREIGN KEY(id) REFERENCES p(id) ON DELETE SET DEFAULT)",
    "CREATE TABLE other_db.t (id INT)","ALTER TABLE t DROP COLUMN n",
    "ALTER TABLE t ADD n INT, DROP COLUMN v", "CREATE TABLE t (id INT); DROP TABLE t",
    "CREATE TABLE t (id INT) /*!50100 AS SELECT 1 */","CREATE TABLE t (n INT DEFAULT (1+2))",
    "CREATE TABLE t (id INT) ENGINE=MyISAM","CREATE TABLE t (id INT) DATA DIRECTORY='/tmp'",
    "CREATE INDEX ix ON other_db.t(id)", "CREATE TABLE t (n INT DEFAULT 0);"
  ]) assert.throws(()=>parse(sql),/unsupported DDL/);
  assert.equal(parse("CREATE TABLE `t` (`id` INT UNSIGNED NOT NULL PRIMARY KEY, `n` DECIMAL(9,2))"),
    "CREATE TABLE `local_db`.`t` (`id` INT UNSIGNED NOT NULL PRIMARY KEY, `n` DECIMAL(9, 2))");
});

test("a failed additive migration leaves the previous GTID cursor reusable", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  await withServer(async source => withServer(async target => {
    await source.query("CREATE TABLE t(id INT PRIMARY KEY)");
    await source.query("INSERT INTO t VALUES(1)");
    await source.query("ALTER TABLE t ADD COLUMN n INT DEFAULT 3");
    const options = {ddlSchema:source.getDatabase()};
    const pull = async cursor=>target.pullBinlog(await source.connect(),cursor,options);
    const first = await pull({gtidSet:""});
    const second = await pull(first.cursor);
    await target.query("ALTER TABLE t ADD COLUMN n INT DEFAULT 7");
    const saved = Object.freeze({...second.cursor});
    await assert.rejects(pull(saved),/duplicate column/i);
    assert.deepEqual(await target.query("SELECT * FROM t"),[{id:1,n:7}]);
    await target.query("ALTER TABLE t DROP COLUMN n");
    const retry = await pull(saved);
    assert.equal(retry.transactions,1);
    assert.deepEqual(await target.query("SELECT * FROM t"),[{id:1,n:3}]);
    assert.equal((await pull(retry.cursor)).transactions,0);
  }, {executable}), {executable,binlog:true});
});

test("named GTID checkpoints commit with rows, survive a simulated crash and reject a different source", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const initSql = "CREATE TABLE progress(id INT PRIMARY KEY)";
  await withServer(async source => withServer(async target => {
    const options = {checkpoint:"progress"};
    const read = () => target.getBinlogCheckpoint(options.checkpoint);
    const pull = async () => target.pullBinlog(await source.connect(),{gtidSet:""},options);
    assert.equal(await read(),null);
    await source.query("INSERT INTO progress VALUES(1)");
    const first = await pull();
    assert.deepEqual(await read(),first.cursor);
    await source.query("INSERT INTO progress VALUES(2)");
    await source.query("INSERT INTO progress VALUES(3)");
    await target.query("INSERT INTO progress VALUES(3)");
    await assert.rejects(pull(),{errno:1062});
    assert.deepEqual(await read(),first.cursor);
    await target.crash();
    await target.restart();
    assert.deepEqual(await read(),first.cursor);
    assert.deepEqual(await target.query("SELECT * FROM progress ORDER BY id"),[{id:1},{id:3}]);
    await target.query("DELETE FROM progress WHERE id=3");
    const second = await pull();
    assert.equal(second.changes,2);
    assert.deepEqual(await read(),second.cursor);
    assert.equal((await pull()).changes,0);
    await assert.rejects(target.pullBinlog(await source.connect(),{file:"binlog.000001"},options),/checkpoint mode mismatch/);
    await withServer(async other => {
      await assert.rejects(target.pullBinlog(await other.connect(),{gtidSet:""},options),/source UUID mismatch/);
    }, {executable,binlog:true});
  }, {executable,initSql}), {executable,initSql,binlog:true});
});

test("file checkpoints track implicit DDL commits and stay put when a migration fails", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  await withServer(async source => withServer(async target => {
    const options = {checkpoint:"ddl",ddlSchema:"ddl_test"};
    const pull = async () => target.pullBinlog(await source.connect(),{file:"binlog.000001"},options);
    await source.query("CREATE TABLE progress(id INT PRIMARY KEY)");
    await source.query("FLUSH BINARY LOGS");
    await source.query("ALTER TABLE progress ADD COLUMN v INT DEFAULT 2");
    await source.query("INSERT INTO progress VALUES(1,4)");
    const first = await pull();
    assert.deepEqual(await target.getBinlogCheckpoint("ddl"),first.cursor);
    await target.query("ALTER TABLE progress ADD COLUMN v INT DEFAULT 3");
    await assert.rejects(pull(),/duplicate column/i);
    await target.restart();
    assert.deepEqual(await target.getBinlogCheckpoint("ddl"),first.cursor);
    await target.query("ALTER TABLE progress DROP COLUMN v");
    assert.equal((await pull()).cursor.file,"binlog.000002");
    assert.equal((await pull()).changes,1);
    assert.deepEqual(await target.query("SELECT * FROM progress"),[{id:1,v:4}]);
    await target.query("RESET BINARY LOGS AND GTIDS");
    assert.equal((await pull()).changes,0);
  }, {executable}), {executable,binlog:true});
});

test("a stale import cannot overwrite another session's checkpoint", async () => {
  await withServer(async target=>{
    const a=await target.connect(), b=await target.connect();
    const arm = (c,position) => target.owner.control(target.index,"armCheckpoint",{
      connection:c.threadId,channel:"race",sql:"COMMIT",previous:null,next:{file:"binlog.000001",position}
    });
    try {
      await a.beginTransaction();
      await b.beginTransaction();
      await b.query("INSERT INTO progress VALUES(1)");
      await arm(a,200);
      await arm(b,120);
      await a.commit();
      await assert.rejects(b.commit(),/Stale replication checkpoint/);
      await b.rollback();
      assert.deepEqual(await target.query("SELECT * FROM progress"),[]);
      assert.equal((await target.getBinlogCheckpoint("race")).position,200);
    } finally {await a.end();await b.end();}
  },{executable,initSql:"CREATE TABLE progress(id INT PRIMARY KEY)"});
});

test("a relay preserves sparse origin GTIDs through rotation, purge and downstream resume", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const initSql = "CREATE TABLE relay_rows(id INT PRIMARY KEY)";
  const opts = {executable,initSql,binlog:true};
  await withServer(async source=>withServer(async relay=>withServer(async target=>{
    const [{uuid}] = await source.query("SELECT @@server_uuid AS uuid");
    const [{uuid:local}] = await relay.query("SELECT @@server_uuid AS uuid");
    for(let i=1;i<=4;i++) await source.query("INSERT INTO relay_rows VALUES(?)",[i]);
    const start={gtidSet:uuid+":1:3"};
    const options={preserveGtid:true,checkpoint:"channel"};
    const pull = async ()=>relay.pullBinlog(await source.connect(),start,options);
    assert.equal((await pull()).changes,1);
    assert.equal((await pull()).changes,1);
    assert.equal((await pull()).transactions,0);
    const history=async ()=>(await relay.query("SELECT @@global.gtid_executed AS g"))[0].g;
    assert.equal(await history(),uuid+":2:4");
    const first = await target.pullBinlog(await relay.connect(),{gtidSet:""});
    assert.equal(first.cursor.gtidSet,uuid+":2:4");
    await relay.query("FLUSH BINARY LOGS");
    await relay.query("PURGE BINARY LOGS TO 'binlog.000002'");
    await assert.rejects(target.pullBinlog(await relay.connect(),{gtidSet:uuid+":4"}),{errno:1236});
    await relay.query("INSERT INTO relay_rows VALUES(8)");
    assert.equal(await history(),[uuid+":2:4",local+":1"].sort().join(","));
    await source.query("INSERT INTO relay_rows VALUES(5)");
    await pull();
    const resumed=await target.pullBinlog(await relay.connect(),first.cursor);
    assert.equal(resumed.transactions,2);
    assert.equal(resumed.cursor.gtidSet,[uuid+":2:4-5",local+":1"].sort().join(","));
    assert.deepEqual(await target.query("SELECT * FROM relay_rows ORDER BY id"),[2,4,5,8].map(id=>({id})));
  },opts),opts),opts);
});

test("duplicate origin rolls back a replay even through a fresh channel", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const opts={executable,initSql:"CREATE TABLE relay_rows(id INT PRIMARY KEY)",binlog:true};
  await withServer(async source=>withServer(async relay=>{
    const pull=async checkpoint=>relay.pullBinlog(await source.connect(),{file:"binlog.000001"},{preserveGtid:true,checkpoint});
    await source.query("INSERT INTO relay_rows VALUES(1)");
    await assert.rejects(pull(undefined),/requires a named checkpoint/);
    await pull("first");
    await relay.query("DELETE FROM relay_rows");
    await assert.rejects(pull("second"),/Duplicate or local import GTID/);
    assert.equal(await relay.getBinlogCheckpoint("second"),null);
    assert.deepEqual(await relay.query("SELECT * FROM relay_rows"),[]);
  },opts),opts);
});

test("automatic GTID tags are session scoped and require delegated privileges", async () => {
  await withServer(async server => {
    await localTags(q => server.query(q));
    await tagPrivileges(q => server.query(q), () => server.connect({user:"tagger", password:""}));
  }, {executable, binlog:true});
});

test("a DDL implicit commit keeps both tagged transactions on the replica", async () => {
  await withCluster(async cluster => {
    const {primary, replicas:[replica]} = cluster;
    await primary.query("CREATE TABLE batch(id INT PRIMARY KEY)");
    await primary.query("SET gtid_next='AUTOMATIC:setup'");
    await primary.query("BEGIN");
    await primary.query("INSERT INTO batch VALUES(1)");
    await primary.query("CREATE TABLE marker(id INT PRIMARY KEY)");
    await cluster.waitForReplication();
    const [{ids}] = await primary.query("SELECT @@global.gtid_executed AS ids");
    assert.match(ids, /:setup:1-2$/);
    assert.deepEqual(await replica.query("SELECT @@global.gtid_executed AS ids, @@gtid_next AS setting"),
      [{ids, setting:"AUTOMATIC"}]);
    assert.deepEqual(await replica.query("SELECT * FROM batch"), [{id:1}]);
    assert.deepEqual(await replica.query("SELECT * FROM marker"), []);
  }, {replicas:1, executable, binlog:true});
});

test("explicit GTIDs consume committed transactions and skip duplicate writes", async () => {
  await withServer(async server => {
    await explicitTransactions(sql => server.query(sql));
    const other = await server.connect();
    try {
      await server.query(assign(14));
      const [{held}] = await server.query("SELECT @@global.gtid_owned AS held");
      assert.ok(held.startsWith(origin + ":14#"));
      const wait = other.query(assign(14)).then(() => "claimed");
      const first = await Promise.race([wait, new Promise(resolve => setTimeout(() => resolve("waiting"), 40))]);
      assert.equal(first, "waiting");
      await server.query("INSERT INTO explicit_t VALUES(14)");
      await wait;
      const [result] = await other.query("INSERT INTO explicit_t VALUES(15)");
      assert.equal(result.affectedRows, 0);
      await other.query(assign(16));
      await other.reset();
      await server.query(assign(16));
      const reclaim = other.query(assign(16));
      await server.query("ROLLBACK");
      await reclaim;
      assert.equal((await other.query("SELECT @@gtid_owned AS held"))[0][0].held, origin + ":16");
      assert.deepEqual(await server.query("SELECT * FROM explicit_t ORDER BY id"), [{id:1},{id:8},{id:14}]);
    } finally {
      await other.end();
    }
  }, {executable, binlog:true});
});

test("local GTID allocation fills holes across rotation and skips active claims", async () => {
  await withServer(async server => {
    const uuid = await localAssignments(sql => server.query(sql), () => server.connect());
    const reader = await server.connect();
    try {
      const sequences = packets => packets.filter(p => p[5] === 33).map(p => p.readBigUInt64LE(37));
      assert.deepEqual(sequences(await autoDump(reader, uuid, [])), [6n,1n,3n,2n,4n,5n,7n]);
      const checkpoint = [[1,2],[3,4],[6,7]];
      assert.deepEqual(sequences(await autoDump(reader, uuid, checkpoint)), [2n,4n,5n,7n]);
      await server.query("PURGE BINARY LOGS TO 'binlog.000002'");
      assert.deepEqual(await server.query("SELECT @@global.gtid_purged AS ids"), [{ids:uuid + ":1:3:6"}]);
      await assert.rejects(autoDump(reader, uuid, [[1,4]]), {errno:1236});
      assert.deepEqual(sequences(await autoDump(reader, uuid, checkpoint)), [2n,4n,5n,7n]);
    } finally {
      await reader.end();
    }
  }, {executable, binlog:true});
});

test("explicit account GTIDs cover successful statements and skip duplicates", async () => {
  await withServer(async server => {
    await explicitAccounts(sql => server.query(sql));
    const c = await server.connect();
    try {
      const packets = await dump(c);
      assert.equal(packets.filter(p => p[5] === 42).length, 11);
      await c.query(assign("accounts:14"));
      await c.query("CREATE USER 'tag_member'@'%' IDENTIFIED BY ?", ["only-in-fixture"]);
      const raw = Buffer.concat(await dump(c));
      assert.ok(!raw.includes("only-in-fixture"));
      assert.ok(raw.includes("$A$005$"));
      assert.ok(!JSON.stringify(await server.query("SHOW BINLOG EVENTS")).includes("$A$005$"));
    } finally {
      await c.end();
    }
  }, {executable, binlog:true, binlogAccounts:true});
});

test("explicit procedure GTIDs preserve the first autocommit write on a later error", async () => {
  await withServer(async server => {
    await explicitProcedures(sql => server.query(sql));
    const c = await server.connect();
    try {
      const packets = await dump(c);
      assert.equal(packets.filter(p => p[5] === 42).length, 3);
      // Each image contains a null bitmap and the two INT columns id,n.
      // The first two calls commit one update each, the third commits two.
      assert.deepEqual(packets.filter(p => p[5] === 31).map(p => [
        p.readInt32LE(p.length - 17), p.readInt32LE(p.length - 8),
      ]), [[0,1],[1,2],[2,3],[3,5]]);
    } finally {
      await c.end();
    }
  }, {executable, binlog:true});
});

test("setting an explicit GTID does not grant account administration", async () => {
  await withServer(async server => {
    await server.query("CREATE USER 'id_writer'@'%'");
    await server.query("GRANT SELECT ON ddl_test.* TO 'id_writer'@'%'");
    await server.query("GRANT SESSION_VARIABLES_ADMIN ON *.* TO 'id_writer'@'%'");
    const c = await server.connect({user:"id_writer", password:""});
    try {
      await c.query(assign(59));
      await assert.rejects(c.query("CREATE USER 'unwanted'@'%'"), {errno:1227});
      const [[{held}]] = await c.query("SELECT @@gtid_owned AS held");
      assert.equal(held, "");
      const [{ids}] = await server.query("SELECT @@global.gtid_executed AS ids");
      assert.ok(!ids.includes(origin));
      await server.query("CREATE USER 'unwanted'@'%'");
    } finally {
      await c.end();
    }
  }, {executable});
});

test("seeding purged history leaves log files unchanged and requires a matching checkpoint", async () => {
  await withServer(async server => {
    const uuid = await seedHistory(sql => server.query(sql), () => server.connect({user:"seed_writer",password:""}));
    await server.query("SET GLOBAL gtid_purged=?", [uuid + ":1-1000000000"]);
    await server.query("INSERT INTO seed_data VALUES(2)");
    const reader = await server.connect();
    try {
      await assert.rejects(autoDump(reader, uuid, [[1,1000000000]]), {errno:1236});
      const packets = await autoDump(reader, uuid, [[1,1000000001]]);
      assert.deepEqual(packets.filter(p => p[5] === 33).map(p => p.readBigUInt64LE(37)), [1000000001n]);
    } finally {
      await reader.end();
    }
  }, {executable, binlog:true});
});

test("binary prepared GTID settings bind values and preserve transaction boundaries", async () => {
  await withServer(async server => {
    const c = await server.connect();
    try {
      await preparedHistory(c);
    } finally {
      await c.end();
    }
  }, {executable, initSql:"CREATE TABLE seed_data(id INT PRIMARY KEY); INSERT INTO seed_data VALUES(1)"});
});

test("prepared GTID settings recheck grants and treat parameters as data", async () => {
  await withServer(async server => {
    await server.query("CREATE USER 'gtid_writer'@'%'");
    await server.query("GRANT SELECT ON ddl_test.* TO 'gtid_writer'@'%'");
    await server.query("GRANT SYSTEM_VARIABLES_ADMIN ON *.* TO 'gtid_writer'@'%'");
    const c = await server.connect({user:"gtid_writer", password:""});
    try {
      const next = await c.prepare("SET gtid_next=?");
      const seed = await c.prepare("SET GLOBAL gtid_purged=?");
      await seed.execute(["+" + origin + ":10"]);
      await assert.rejects(next.execute(["AUTOMATIC:x'; DROP DATABASE ddl_test; -- "]), {errno:1774});
      await assert.rejects(next.execute(["AUTOMATIC:x"]), {errno:6038});
      await server.query("GRANT TRANSACTION_GTID_TAG ON *.* TO 'gtid_writer'@'%'");
      await next.execute(["AUTOMATIC:x"]);
      await server.query("REVOKE SYSTEM_VARIABLES_ADMIN ON *.* FROM 'gtid_writer'@'%'");
      await assert.rejects(seed.execute(["+" + origin + ":11"]), {errno:1227});
      await assert.rejects(next.execute(["AUTOMATIC"]), {errno:1227});
      assert.deepEqual(await server.query("SELECT @@gtid_purged AS p"), [{p:origin + ":10"}]);
    } finally {
      await c.end();
    }
  }, {executable});
});

test("SQL GTID handles support user variables, reuse and replacement", async () => {
  await withServer(async server => {
    await namedHistory(q => server.query(q));
  }, {executable, binlog:true});
});

test("named statements are private and recheck authorization at EXECUTE", async () => {
  await withServer(async server => {
    await server.query("CREATE USER 'named_writer'@'%'");
    await server.query("GRANT SELECT ON ddl_test.* TO 'named_writer'@'%'");
    await server.query("PREPARE local_plan FROM 'SELECT 1'");
    const c = await server.connect({user:"named_writer", password:""});
    try {
      await assert.rejects(c.query("EXECUTE local_plan"), {errno:1243});
      await c.query("SET @sql='INSERT INTO named_data VALUES(1)'");
      await c.query("PREPARE local_plan FROM @sql");
      await assert.rejects(c.query("EXECUTE local_plan"), {errno:1142});
      await c.query("PREPARE setting FROM 'SET GTID_NEXT=?'");
      await c.query("SET @v='AUTOMATIC'");
      await assert.rejects(c.query("EXECUTE setting USING @v"), {errno:1227});
      await server.query("GRANT SYSTEM_VARIABLES_ADMIN ON *.* TO 'named_writer'@'%'");
      await c.query("EXECUTE setting USING @v");
      await c.query("PREPARE seed FROM 'SET GLOBAL gtid_purged=?'");
      await c.query("SET @v=?", ["+" + origin + ":32"]);
      await c.query("EXECUTE seed USING @v");
      await server.query("REVOKE SYSTEM_VARIABLES_ADMIN ON *.* FROM 'named_writer'@'%'");
      await c.query("SET @v=?", ["+" + origin + ":33"]);
      await assert.rejects(c.query("EXECUTE seed USING @v"), {errno:1227});
      await c.reset();
      await assert.rejects(c.query("EXECUTE seed USING @v"), {errno:1243});
      assert.deepEqual(await server.query("SELECT @@gtid_purged AS p"), [{p:origin + ":32"}]);
      assert.deepEqual(await server.query("SELECT * FROM named_data"), []);
    } finally {
      await c.end();
    }
  }, {executable, initSql:"CREATE TABLE named_data(id INT PRIMARY KEY)"});
});

test("sql_log_bin scopes restore writes and checks session administration grants", async () => {
  await withServer(async server => {
    await sessionLogging(q => server.query(q), () => server.connect({user:"log_writer",password:""}));
    const c = await server.connect();
    try {
      await c.query("SET sql_log_bin=0");
      await c.reset();
      assert.deepEqual((await c.query("SELECT @@sql_log_bin AS enabled"))[0], [{enabled:1}]);
    } finally { await c.end(); }
  }, {executable, binlog:true});
});

test("sql_log_bin keeps private rows, DDL and accounts out of later snapshots", async () => {
  await withCluster(async ({primary, replicas:[replica]}) => {
    await primary.query("CREATE TABLE visible(id INT PRIMARY KEY)");
    const before = await primary.query("SHOW BINARY LOG STATUS");
    await primary.query("SET sql_log_bin=0");
    await primary.query("CREATE USER 'private_user'@'%'");
    await primary.query("CREATE TABLE private_rows(id INT PRIMARY KEY)");
    await primary.query("INSERT INTO visible VALUES(11)");
    assert.deepEqual(await primary.query("SHOW BINARY LOG STATUS"), before);
    await primary.query("SET sql_log_bin=1");
    await primary.query("INSERT INTO visible VALUES(22)");
    assert.deepEqual(await replica.query("SELECT * FROM visible"), [{id:22}]);
    assert.deepEqual(await replica.query("SELECT User FROM mysql.user WHERE User='private_user'"), []);
    await assert.rejects(replica.query("SELECT * FROM private_rows"), {errno:1146});
    await replica.query("SET GLOBAL read_only=OFF");
    await replica.query("SET sql_log_bin=0");
    await replica.query("INSERT INTO visible VALUES(33)");
    await primary.query("INSERT INTO visible VALUES(44)");
    await primary.query("UPDATE visible SET id=45 WHERE id=44");
    assert.deepEqual(await replica.query("SELECT * FROM visible ORDER BY id"), [{id:22},{id:33},{id:45}]);
    assert.deepEqual(await primary.query("SELECT * FROM visible ORDER BY id"), [{id:11},{id:22},{id:45}]);
  }, {executable, binlog:true, binlogAccounts:true});
});

test("sql_log_bin stops snapshot replay if a logged update needs an absent private row", async () => {
  await withCluster(async ({primary, replicas:[replica]}) => {
    await primary.query("CREATE TABLE restore_rows(id INT PRIMARY KEY)");
    await primary.query("SET sql_log_bin=0");
    await primary.query("INSERT INTO restore_rows VALUES(1)");
    await primary.query("SET sql_log_bin=1");
    await primary.query("UPDATE restore_rows SET id=2");
    const [status] = await replica.query("SHOW REPLICA STATUS");
    assert.equal(status.Replica_SQL_Running, "No");
    assert.match(status.Last_SQL_Error, /Missing original row/);
    assert.deepEqual(await replica.query("SELECT * FROM restore_rows"), []);
  }, {executable});
});

test("prepared sql_log_bin retains parameter types within a handle", async () => {
  await withServer(async server => {
    const c = await server.connect();
    try { await preparedLogging(c); } finally { await c.end(); }
  }, {executable});
});

test("GTID waits survive the row lock timeout and distinguish KILL QUERY errors", () =>
  withServer(server => gtidWaits(() => server.connect()), {executable,binlog:true}));

test("check flags survive savepoints, implicit commits and cluster forwarding", async () => {
  await withCluster(async ({primary, replicas:[replica]}) => {
    await primary.query("CREATE TABLE check_rows(id INT PRIMARY KEY, v INT)");
    await primary.query("BEGIN");
    await primary.query("INSERT INTO check_rows VALUES(1,1)");
    await primary.query("SAVEPOINT before_import");
    await primary.query("SET foreign_key_checks=0");
    await primary.query("UPDATE check_rows SET v=2 WHERE id=1");
    await primary.query("ROLLBACK TO SAVEPOINT before_import");
    await primary.query("INSERT INTO check_rows VALUES(2,2)");
    await primary.query("SET unique_checks=0");
    await primary.query("INSERT INTO check_rows VALUES(3,3)");
    await primary.query("SET foreign_key_checks=1,unique_checks=1");
    await primary.query("CREATE TABLE after_import(id INT PRIMARY KEY)");
    await primary.query("UPDATE check_rows SET v=4 WHERE id=2");
    await primary.query("SET unique_checks=0");
    await primary.query("DELETE FROM check_rows WHERE id=3");
    for (const node of [primary,replica]) {
      const events = await node.query("SHOW BINLOG EVENTS");
      assert.deepEqual(events.filter(e=>e.Event_type.endsWith("_rows")).map(e=>[e.Event_type,e.Info.split("flags: ")[1]]),[
        ["Write_rows","STMT_END_F"],
        ["Write_rows","STMT_END_F NO_FOREIGN_KEY_CHECKS_F"],
        ["Write_rows","STMT_END_F NO_FOREIGN_KEY_CHECKS_F RELAXED_UNIQUE_CHECKS_F"],
        ["Update_rows","STMT_END_F"],
        ["Delete_rows","STMT_END_F RELAXED_UNIQUE_CHECKS_F"],
      ]);
    }
  }, {executable,binlog:true,replicas:1});
});

test("check flags on imported rows do not relax the following transaction", async () => {
  const initSql = "CREATE TABLE parents(id INT PRIMARY KEY); CREATE TABLE children(id INT PRIMARY KEY,pid INT,FOREIGN KEY(pid) REFERENCES parents(id));";
  await withServer(async source => withServer(async target => {
    await source.query("RESET BINARY LOGS AND GTIDS");
    await source.query("SET foreign_key_checks=0");
    await source.query("INSERT INTO children VALUES(1,20)");
    await source.query("SET foreign_key_checks=1");
    await source.query("INSERT INTO parents VALUES(20)");
    await source.query("INSERT INTO children VALUES(2,20)");
    const reader = await source.connect();
    try {
      const packets = await dump(reader);
      const writes = packets.filter(p=>p[5]===30);
      assert.deepEqual(writes.map(p=>p.readUInt16LE(26)),[3,1,1]);
      const file = () => Buffer.concat([Buffer.from("fe62696e","hex"), ...packets.slice(1,-1).map(p=>p.subarray(1))]);
      const bytes = file();
      // A divergent checked row must fail, even after a preceding unchecked row.
      const last = writes.at(-1);
      last.writeInt32LE(21,last.length-8);
      last.writeUInt32LE(zlib.crc32(last.subarray(1,-4)),last.length-4);
      await assert.rejects(target.applyBinlog(file()),{errno:1452});
      assert.deepEqual(await target.query("SELECT * FROM children"),[]);
      assert.deepEqual(await target.applyBinlog(bytes),{transactions:3,changes:3});
      assert.deepEqual(await target.query("SELECT * FROM children ORDER BY id"),[{id:1,pid:20},{id:2,pid:20}]);
    } finally { await reader.end(); }
  },{executable,initSql}),{executable,initSql,binlog:true});
});

test("ordered row images keep repeated writes, omit cascades and discard statement failures", async () => {
  const initSql = `
    CREATE TABLE z_owner(id INT PRIMARY KEY);
    CREATE TABLE a_item(id INT PRIMARY KEY, owner_id INT,
      FOREIGN KEY(owner_id) REFERENCES z_owner(id) ON UPDATE CASCADE ON DELETE CASCADE);
  `;
  const options = { executable, initSql, binlog:true };
  await withServer(async source => withServer(async target => {
    await source.query("RESET BINARY LOGS AND GTIDS");
    await source.query("BEGIN");
    await source.query("INSERT INTO z_owner VALUES(1)");
    await source.query("INSERT INTO a_item VALUES(10,1)");
    await source.query("UPDATE z_owner SET id=2");
    await source.query("UPDATE z_owner SET id=id");
    await source.query("SAVEPOINT saved");
    await source.query("DELETE FROM z_owner");
    await source.query("ROLLBACK TO saved");
    await assert.rejects(source.query("INSERT INTO a_item VALUES(11,2),(12,8)"), {errno:1452});
    await source.query("SET unique_checks=0");
    await source.query("UPDATE z_owner SET id=3");
    await source.query("SET unique_checks=1");
    await source.query("UPDATE a_item SET id=20 WHERE owner_id=3");
    await source.query("COMMIT");
    const select = "SELECT * FROM a_item";
    const result = await target.pullBinlog(await source.connect(),{gtidSet:""});
    assert.equal(result.changes,5);
    assert.deepEqual(await target.query(select),[{id:20,owner_id:3}]);
    for (const node of [source,target]) {
      const events = await node.query("SHOW BINLOG EVENTS");
      const rows = events.filter(e=>e.Event_type.endsWith("_rows"));
      assert.deepEqual(rows.map(e=>e.Event_type),["Write_rows","Write_rows","Update_rows","Update_rows","Update_rows"]);
      assert.deepEqual(rows.map(e=>e.Info.includes("RELAXED_UNIQUE_CHECKS_F")),[false,false,false,true,false]);
    }
    await source.query("DELETE FROM z_owner");
    const last = await target.pullBinlog(await source.connect(),result.cursor);
    assert.equal(last.changes,1);
    assert.deepEqual(await target.query(select),[]);
  },options),options);
});

test("replay preserves writes with no net change and repeated upserts inside one statement", async () => {
  const options = { executable, initSql:"CREATE TABLE history(id INT PRIMARY KEY,n INT)", binlog:true };
  await withServer(async source => withServer(async target => {
    await source.query("RESET BINARY LOGS AND GTIDS");
    await source.query("BEGIN");
    await source.query("INSERT INTO history VALUES(1,1),(1,2),(1,3) ON DUPLICATE KEY UPDATE n=n+1");
    await source.query("DELETE FROM history");
    await source.query("COMMIT");
    const batch = await target.pullBinlog(await source.connect(),{gtidSet:""});
    assert.equal(batch.changes,4);
    assert.deepEqual(await target.query("SELECT * FROM history"),[]);
  },options),options);
});

test("an empty GTID after failback cannot repeat a previous writer's journal", async () => {
  await withCluster(async cluster => {
    const first = cluster.primary;
    await first.query("CREATE TABLE promoted_log(id INT PRIMARY KEY)");
    await first.query("INSERT INTO promoted_log VALUES(1)");
    await cluster.promote(0);
    await cluster.primary.query("INSERT INTO promoted_log VALUES(2)");
    await cluster.promote(0);
    assert.equal(cluster.primary,first);
    await first.query(assign(17));
    await first.query("BEGIN");
    await first.query("COMMIT");
    await first.query("SET GTID_NEXT=AUTOMATIC");
    for(const node of cluster.nodes) {
      const events = await node.query("SHOW BINLOG EVENTS");
      assert.equal(events.filter(e=>e.Event_type==="Write_rows").length,2);
    }
  }, {executable,binlog:true,replicas:1});
});

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version+" cascade images match the foreign key implementation", async () => {
    const initSql = `
      CREATE TABLE master_rows(id INT PRIMARY KEY);
      CREATE TABLE detail_rows(id INT PRIMARY KEY,pid INT,
        FOREIGN KEY(pid) REFERENCES master_rows(id) ON UPDATE CASCADE ON DELETE SET NULL);
      INSERT INTO master_rows VALUES(1);
      INSERT INTO detail_rows VALUES(2,1);`;
    const options = {executable,version,initSql,binlog:true};
    await withServer(async source => withServer(async target => {
      await source.query("RESET BINARY LOGS AND GTIDS");
      await source.query("BEGIN");
      await source.query("UPDATE master_rows SET id=3");
      await source.query("SET unique_checks=0");
      await source.query("DELETE FROM master_rows");
      await source.query("SET unique_checks=1");
      await source.query("COMMIT");
      const c=await source.connect();
      try {
        const packets=await dump(c);
        const events=packets.filter(p=>p[5]===31||p[5]===32);
        assert.deepEqual(events.map(p=>[p[5],p.readUInt16LE(26)]),version==="8.4"
          ? [[31,1],[32,5]] : [[31,18],[31,17],[31,22],[32,21]]);
        const bytes=Buffer.concat([Buffer.from("fe62696e","hex"),...packets.slice(1,-1).map(p=>p.subarray(1))]);
        assert.deepEqual(await target.applyBinlog(bytes),{transactions:1,changes:events.length});
        assert.deepEqual(await target.query("SELECT * FROM detail_rows"),[{id:2,pid:null}]);
      } finally {await c.end();}
    },options),options);
  });
}

test("trigger DDL retains its explicit definer and evaluates the definer's default roles", async () => {
  await withServer(async server => {
    const admin = await server.connect();
    try {
      for (const sql of [
        "CREATE TABLE source_data(v INT)",
        "CREATE TABLE audit_data(v INT PRIMARY KEY)",
        "CREATE USER 'app_owner'@'localhost'",
        "CREATE ROLE 'audit_writer'",
        "GRANT TRIGGER, SELECT ON ddl_test.source_data TO 'app_owner'@'localhost'",
        "GRANT INSERT ON ddl_test.audit_data TO 'audit_writer'",
        "GRANT 'audit_writer' TO 'app_owner'@'localhost'",
      ]) await admin.query(sql);
      const trigger = "CREATE DEFINER='app_owner'@'localhost' TRIGGER log_data AFTER INSERT ON source_data FOR EACH ROW INSERT INTO audit_data VALUES(NEW.v)";
      await admin.query(trigger);
      const [events] = await admin.query("SHOW BINLOG EVENTS");
      const ddl = events.find(e => e.Event_type === "Query" && e.Info.includes("TRIGGER log_data"));
      assert.equal(ddl?.Info, "use `ddl_test`; " + trigger);
      const write = "INSERT INTO source_data VALUES(1)";
      await assert.rejects(admin.query(write), {errno:1142});
      await admin.query("SET DEFAULT ROLE 'audit_writer' TO 'app_owner'@'localhost'");
      await admin.query(write);
      await assert.rejects(admin.query(write), {errno:1062});
      assert.deepEqual((await admin.query("SELECT CURRENT_USER() AS actor"))[0], [{actor:"root@localhost"}]);
      await admin.query("SET DEFAULT ROLE NONE TO 'app_owner'@'localhost'");
      await assert.rejects(admin.query("INSERT INTO source_data VALUES(2)"), {errno:1142});
      for (const table of ["source_data", "audit_data"]) {
        assert.deepEqual((await admin.query("SELECT v FROM " + table))[0], [{v:1}]);
      }
    } finally { await admin.end(); }
  }, {executable, binlog:true, binlogAccounts:true});
});

test("compound trigger bodies remain one command and failed rows export no writes", async () => {
  await withServer(async server => {
    const db = await server.connect({multipleStatements:true});
    try {
      const [results] = await db.query(`
        CREATE TABLE main_rows(v INT);
        CREATE TABLE recorded(v INT PRIMARY KEY);
        CREATE TRIGGER check_v BEFORE INSERT ON main_rows FOR EACH ROW BEGIN
          DECLARE rejected CONDITION FOR SQLSTATE '45017';
          IF NEW.v=-2 THEN SIGNAL rejected SET MESSAGE_TEXT='invalid; named',MYSQL_ERRNO=30017; END IF;
          IF NEW.v < 0 THEN SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='invalid; value'; END IF;
          SET NEW.v=NEW.v+1;
        END;
        CREATE DEFINER='root'@'localhost' TRIGGER record_v AFTER INSERT ON main_rows FOR EACH ROW BEGIN
          DECLARE n INT DEFAULT 0;
          twice: LOOP
            BEGIN
              DECLARE n INT DEFAULT NEW.v+n;
              INSERT INTO recorded VALUES(n);
            END;
            SET n=n+10;
            IF n>=20 THEN LEAVE twice; END IF;
          END LOOP twice;
        END;
        INSERT INTO main_rows VALUES(1);
        SELECT v FROM recorded ORDER BY v
      `);
      assert.equal(results.length, 6);
      assert.deepEqual(results[5], [{v:2},{v:12}]);
      const [events] = await db.query("SHOW BINLOG EVENTS");
      await assert.rejects(db.query("INSERT INTO main_rows VALUES(3),(-1)"),
        {errno:1644,sqlState:"45000",sqlMessage:"invalid; value"});
      await assert.rejects(db.query("INSERT INTO main_rows VALUES(3),(-2)"),
        {errno:30017,sqlState:"45017",sqlMessage:"invalid; named"});
      await assert.rejects(db.query("INSERT INTO main_rows VALUES(3),(13)"), {errno:1062});
      assert.deepEqual((await db.query("SHOW BINLOG EVENTS"))[0], events);
      assert.deepEqual((await db.query("SELECT v FROM main_rows"))[0], [{v:2}]);
      assert.deepEqual((await db.query("SELECT v FROM recorded ORDER BY v"))[0], results[5]);
    } finally { await db.end(); }
  }, {executable,binlog:true});
});

test("CALL returns each SELECT and the final status before the next command", async () => {
  await withServer(async server => {
    const db = await server.connect({ multipleStatements: true });
    try {
      const results = await procedureResults(db, flags => server.connect({ flags }));
      assert.deepEqual(results[0], [
        { rows: [{ v: 1 }], fields: ["v"] },
        { rows: [], fields: ["v"] },
        { affected: 0, more: false },
      ]);
      assert.deepEqual(results[1][0].rows, [{ v: 2 }]);
      assert.deepEqual(results[2][1], { affected: 1, more: false });
      assert.deepEqual(results[3][1], { affected: 1, more: true });
      assert.equal(results[3][2].rows.length, 4);
      assert.deepEqual(results[4][0].rows, [{v:7}]);
      assert.deepEqual(results[4][1].rows, [{v:7},{v:1644}]);
      assert.deepEqual(results[5][0].rows, [{v:8}]);
      assert.deepEqual(results[5][1].rows, [{v:8},{v:1644},{v:1644}]);
    } finally {
      await db.end();
    }
  }, { executable });
});

test("CALL checks unexecuted SELECT branches but permits SELECT INTO without MULTI_RESULTS", async () => {
  await withServer(async server => {
    const db = await server.connect({ flags: "-MULTI_RESULTS" });
    try {
      await db.query("CREATE TABLE sink(v INT)");
      await db.query("INSERT INTO sink VALUES(1)");
      await db.query(`CREATE PROCEDURE maybe_emit(n INT) BEGIN
        INSERT INTO sink VALUES(n);
        IF n>0 THEN SELECT v FROM sink; END IF;
      END`);
      await assert.rejects(db.query("CALL maybe_emit(0)"), { errno: 1312, sqlState: "0A000" });
      await db.query(`CREATE PROCEDURE copy_value() BEGIN
        DECLARE x INT;
        SELECT v INTO x FROM sink;
        INSERT INTO sink VALUES(x);
      END`);
      await db.execute("CALL copy_value()");
      assert.deepEqual((await db.query("SELECT v FROM sink"))[0], [{ v: 1 }, { v: 1 }]);
    } finally {
      await db.end();
    }
  }, { executable });
});

test("prepared OUT and INOUT packets preserve parameter order and negotiated capabilities", async () => {
  await withServer(async server => {
    const db = await server.connect();
    try {
      const [all, mixed, variables, rows] = await procedureOutputs(db, flags => server.connect({ flags }));
      assert.deepEqual(all.slice(4), [
        "fe00000a10", "0010040000000600000000000000", "fe00000200", "00000002000000",
      ]);
      assert.equal(mixed[3], "00000700000000000000");
      assert.deepEqual(variables, ["00000002000000"]);
      assert.deepEqual(rows, [{ doubled: 6, missing: null }]);
    } finally {
      await db.end();
    }
  }, { executable });
});

test("a failing CALL preserves prior rows, results and GTID boundaries", async () => {
  await withServer(server => procedureFailures(() => server.connect({ multipleStatements: true })),
    { executable, binlog: true });
});

test("routine integer bounds, function fields and prepared outputs", async () => {
  await withServer(async server => {
    const db = await server.connect(integerOptions);
    try {
      const results = await routineIntegers(db);
      assert.deepEqual(results.at(-1), [{ v: 255 }]);
    } finally {
      await db.end();
    }
  }, { executable });
});

test("text routine SQL modes, Unicode lengths and output metadata", async () => {
  await withServer(async server => {
    const results = await routineStrings(server.connect({flags:"PS_MULTI_RESULTS"}));
    assert.deepEqual(results[0].map(r => r.SQL_MODE), ["","STRICT_TRANS_TABLES","","STRICT_TRANS_TABLES"]);
    assert.deepEqual(results[2], [{saved:"🐱é"}]);
    assert.deepEqual(results[3], [1265,"01000"]);
    assert.deepEqual(results[5], [1406,"22001"]);
    assert.equal(results.at(-1)[4], "000006f09f90b1c3a9026f6b");
  }, { executable });
});

test("decimal routine arguments round independently and preserve output scale", async () => {
  await withServer(async server => {
    const results = await routineDecimals(server.connect({ flags: "PS_MULTI_RESULTS" }));
    assert.deepEqual(results[1], [{ v: "12.00" }]);
    assert.deepEqual(results[12], [2, undefined, [["Note",1265],["Note",1265]]]);
    assert.deepEqual(results[13], [{ v: "1.24" }]);
    assert.equal(results.at(-1)[5], "000004322e3030022d3105332e313235");
  }, { executable });
});

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(`${version} routine time zones, YEAR conversion and compact temporal output`, async () => {
    await withServer(async server => {
      const results = await routineDates(server.connect(dateOptions));
      const [width, charset] = version === "8.4" ? [40,224] : [10,63];
      assert.deepEqual(results[0][1], [["v",10,width,charset,128,0]]);
      assert.deepEqual(results[1][1], results[0][1]);
      assert.deepEqual(results[20][0], [{ v: 0 }]);
      assert.deepEqual(results[21][0], [{ v: 2000 }]);
      assert.equal(results.at(-7)[7], "000004e807021d0c010100000003160b60e4010004e80703010be907020204050660e40100e907");
      assert.deepEqual(results.at(-4), [{ ts: "2025-02-01 22:35:06.124", dt: "2025-02-02 04:05:06.124" }]);
      assert.deepEqual(results.at(-1), [{ v: "2025-02-02 04:05:06.124" }]);
    }, { executable, version });
  });
}

test("EVENT controls schema visibility and event DDL across sessions", async () => {
  await withServer(async server => {
    await server.query("CREATE USER 'evwriter'@'%'");
    await server.query("GRANT SELECT ON ddl_test.* TO 'evwriter'@'%'");
    await server.query("CREATE EVENT present ON SCHEDULE AT '2036-01-01' DO SELECT 1");
    const user = await server.connect({user:"evwriter", password:""});
    const read = "SELECT EVENT_NAME FROM information_schema.EVENTS WHERE EVENT_SCHEMA='ddl_test'";
    const create = "CREATE EVENT myevent ON SCHEDULE AT '2036-01-01' DO SELECT 1";
    try {
      assert.deepEqual((await user.query(read))[0], []);
      for (const q of ["SHOW EVENTS", "SHOW CREATE EVENT present", create]) {
        await assert.rejects(user.query(q), {errno:1044,sqlState:"42000"});
      }
      await server.query("GRANT EVENT ON ddl_test.* TO 'evwriter'@'%'");
      await user.query("USE ddl_test");
      assert.deepEqual((await user.query(read))[0], [{EVENT_NAME:"present"}]);
      await user.query(create);
      assert.equal((await user.query("SHOW EVENTS"))[0].length, 2);
      await user.query("DROP EVENT myevent");
      assert.deepEqual((await user.query(read))[0], [{EVENT_NAME:"present"}]);
    } finally {
      await user.end();
    }
  }, { executable });
});

test("scheduler runs between client requests and stops on OFF", async () => {
  await withServer(async server => {
    const c = await server.connect();
    try {
      await c.query("CREATE TABLE idle_runs(n INT)");
      await c.query("SET GLOBAL event_scheduler=ON");
      await c.query("CREATE EVENT timer ON SCHEDULE EVERY 1 SECOND STARTS NOW() + INTERVAL 1 SECOND DO INSERT INTO idle_runs VALUES(1)");
      await new Promise(resolve => setTimeout(resolve, 3250));
      await c.query("SET GLOBAL event_scheduler=OFF");
      const count = async () => (await c.query("SELECT COUNT(*) AS n FROM idle_runs"))[0][0].n;
      const before = await count();
      assert.ok(Number(before) >= 2, `only ${before} invocations during idle interval`);
      await new Promise(resolve => setTimeout(resolve, 1150));
      assert.equal(await count(), before);
    } finally {
      await c.end();
    }
  }, { executable });
});

test("event writes enter the binary log and reach a replica once", async () => {
  await withCluster(async ({primary, replicas:[replica]}) => {
    await primary.query("CREATE TABLE timed_log(id INT PRIMARY KEY)");
    await primary.query("CREATE EVENT timed ON SCHEDULE AT CURRENT_TIMESTAMP + INTERVAL 1 SECOND DO INSERT INTO timed_log VALUES(42)");
    await replica.query("SET GLOBAL event_scheduler=ON");
    await primary.query("SET GLOBAL event_scheduler=ON");
    const deadline=Date.now()+8000;
    while (Date.now()<deadline && !(await replica.query("SELECT * FROM timed_log")).length) {
      await new Promise(resolve => setTimeout(resolve,100));
    }
    for (const node of [primary,replica]) {
      assert.deepEqual(await node.query("SELECT * FROM timed_log"),[{id:42}]);
      const events=await node.query("SHOW BINLOG EVENTS");
      assert.equal(events.filter(e=>e.Event_type==="Write_rows").length,1);
      assert.ok(events.some(e=>e.Event_type==="Query" && e.Info.includes("EVENT timed")));
    }
  }, {executable,binlog:true,replicas:1});
});

test("compound event and scheduled CALL retain each commit before a failure", async () => {
  await withCluster(async ({primary,replicas:[replica]}) => {
    const c=await primary.connect({multipleStatements:true});
    try {
      await c.query(`CREATE TABLE event_history(id INT PRIMARY KEY);
        CREATE PROCEDURE record_job() BEGIN
          INSERT INTO event_history VALUES(20);
          INSERT INTO event_history VALUES(21);
          SIGNAL SQLSTATE '45002';
        END;
        CREATE EVENT event_batch ON SCHEDULE AT CURRENT_TIMESTAMP + INTERVAL 1 SECOND
          ON COMPLETION PRESERVE DO BEGIN
            DECLARE n INT DEFAULT 10;
            WHILE n<12 DO INSERT INTO event_history VALUES(n); SET n=n+1; END WHILE;
            SIGNAL SQLSTATE '45003';
            INSERT INTO event_history VALUES(12);
          END;
        CREATE EVENT call_job ON SCHEDULE AT CURRENT_TIMESTAMP + INTERVAL 1 SECOND
          ON COMPLETION PRESERVE DO CALL record_job();
        SET GLOBAL event_scheduler=ON`);
      const read="SELECT id FROM event_history ORDER BY id";
      const until=Date.now()+8000;
      while(Date.now()<until && (await replica.query(read)).length<4) {
        await new Promise(resolve=>setTimeout(resolve,100));
      }
      for(const node of [primary,replica]){
        assert.deepEqual(await node.query(read),[{id:10},{id:11},{id:20},{id:21}]);
        const entries=await node.query("SHOW BINLOG EVENTS");
        assert.equal(entries.filter(e=>e.Event_type==="Write_rows").length,4);
        assert.equal(entries.filter(e=>e.Event_type==="Xid").length,4);
        assert.ok(entries.some(e=>e.Event_type==="Query" && e.Info.includes("EVENT event_batch") && e.Info.includes("END WHILE;")));
      }
    } finally {
      await c.end();
    }
  },{executable,binlog:true,replicas:1});
});

test("event definer can catch a denied DELETE without inheriting creator rights", async () => {
  await withServer(async server => {
    const c = await server.connect();
    try {
      await c.query("CREATE TABLE event_access(id INT PRIMARY KEY)");
      await c.query("CREATE USER 'writer'@'%'");
      await c.query("GRANT EVENT ON ddl_test.* TO 'writer'@'%'");
      await c.query("GRANT INSERT ON ddl_test.event_access TO 'writer'@'%'");
      await c.query(`CREATE DEFINER='writer'@'%' EVENT guarded
        ON SCHEDULE AT CURRENT_TIMESTAMP + INTERVAL 1 SECOND ON COMPLETION PRESERVE DO BEGIN
          DECLARE CONTINUE HANDLER FOR 1142 INSERT INTO event_access VALUES(1142);
          INSERT INTO event_access VALUES(1);
          DELETE FROM event_access;
          INSERT INTO event_access VALUES(2);
        END`);
      await c.query("SET GLOBAL event_scheduler=ON");
      const rows = async () => (await c.query("SELECT id FROM event_access ORDER BY id"))[0];
      const until = Date.now()+8000;
      while(Date.now()<until && !(await rows()).length) {
        await new Promise(resolve=>setTimeout(resolve,100));
      }
      assert.deepEqual(await rows(),[{id:1},{id:2},{id:1142}]);
    } finally {
      await c.end();
    }
  },{executable});
});

test("dataDir binary logs resume across process rotation, purge and reset", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const { mkdtemp, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(), "mylitedb-logs-"));
  const initSql = "CREATE TABLE inbox(id INT PRIMARY KEY)";
  const options = {executable, binlog:true, dataDir, initSql};
  let file, gtid, events, uuid;
  const names = async s => (await s.query("SHOW BINARY LOGS")).map(r=>r.Log_name);
  try {
    await withServer(async source => {
      await source.query("INSERT INTO inbox VALUES(1)");
      const [status] = await source.query("SHOW BINARY LOG STATUS");
      uuid = (await source.query("SELECT @@server_uuid AS id"))[0].id;
      file = {file:status.File, position:Number(status.Position), uuid};
      gtid = {gtidSet:status.Executed_Gtid_Set,uuid};
      await source.query("SET GTID_NEXT='AUTOMATIC:blue'");
      await source.query("INSERT INTO inbox VALUES(2)");
      await source.query("FLUSH BINARY LOGS");
      await source.query("INSERT INTO inbox VALUES(3)");
      events = await source.query("SHOW BINLOG EVENTS IN 'binlog.000001'");
    }, options);
    await withServer(async source => {
      assert.deepEqual(await names(source),["binlog.000001","binlog.000002","binlog.000003"]);
      assert.deepEqual(await source.query("SHOW BINLOG EVENTS IN 'binlog.000001'"),events);
      await source.query("INSERT INTO inbox VALUES(4)");
      const tagged = {gtidSet:uuid+":1:blue:1",uuid};
      for (const cursor of [file,gtid,tagged]) {
        await withServer(async target => {
          await target.query("INSERT INTO inbox VALUES(1)");
          if (cursor===tagged) await target.query("INSERT INTO inbox VALUES(2)");
          const batch = await target.pullBinlog(await source.connect(),cursor);
          assert.equal(batch.transactions,cursor===tagged ? 2 : 3);
          assert.deepEqual(await target.query("SELECT * FROM inbox ORDER BY id"),[1,2,3,4].map(id=>({id})));
          const empty = await target.pullBinlog(await source.connect(),batch.cursor);
          assert.equal(empty.transactions,0);
        }, {executable,initSql});
      }
      await source.query("PURGE BINARY LOGS TO 'binlog.000003'");
    }, options);
    await withServer(async source => {
      assert.deepEqual(await names(source),["binlog.000003","binlog.000004"]);
      assert.equal((await source.query("SELECT @@global.gtid_purged AS p"))[0].p,uuid+":1:blue:1-2");
      await withServer(async target => {
        for(const cursor of [file,gtid]) await assert.rejects(target.pullBinlog(await source.connect(),cursor),{errno:1236});
      },{executable,initSql});
      await source.query("RESET BINARY LOGS AND GTIDS TO 7");
    },options);
    await withServer(async source => {
      assert.deepEqual(await names(source),["binlog.000007","binlog.000008"]);
    },options);
  } finally { await rm(dataDir,{recursive:true,force:true}); }
});

test("disabled capture cannot revive a stale file when GTIDs are reused", async () => {
  const { mkdtemp, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(), "mylitedb-gap-"));
  const options = {executable, dataDir, initSql:"CREATE TABLE items(id INT PRIMARY KEY)",binlog:true};
  try {
    await withServer(source=>source.query("INSERT INTO items VALUES(1)"),options);
    await withServer(async source=>{
      await source.query("RESET BINARY LOGS AND GTIDS");
      await source.query("INSERT INTO items VALUES(2)");
    },{...options,binlog:false});
    await withServer(async source=>{
      const files=await source.query("SHOW BINARY LOGS");
      assert.deepEqual(files.map(f=>f.Log_name),["binlog.000002"]);
      const [state]=await source.query("SELECT @@global.gtid_executed AS ids, @@global.gtid_purged AS purged");
      assert.equal(state.purged,state.ids);
      assert.deepEqual(await source.query("SELECT * FROM items ORDER BY id"),[{id:1},{id:2}]);
    },options);
  } finally { await rm(dataDir,{recursive:true,force:true}); }
});

test("dataDir log capture discards failed drafts and retains implicit commits exactly once", async t => {
  const { mkdtemp, rename, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const parent = await mkdtemp(join(tmpdir(), "mylitedb-atomic-"));
  const dataDir = await mkdtemp(join(parent,"data-"));
  const options = {executable, dataDir, binlog:true,initSql:"CREATE TABLE payments(id INT PRIMARY KEY)"};
  const events = async server => (await server.query("SHOW BINLOG EVENTS IN 'binlog.000001'"))
    .filter(row=>row.Event_type!=="Rotate");
  let committed;
  try {
    await withServer(async server => {
      const [start] = await server.query("SHOW BINARY LOG STATUS");
      const before = await events(server);
      if (process.platform !== "win32") {
        const away = join(parent,"away");
        await rename(dataDir,away);
        try {
          await assert.rejects(server.query("INSERT INTO payments VALUES(1)"),/Failed to save/);
          await assert.rejects(server.query("FLUSH BINARY LOGS"),/Failed to save/);
          await server.query("SET GTID_NEXT='aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa:27'");
          await server.query("BEGIN");
          await assert.rejects(server.query("COMMIT"),/Failed to save/);
          await server.query("SET GTID_NEXT='AUTOMATIC'");
        } finally { await rename(away,dataDir); }
        assert.deepEqual(await events(server),before);
        assert.deepEqual(await server.query("SHOW BINARY LOG STATUS"),[start]);
        assert.deepEqual(await server.query("SELECT * FROM payments"),[]);
      }
      await server.query("BEGIN");
      await server.query("INSERT INTO payments VALUES(2)");
      await server.query("ALTER TABLE payments ADD COLUMN amount INT DEFAULT 9");
      await server.query("INSERT INTO payments VALUES(3,10)");
      committed = await events(server);
      assert.equal(committed.filter(e=>e.Event_type==="Gtid").length,3);
      assert.equal(committed.filter(e=>e.Event_type==="Write_rows").length,2);
      assert.equal(committed.filter(e=>e.Event_type==="Query" && /ALTER TABLE/i.test(e.Info)).length,1);
    },options);
    await withServer(async server => {
      assert.deepEqual(await events(server),committed);
      assert.deepEqual(await server.query("SELECT * FROM payments ORDER BY id"),[{id:2,amount:9},{id:3,amount:10}]);
    },options);
  } finally { await rm(parent,{recursive:true,force:true}); }
});

test("dataDir preserves the implicit transaction before account changes with either export policy", async () => {
  const { mkdtemp, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  for (const binlogAccounts of [false,true]) {
    const dataDir = await mkdtemp(join(tmpdir(),"mylitedb-account-log-"));
    const options = {executable, dataDir, binlog:true, binlogAccounts, initSql:"CREATE TABLE items(id INT PRIMARY KEY)"};
    const verify = async server => {
      const [row] = await server.query("SELECT @@server_uuid AS uuid, @@global.gtid_executed AS ids");
      assert.equal(row.ids,row.uuid+":1-3");
      assert.deepEqual(await server.query("SELECT * FROM items ORDER BY id"),[{id:1},{id:2}]);
      await server.query("SHOW GRANTS FOR 'pending_reader'@'%'");
    };
    try {
      await withServer(async server => {
        await server.query("BEGIN");
        await server.query("INSERT INTO items VALUES(1)");
        await server.query("CREATE ROLE 'pending_reader'");
        await server.query("INSERT INTO items VALUES(2)");
        await verify(server);
      },options);
      await withServer(verify,options);
    } finally { await rm(dataDir,{recursive:true,force:true}); }
  }
});

test("dataDir relay resumes missed tagged GTIDs after source and target restarts", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const {mkdtemp,rm,rename} = await import("node:fs/promises");
  const {tmpdir} = await import("node:os");
  const {join} = await import("node:path");
  const base = await mkdtemp(join(tmpdir(),"mylitedb-relay-"));
  const initSql = "CREATE TABLE relay_rows(id INT PRIMARY KEY)";
  const upstream = {executable,initSql,binlog:true,dataDir:await mkdtemp(join(base,"up-"))};
  const downstream = {...upstream,dataDir:await mkdtemp(join(base,"down-"))};
  const options = {checkpoint:"upstream",preserveGtid:true};
  const pull = async (source,target)=>target.pullBinlog(await source.connect(),{gtidSet:""},options);
  const read = "SELECT id FROM relay_rows ORDER BY id";
  const history = async db=>(await db.query("SELECT @@global.gtid_executed AS ids"))[0].ids;
  let first,last;
  try {
    await withServer(async source=>{
      await source.query("INSERT INTO relay_rows VALUES(1)");
      await withServer(async target=>{
        first = (await pull(source,target)).cursor;
      },downstream);
      await source.query("FLUSH BINARY LOGS");
      await source.query("SET GTID_NEXT='AUTOMATIC:blue'");
      await source.query("INSERT INTO relay_rows VALUES(2)");
      process.kill(source.pid,"SIGKILL");
    },upstream);
    await withServer(async source=>withServer(async target=>{
      assert.deepEqual(await target.getBinlogCheckpoint("upstream"),first);
      assert.deepEqual(await target.query(read),[{id:1}]);
      assert.equal(await history(target),first.gtidSet);
      if(process.platform!=="win32"){
        const away=join(base,"away");
        await rename(downstream.dataDir,away);
        try {await assert.rejects(pull(source,target),/Failed to save/);}
        finally {await rename(away,downstream.dataDir);}
        assert.deepEqual(await target.getBinlogCheckpoint("upstream"),first);
        assert.deepEqual(await target.query(read),[{id:1}]);
        assert.equal(await history(target),first.gtidSet);
      }
      last = (await pull(source,target)).cursor;
      assert.match(last.gtidSet,/:blue:1/);
    },downstream),upstream);
    await withServer(async source=>withServer(async target=>{
      assert.deepEqual(await target.getBinlogCheckpoint("upstream"),last);
      assert.equal((await pull(source,target)).transactions,0);
      assert.equal(await history(target),await history(source));
      assert.deepEqual(await target.query(read),[{id:1},{id:2}]);
      await withServer(async leaf=>{
        assert.equal((await leaf.pullBinlog(await target.connect(),{gtidSet:""})).transactions,2);
        assert.deepEqual(await leaf.query(read),[{id:1},{id:2}]);
      },{executable,initSql});
    },downstream),upstream);
  } finally {await rm(base,{recursive:true,force:true});}
});

test("dataDir saves file checkpoints for empty pulls, DDL and rows without outgoing capture",async t=>{
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const {mkdtemp,rm} = await import("node:fs/promises");
  const {tmpdir} = await import("node:os");
  const {join} = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(),"mylitedb-file-resume-"));
  const options = {checkpoint:"migration",ddlSchema:"ddl_test"};
  const start = {file:"binlog.000001"};
  const reopen = fn=>withServer(fn,{executable,dataDir});
  try {
    await withServer(async source=>{
      const pull = async target=>target.pullBinlog(await source.connect(),start,options);
      let saved;
      await reopen(async target=>{saved=(await pull(target)).cursor;});
      for (const sql of ["CREATE TABLE migrated(id INT PRIMARY KEY)","ALTER TABLE migrated ADD COLUMN n INT DEFAULT 7","INSERT INTO migrated(id) VALUES(3)"]) {
        await source.query(sql);
        await reopen(async target=>{
          assert.deepEqual(await target.getBinlogCheckpoint("migration"),saved);
          const batch=await pull(target);
          assert.equal(batch.transactions,1);
          saved=batch.cursor;
        });
      }
      await reopen(async target=>{
        assert.deepEqual(await target.getBinlogCheckpoint("migration"),saved);
        assert.deepEqual(await target.query("SELECT * FROM migrated"),[{id:3,n:7}]);
        assert.equal((await pull(target)).transactions,0);
        await target.query("RESET BINARY LOGS AND GTIDS");
      });
      await source.query("INSERT INTO migrated VALUES(4,8)");
      await reopen(async target=>{
        assert.deepEqual(await target.getBinlogCheckpoint("migration"),saved);
        for await (const batch of target.followBinlog(()=>source.connect(),start,{...options,signal:AbortSignal.timeout(5000)})) {
          assert.equal(batch.changes,1);
          saved=batch.cursor;
          break;
        }
        assert.deepEqual(await target.query("SELECT * FROM migrated ORDER BY id"),[{id:3,n:7},{id:4,n:8}]);
      });
      await reopen(async target=>assert.deepEqual(await target.getBinlogCheckpoint("migration"),saved));
    },{executable,binlog:true});
  } finally {await rm(dataDir,{recursive:true,force:true});}
});

test("followBinlog resumes a durable source after a refused connection without duplicate writes",async t=>{
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const {default:mysql}=await import("mysql2/promise");
  const {mkdtemp,rm}=await import("node:fs/promises");
  const {tmpdir}=await import("node:os");
  const {join}=await import("node:path");
  const dataDir=await mkdtemp(join(tmpdir(),"mylitedb-reconnect-"));
  const initSql="CREATE TABLE retry_rows(id INT PRIMARY KEY)";
  const options={executable,binlog:true,initSql,dataDir};
  try {
    await withServer(async target=>{
      let address,refused=0;
      const connect=async()=>{
        try {return await mysql.createConnection(address);}
        catch(error) {
          if(error.code==="ECONNREFUSED") refused++;
          throw error;
        }
      };
      const stream=target.followBinlog(connect,{gtidSet:""},{
        checkpoint:"retry",preserveGtid:true,intervalMs:25,sourceRetries:100,
        signal:AbortSignal.timeout(8000)
      });
      await withServer(async source=>{
        address=source.connectionOptions;
        await source.query("INSERT INTO retry_rows VALUES(1)");
        assert.equal((await stream.next()).value.changes,1);
      },options);
      const next=stream.next();
      const until=Date.now()+1500;
      while(!refused && Date.now()<until) await new Promise(resolve=>setTimeout(resolve,10));
      assert.ok(refused>0);
      await withServer(async source=>{
        address=source.connectionOptions;
        await source.query("INSERT INTO retry_rows VALUES(2)");
        const {value}=await next;
        assert.equal(value.changes,1);
        assert.deepEqual(await target.getBinlogCheckpoint("retry"),value.cursor);
        assert.deepEqual(await target.query("SELECT * FROM retry_rows ORDER BY id"),[{id:1},{id:2}]);
        await stream.return();
      },options);
    },{executable,initSql});
  } finally {await rm(dataDir,{recursive:true,force:true});}
});

test("followBinlog bounds source retries, honors cancellation and stops on permanent failures",async()=>{
  const {followBinlog}=await import("./binlog-import.mjs");
  const start={gtidSet:""};
  let attempts=0;
  const failure=code=>Object.assign(new Error(code),{code});
  const offline=async()=>{attempts++;throw failure("ECONNREFUSED");};
  await assert.rejects(followBinlog({},offline,start,{sourceRetries:-1}).next(),/invalid source retry/);
  assert.equal(attempts,0);
  await assert.rejects(followBinlog({},offline,start).next(),{code:"ECONNREFUSED"});
  assert.equal(attempts,1);
  attempts=0;
  const opts={sourceRetries:2,intervalMs:1};
  await assert.rejects(followBinlog({},offline,start,opts).next(),{code:"ECONNREFUSED"});
  assert.equal(attempts,3);
  attempts=0;
  const denied=async()=>{attempts++;throw failure("ER_ACCESS_DENIED_ERROR");};
  await assert.rejects(followBinlog({},denied,start,opts).next(),{code:"ER_ACCESS_DENIED_ERROR"});
  assert.equal(attempts,1);
  attempts=0;
  const controller=new AbortController();
  const pending=followBinlog({},offline,start,{...opts,signal:controller.signal,intervalMs:30000}).next();
  setTimeout(()=>controller.abort(),10);
  assert.equal((await pending).done,true);
  assert.equal(attempts,1);
});

test("followBinlog pins the first UUID on interrupted downloads and never retries target failures",async t=>{
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const {followBinlog}=await import("./binlog-import.mjs");
  let attempts=0,closed=0;
  const interrupted=async()=>{
    const uuid=++attempts===1?"first":"second";
    return {
      async query(sql){
        if(typeof sql==="object") return [[{uuid}]];
        throw Object.assign(new Error("source lost"),{code:"ECONNRESET"});
      },
      destroy(){closed++;}
    };
  };
  const opts={sourceRetries:3,intervalMs:1};
  await assert.rejects(followBinlog({},interrupted,{gtidSet:""},opts).next(),/source UUID mismatch/);
  assert.equal(attempts,2);
  assert.equal(closed,2);
  await withServer(async source=>{
    attempts=0;
    const connect=()=>{attempts++;return source.connect();};
    const target={async connect(){throw Object.assign(new Error("target lost"),{code:"ECONNRESET"});}};
    await assert.rejects(followBinlog(target,connect,{gtidSet:""},opts).next(),/target lost/);
    assert.equal(attempts,1);
  },{executable,binlog:true});
});

test("followBinlog resets the retry allowance after each successful poll",async t=>{
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const initSql="CREATE TABLE restart_poll(id INT PRIMARY KEY)";
  await withServer(async source=>withServer(async target=>{
    let attempts=0;
    const connect=async()=>{
      attempts++;
      try {return await source.connect();}
      catch(error) {
        assert.equal(error.code,"MYLITEDB_NODE_OFFLINE");
        await source.restart();
        throw error;
      }
    };
    const stream=target.followBinlog(connect,{gtidSet:""},{intervalMs:5,sourceRetries:1});
    try {
      for (const id of [1,2]) {
        await source.query("INSERT INTO restart_poll VALUES(?)",[id]);
        await source.crash();
        assert.equal((await stream.next()).value.changes,1);
        assert.equal(attempts,id*2);
      }
      assert.deepEqual(await target.query("SELECT id FROM restart_poll ORDER BY id"),[{id:1},{id:2}]);
    } finally {await stream.return();}
  },{executable,initSql}),{executable,initSql,binlog:true});
});

test("account events emit one atomic rename and omit rejected pairs", () =>
  withServer(async server => {
    const admin = await server.connect();
    try {
      await admin.query("CREATE USER 'move_a'@'localhost', 'move_b'@'localhost'");
      const before = await dump(admin);
      await assert.rejects(admin.query(
        "RENAME USER 'move_a'@'localhost' TO 'move_c'@'localhost', 'move_b'@'localhost' TO 'move_c'@'localhost'"
      ), { errno: 1396 });
      assert.deepEqual(await dump(admin), before);
      await admin.query(
        "RENAME USER 'move_a'@'localhost' TO 'move_c'@'localhost', 'move_b'@'localhost' TO 'move_a'@'localhost'"
      );
      const log = Buffer.concat(await dump(admin)).toString("latin1");
      assert.equal(log.split("RENAME USER").length - 1, 1);
      assert.ok(log.includes("RENAME USER `move_a`@`localhost` TO `move_c`@`localhost`, `move_b`@`localhost` TO `move_a`@`localhost`"));
    } finally {
      await admin.end();
    }
  }, { executable, binlog: true, binlogAccounts: true }));

test("GTID UNTIL stops the applier at transaction boundaries while IO catches up", async () => {
  await withCluster(async ({primary, replicas:[r]}) => {
    await primary.query("CREATE TABLE boundaries (id INT PRIMARY KEY)");
    await r.query("STOP REPLICA SQL_THREAD");
    const [{uuid}] = await primary.query("SELECT @@server_uuid AS uuid");
    for (const id of [1,2,3]) await primary.query("INSERT INTO boundaries VALUES (?)",[id]);
    const rows = () => r.query("SELECT id FROM boundaries ORDER BY id");
    await r.query(`START REPLICA SQL_THREAD UNTIL SQL_BEFORE_GTIDS = '${uuid}:3'`);
    assert.deepEqual(await rows(), [{id:1}]);
    const [status] = await r.query("SHOW REPLICA STATUS");
    assert.equal(status.Replica_SQL_Running, "No");
    assert.equal(status.Replica_IO_Running, "Yes");
    await r.query(`START REPLICA UNTIL SQL_AFTER_GTIDS = '${uuid}:1-3'`);
    assert.deepEqual(await rows(), [{id:1},{id:2}]);
    await r.query(`START REPLICA UNTIL SQL_AFTER_GTIDS = '${uuid}:3'`);
    assert.deepEqual(await rows(), [{id:1},{id:2}]);
    await assert.rejects(r.query("START REPLICA UNTIL SQL_AFTER_GTIDS = 'bad'"), {errno:1772});
    await r.query("START REPLICA SQL_THREAD");
    assert.deepEqual(await rows(), [{id:1},{id:2},{id:3}]);
  }, {replicas:1, executable});
});

test("binlog ENUM ordinals and SET masks survive inserts, updates and deletes", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  const choices = Array.from({length:64}, (_, i) => `'f${i}'`).join(",");
  const initSql = `CREATE TABLE choices(id INT PRIMARY KEY, a ENUM('x','y','can''t'), b SET(${choices}))`;
  await withServer(async source => withServer(async target => {
    await source.query("INSERT INTO choices VALUES(1,'x','f0,f63'),(2,'y',''),(3,NULL,NULL)");
    await source.query("UPDATE choices SET a='can''t' WHERE id=1");
    await source.query("DELETE FROM choices WHERE id=2");
    const batch = await target.pullBinlog(await source.connect(), {gtidSet:""});
    assert.equal(batch.changes,5);
    assert.deepEqual(await target.query("SELECT * FROM choices ORDER BY id"),
      [{id:1,a:"can't",b:"f0,f63"},{id:3,a:null,b:null}]);
  }, {executable,initSql}), {executable,initSql,binlog:true});
});

test("additive schema replay handles grouped columns, choice types and prefix indexes", async t => {
  if (!zlib.crc32) return t.skip("Node lacks crc32");
  await withServer(async source => withServer(async target => {
    let cursor = {file:"binlog.000001"};
    for (const sql of [
      "CREATE TABLE colors(id INT PRIMARY KEY, name VARCHAR(20), shade ENUM('red','blue','can''t'), tags SET('a','b'))",
      "ALTER TABLE colors ADD COLUMN (x INT DEFAULT 5,y INT), ADD UNIQUE INDEX prefix_idx(name(4)) INVISIBLE",
      "INSERT INTO colors VALUES(1,'hello','can''t','a,b',3,4)",
    ]) {
      await source.query(sql);
      const batch = await target.pullBinlog(await source.connect(), cursor, {ddlSchema:"ddl_test"});
      cursor = batch.cursor;
    }
    assert.deepEqual(await target.query("SELECT * FROM colors"), [
      {id:1,name:'hello',shade:"can't",tags:'a,b',x:3,y:4},
    ]);
    await assert.rejects(target.query("INSERT INTO colors(id,name) VALUES(2,'hella')"), {errno:1062});
  }, {executable}), {executable,binlog:true});
});
