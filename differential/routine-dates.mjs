import assert from "node:assert/strict";
import { commandPacket, rawCommand, u32 } from "./command.mjs";

export const dateOptions = { dateStrings: true, timezone: "Z", flags: "PS_MULTI_RESULTS" };

export async function routineDates(connection) {
  const db = await connection;
  const results = [];
  const types = ["DATE", "TIME(3)", "DATETIME(3)", "TIMESTAMP(3)", "YEAR"];
  const values = ["2024-02-29", "-27:22:11.1235", "2024-02-29 23:59:59.9995", "2025-02-02 04:05:06.1235", "2025"];
  const invalid = ["2023-02-29", "839:00:00", "2024-02-29 25:00:00", "2038-01-19 08:44:08", "2156"];
  async function observe(sql, args, method = "query", errno) {
    try {
      const [rows, fields] = await db[method](sql, args);
      assert.equal(errno, undefined, sql);
      results.push([rows, fields.map(f => [f.name,f.columnType,f.columnLength,f.characterSet,f.flags,f.decimals])]);
    } catch (error) {
      if (!errno) throw error;
      assert.equal(error.errno, errno, sql + " " + error.message);
      results.push([error.errno,error.sqlState]);
    }
  }
  try {
    await db.query("SET time_zone='+05:30'");
    for (const [i, type] of types.entries()) {
      await db.query(`CREATE FUNCTION temporal_${i}(n ${type}) RETURNS ${type} DETERMINISTIC RETURN n`);
      const sql = `SELECT temporal_${i}(?) AS v`;
      await observe(sql, [values[i]]);
      await observe(sql, [values[i]], "execute");
      await observe(sql, [null], "execute");
      await observe(sql, [invalid[i]], "query", i === 4 ? 1264 : 1292);
    }
    for (const n of [0,"0","0000",69,70,99,1901,2155]) {
      await observe("SELECT temporal_4(?) AS v", [n]);
    }
    await observe("SELECT temporal_0(?) AS v", ["2024-01-01 12:00:00"]);
    results.push((await db.query("SHOW WARNINGS"))[0].map(w => [w.Level,w.Code]));
    await observe("SELECT temporal_1(?) AS v", ["-00:00:00.0001"]);
    await observe("SELECT temporal_1(?) AS v", ["838:59:59.001"], "execute", 1292);
    await observe("SELECT temporal_3(?) AS v", ["2038-01-19 08:44:07.999"], "execute");
    await observe("SELECT temporal_3(?) AS v", ["1970-01-01 05:30:00"], "execute", 1292);
    await observe("CREATE FUNCTION bad_year(n YEAR(2)) RETURNS YEAR DETERMINISTIC RETURN n", [], "query", 1818);
    await observe("CREATE FUNCTION bad_time(n TIME(7)) RETURNS TIME DETERMINISTIC RETURN n", [], "query", 1426);
    await db.query("SET sql_mode='STRICT_TRANS_TABLES,TIME_TRUNCATE_FRACTIONAL'");
    await db.query("CREATE FUNCTION trunc_ms(n DATETIME(6)) RETURNS DATETIME(3) DETERMINISTIC RETURN n");
    await db.query("SET sql_mode='STRICT_TRANS_TABLES'");
    await observe("SELECT trunc_ms(?) AS v", [values[2]]);
    await observe("SELECT temporal_2(?) AS v", [values[2]]);
    await db.query(`CREATE PROCEDURE send_dates(${types.map((t,i) => "OUT x"+i+" "+t).join(",")})
      BEGIN ${values.map((v,i) => "SET x"+i+"='"+v+"';").join(" ")} END`);
    const st = await db.prepare("CALL send_dates(?,?,?,?,?)");
    try {
      const packets = await rawCommand(db, commandPacket(23, [
        ...u32(st.statement.id), 8, ...u32(1), 5, 31, 1, ...types.flatMap(() => [6,0,0]),
      ]), p => p.length === 7 && p[0] === 0);
      results.push(packets.map(p => p.toString("hex")));
    } finally { await st.close(); }
    await db.query("CREATE TABLE routine_times(ts TIMESTAMP(3), dt DATETIME(3))");
    await db.query(`CREATE PROCEDURE save_time(n TIMESTAMP(6), OUT r TIMESTAMP(3))
      BEGIN DECLARE tmp TIMESTAMP(3) DEFAULT n;
        SET r=tmp;
        INSERT INTO routine_times VALUES(tmp,tmp);
      END`);
    await db.execute("CALL save_time(?, @saved_time)", [values[3]]);
    for (const zone of ["+05:30", "+00:00", "-03:30"]) {
      await db.query("SET time_zone=?", [zone]);
      results.push((await db.query("SELECT ts,dt FROM routine_times"))[0]);
      results.push((await db.query("SELECT @saved_time AS v"))[0]);
    }
    return results;
  } finally { await db.end(); }
}
