import assert from "node:assert/strict";
import { commandPacket, rawCommand, u32 } from "./command.mjs";

// Use a fresh session so changing sql_mode cannot affect other fixtures.
export async function routineStrings(connection) {
  const db = await connection;
  const results = [];
  const strict = "STRICT_TRANS_TABLES";
  async function inspect(sql, method = "query", params = []) {
    try {
      const [r, fields] = await db[method](sql, params);
      const [warnings] = await db.query("SHOW WARNINGS");
      results.push([Array.isArray(r) ? r : r.warningStatus,
        fields?.map(f => [f.name, f.columnType, f.columnLength, f.characterSet, f.flags]),
        warnings.map(w => w.Code)]);
    } catch (error) {
      if (![1264,1265,1406].includes(error.errno)) throw error;
      results.push([error.errno, error.sqlState]);
    }
  }
  try {
    for (const [s,mode] of [["strict",strict],["loose",""]]) {
      await db.query("SET sql_mode=?", [mode]);
      await db.query(`CREATE PROCEDURE txt_${s}(n VARCHAR(3),OUT r VARCHAR(2)) BEGIN
        DECLARE tmp VARCHAR(3) DEFAULT n;
        SET r=tmp;
      END`);
      await db.query(`CREATE PROCEDURE int_${s}(n TINYINT,OUT r TINYINT UNSIGNED) SET r=n`);
      await db.query(`CREATE FUNCTION fn_${s}(n VARCHAR(3)) RETURNS VARCHAR(2) DETERMINISTIC RETURN n`);
    }
    results.push((await db.query(`SELECT ROUTINE_NAME,SQL_MODE FROM information_schema.ROUTINES
      WHERE ROUTINE_SCHEMA='ddl_test' AND ROUTINE_NAME IN ('txt_strict','txt_loose','fn_strict','fn_loose')
      ORDER BY ROUTINE_NAME`))[0]);
    for (const mode of [strict,""]) {
      await db.query("SET sql_mode=?", [mode]);
      for (const s of ["strict","loose"]) {
        for (const v of ["🐱é","abc","abcd",null,12]) {
          await inspect(`CALL txt_${s}(?, @ret)`, "execute", [v]);
          results.push((await db.query("SELECT @ret AS saved"))[0]);
        }
        for (const v of [300,-2]) {
          await inspect(`CALL int_${s}(${v}, @i)`);
          results.push((await db.query("SELECT @i AS saved"))[0]);
        }
        for (const v of ["🐱é","abc","abcd"]) await inspect(`SELECT fn_${s}(?) AS v`,"query",[v]);
        assert.equal((await db.query("SELECT @@session.sql_mode AS m"))[0][0].m,mode);
      }
    }
    await db.query("CREATE FUNCTION echo_long(n TEXT) RETURNS TEXT DETERMINISTIC RETURN n");
    await inspect("SELECT echo_long('🙂') AS v", "execute");
    await db.query("CREATE PROCEDURE return_text(OUT x VARCHAR(2),OUT y TEXT) BEGIN SET x='🐱é';SET y='ok';END");
    const st = await db.prepare("CALL return_text(?,?)");
    try {
      const packets = await rawCommand(db, commandPacket(23, [
        ...u32(st.statement.id), 8, ...u32(1), 2, 3, 1, 6,0,0,6,0,0,
      ]), p => p.length === 7 && p[0] === 0);
      results.push(packets.map(p => p.toString("hex")));
    } finally { await st.close(); }
    return results;
  } finally {
    await db.end();
  }
}
