import assert from "node:assert/strict";
import { commandPacket, rawCommand, u32 } from "./command.mjs";

export async function routineDecimals(connection) {
  const db = await connection;
  const results = [];
  async function observe(sql, params, expectedError) {
    try {
      const [rows, fields] = params ? await db.execute(sql, params) : await db.query(sql);
      assert.equal(expectedError, undefined, sql);
      const [warnings] = await db.query("SHOW WARNINGS");
      results.push([fields ? rows : rows.warningStatus,
        fields?.map(f => [f.name, f.columnType, f.columnLength, f.decimals, f.flags]),
        warnings.map(w => [w.Level, w.Code])]);
    } catch (error) {
      if (!expectedError) throw error;
      assert.equal(error.errno, expectedError, sql + " " + error.message);
      results.push([error.errno, error.sqlState]);
    }
  }
  try {
    await db.query("SET sql_mode='STRICT_TRANS_TABLES'");
    await db.query(`CREATE PROCEDURE round_price(n DECIMAL(6,3), OUT result DEC(4,2))
      BEGIN DECLARE v NUMERIC(6,3) DEFAULT n; SET result=v; END`);
    await db.query("CREATE FUNCTION price_fn(n DECIMAL(6,3)) RETURNS FIXED(4,2) DETERMINISTIC RETURN n");
    for (const [n, error] of [
      ["12"], ["1.2300"], ["12.345"], ["-12.345"], ["1.2345"], ["-0.004"], ["1e1"],
      ["99.995",1264], ["999.9995",1264], ["abc",1366], ["12foo",1366], [null],
    ]) {
      await observe("CALL round_price(?,@price)", [n], error);
      results.push((await db.query("SELECT @price AS v"))[0]);
      await observe("SELECT price_fn(?) AS v", [n], error);
    }
    await db.query("CREATE FUNCTION keep_exact(n DECIMAL(65,30)) RETURNS DECIMAL(65,30) DETERMINISTIC RETURN n");
    await observe("SELECT keep_exact(12345678901234567890123456789012345.123456789012345678901234567890) AS v");
    for (const [decl, errno] of [["66,2",1426],["4,5",1427],["0,2",1427],["32,31",1425]]) {
      await observe(`CREATE FUNCTION bad_price(n INT) RETURNS DECIMAL(${decl}) DETERMINISTIC RETURN n`, null, errno);
    }
    await db.query("CREATE FUNCTION add_rate(n DECIMAL(12,2)) RETURNS DECIMAL(12,2) DETERMINISTIC RETURN n+0.005");
    await observe("SELECT add_rate(0.10) AS v");
    await db.query("CREATE PROCEDURE positive_price(n DECIMAL(4,2) UNSIGNED, OUT v DECIMAL(4,2)) SET v=n");
    await observe("CALL positive_price(-0.001,@price)", null, 1264);
    await db.query("SET sql_mode=''");
    await db.query("CREATE PROCEDURE clip_price(n DECIMAL(4,2), OUT r DECIMAL(3,1)) SET r=n");
    for (const n of ["99.99","100","-100","abc","12foo"]) {
      await observe("CALL clip_price(?,@price)", [n]);
      results.push((await db.query("SELECT @price AS v"))[0]);
    }
    await db.query(`CREATE PROCEDURE decimal_out(OUT n DECIMAL(5,2), OUT m DECIMAL(3), OUT v DECIMAL(6,3))
      BEGIN SET n=2; SET m=-1; SET v=3.125; END`);
    const st = await db.prepare("CALL decimal_out(?,?,?)");
    try {
      const packets = await rawCommand(db, commandPacket(23, [
        ...u32(st.statement.id), 8, ...u32(1), 3, 7, 1, 6,0,0,6,0,0,6,0,0,
      ]), p => p.length === 7 && p[0] === 0);
      results.push(packets.map(p => p.toString("hex")));
    } finally { await st.close(); }
    return results;
  } finally { await db.end(); }
}
