import { commandPacket, rawCommand, u32 } from "./command.mjs";
import assert from "node:assert/strict";

export async function procedureResults(db, connect) {
  const results = [];
  let limited;
  async function run(method, sql, args) {
    const [sets, fields] = await db[method](sql, args);
    results.push(sets.map((set, i) => Array.isArray(set)
      ? { rows: set, fields: fields[i].map(field => field.name) }
      : { affected: set.affectedRows, more: Boolean(set.serverStatus & 8) }));
  }
  try {
    await db.query("CREATE TABLE call_sink(v INT)");
    await db.query(`CREATE PROCEDURE emit_rows(n INT) BEGIN
      INSERT INTO call_sink VALUES(n);
      SELECT v FROM call_sink WHERE v=n;
      SELECT v FROM call_sink WHERE v<0;
    END`);
    await db.query(`CREATE PROCEDURE emit_write(n INT) BEGIN
      SELECT v FROM call_sink ORDER BY v;
      INSERT INTO call_sink VALUES(n);
    END`);
    await run("query", "CALL emit_rows(1)");
    await run("execute", "CALL emit_rows(?)", [2]);
    await run("execute", "CALL emit_write(?)", [3]);
    await run("query", "CALL emit_write(4); SELECT v FROM call_sink ORDER BY v");
    limited = await connect("-MULTI_RESULTS,PS_MULTI_RESULTS");
    for (const method of ["query", "execute"]) {
      await assert.rejects(limited[method]("CALL emit_rows(5)"), { errno: 1312, sqlState: "0A000" });
    }
    const [rows] = await limited.query("SELECT v FROM call_sink ORDER BY v");
    assert.deepEqual(rows, [1,2,3,4].map(v => ({v})));
    await db.query(`CREATE PROCEDURE emit_handler(n INT) BEGIN
      DECLARE CONTINUE HANDLER FOR SQLSTATE '45000' BEGIN
        DECLARE err INT;
        GET STACKED DIAGNOSTICS CONDITION 1 err=MYSQL_ERRNO;
        INSERT INTO call_sink VALUES(n);
        SELECT v FROM call_sink WHERE v=n;
        INSERT INTO call_sink VALUES(err);
      END;
      SIGNAL SQLSTATE '45000';
      SELECT v FROM call_sink WHERE v>=n ORDER BY v;
    END`);
    await run("query", "CALL emit_handler(7)");
    await run("execute", "CALL emit_handler(?)", [8]);
    return results;
  } finally {
    await limited?.end();
    await db.query("DROP PROCEDURE IF EXISTS emit_rows");
    await db.query("DROP PROCEDURE IF EXISTS emit_write");
    await db.query("DROP PROCEDURE IF EXISTS emit_handler");
    await db.query("DROP TABLE IF EXISTS call_sink");
  }
}

// mysql2's standard result reader stops at the OUT row EOF. Read through
// the trailing OK so the connection can be reused and both EOFs compared.
export async function procedureOutputs(db, connect) {
  const results = [];
  let client;
  async function call(sql, values) {
    const statement = await client.prepare(sql);
    try {
      const request = commandPacket(23, [
        ...u32(statement.statement.id), 8, ...u32(1), values.length, 0, 1,
        ...values.flatMap(() => [3, 0, 0]), ...values.flatMap(u32),
      ]);
      const packets = await rawCommand(client, request, p => p.length === 7 && p[0] === 0);
      results.push(packets.map(p => p.toString("hex")));
    } finally {
      await statement.close();
    }
  }
  try {
    await db.query(`CREATE PROCEDURE bump(OUT doubled INT, IN n INT, INOUT running BIGINT, OUT missing INT)
      BEGIN SET doubled=n+n; SET running=running+n; END`);
    client = await connect("PS_MULTI_RESULTS");
    await call("CALL bump(?,?,?,?)", [999, 2, 4, 1]);
    await call("CALL bump(@d,?,?,@m)", [3, 4]);
    await call("CALL bump(@d,?,@r,@m)", [3]);
    results.push((await client.query("SELECT @d AS doubled, @m AS missing"))[0]);
    const [status] = await db.execute("CALL bump(?,?,?,?)", [null, 2, 4, null]);
    assert.equal(status.affectedRows, 0);
    return results;
  } finally {
    await client?.end();
    await db.query("DROP PROCEDURE IF EXISTS bump");
  }
}
