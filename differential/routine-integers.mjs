import assert from "node:assert/strict";
import { commandPacket, rawCommand, u32 } from "./command.mjs";

const widths = ["TINYINT", "SMALLINT", "MEDIUMINT", "INT", "BIGINT"];

export async function routineIntegers(db) {
  const results = [];
  async function invalid(sql, errno = 1264) {
    try {
      await db.query(sql);
      assert.fail("Expected integer conversion failure for " + sql);
    } catch (error) {
      assert.equal(error.errno, errno, sql + " " + error.message);
      results.push([error.errno, error.sqlState]);
    }
  }
  for (const unsigned of [false, true]) {
    for (const [i, type] of widths.entries()) {
      const bits = [8, 16, 24, 32, 64][i];
      const magnitude = 1n << BigInt(bits - (unsigned ? 0 : 1));
      const min = unsigned ? 0n : -magnitude;
      const max = magnitude - 1n;
      const declaration = type + (unsigned ? " UNSIGNED" : "");
      await db.query(`CREATE PROCEDURE bounds_i(n ${declaration}, OUT saved ${declaration})
        BEGIN DECLARE copy_n ${declaration} DEFAULT n; SET saved=copy_n; END`);
      try {
        for (const value of [min, max, "NULL"]) {
          await db.query(`CALL bounds_i(${value}, @bound_value)`);
          const [[{v}]] = await db.query("SELECT @bound_value AS v");
          assert.equal(v, value === "NULL" ? null : String(value));
          results.push(v);
        }
        for (const value of [min-1n, max+1n]) await invalid(`CALL bounds_i(${value}, @bound_value)`);
      } finally {
        await db.query("DROP PROCEDURE bounds_i");
      }
    }
    const parameters = widths.map((t, i) => `OUT x${i} ${t}${unsigned ? " UNSIGNED" : ""}`);
    await db.query(`CREATE PROCEDURE output_i(${parameters.join(",")}) BEGIN
      ${widths.map((_, i) => `SET x${i}=${unsigned ? 1 : -1};`).join(" ")} END`);
    const st = await db.prepare("CALL output_i(?,?,?,?,?)");
    try {
      const packets = await rawCommand(db, commandPacket(23, [
        ...u32(st.statement.id), 8, ...u32(1), 5, 31, 1, ...widths.flatMap(() => [3,0,0]),
      ]), p => p.length === 7 && p[0] === 0);
      assert.equal(packets.length, 10);
      results.push(packets.map(p => p.toString("hex")));
    } finally {
      await st.close();
      await db.query("DROP PROCEDURE output_i");
    }
  }
  await db.query("CREATE PROCEDURE narrow_i(n INT, OUT v TINYINT UNSIGNED) SET v=n");
  for (const n of ["4.5", "'23'", "NULL"]) {
    await db.query(`CALL narrow_i(${n}, @v)`);
    results.push((await db.query("SELECT @v AS v"))[0]);
  }
  await invalid("CALL narrow_i(256, @v)");
  await invalid("CALL narrow_i('abc', @v)", 1366);
  await invalid("CALL narrow_i('12foo', @v)", 1265);
  await db.query("DROP PROCEDURE narrow_i");
  await db.query("CREATE FUNCTION convert_i(n SMALLINT) RETURNS TINYINT UNSIGNED DETERMINISTIC RETURN n");
  await invalid("SELECT convert_i(32768) AS v");
  await invalid("SELECT convert_i(-1) AS v");
  for (const method of ["query","execute"]) {
    const [rows, [field]] = await db[method]("SELECT convert_i(255) AS v");
    const metadata = [field.name, field.orgName, field.columnType, field.columnLength, field.flags];
    assert.deepEqual(metadata, ["v", "v", 1, 3, 32]);
    assert.deepEqual(rows, [{ v: 255 }]);
    results.push([rows, metadata]);
  }
  await db.query("DROP FUNCTION convert_i");
  await db.query("CREATE PROCEDURE local_i() BEGIN DECLARE n SMALLINT DEFAULT 32768; SET n=0; END");
  await invalid("CALL local_i()");
  await db.query("DROP PROCEDURE local_i");
  await db.query("CREATE TABLE local_values(v INT)");
  await db.query(`CREATE TRIGGER check_width BEFORE INSERT ON local_values FOR EACH ROW BEGIN
    DECLARE narrowed TINYINT UNSIGNED DEFAULT NEW.v;
    SET NEW.v=narrowed;
  END`);
  await db.query("INSERT INTO local_values VALUES(255)");
  await invalid("INSERT INTO local_values VALUES(1),(256)");
  results.push((await db.query("SELECT v FROM local_values"))[0]);
  await db.query("DROP TABLE local_values");
  return results;
}

export const integerOptions = { flags: "PS_MULTI_RESULTS", supportBigNumbers: true, bigNumberStrings: true };
