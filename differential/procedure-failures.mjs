import assert from "node:assert/strict";

export async function procedureFailures(connect) {
  const db = await connect();
  const observer = await connect();
  const rows = async client => (await client.query("SELECT v FROM prior_writes ORDER BY v"))[0].map(row => row.v);
  async function failedCall(method, sql, args, expected) {
    // The promise API discards result sets preceding an error. Collect row events.
    const seen = [];
    const error = await new Promise((resolve, reject) => {
      db.connection[method](sql, args)
        .on("result", row => seen.push(row.v))
        .once("error", resolve)
        .once("end", () => reject(Error("Expected duplicate key")));
    });
    assert.equal(error.errno, 1062);
    assert.equal(error.sqlState, "23000");
    assert.deepEqual(seen, expected);
  }
  async function tagged(range) {
    const [[{ ids }]] = await observer.query("SELECT @@global.gtid_executed AS ids");
    assert.equal(ids.match(/:partialcall:([0-9-]+)/)?.[1], range);
  }
  try {
    await db.query("CREATE TABLE prior_writes(v INT PRIMARY KEY)");
    await db.query(`CREATE PROCEDURE write_then_fail(n INT) BEGIN
      INSERT INTO prior_writes VALUES(n);
      INSERT INTO prior_writes VALUES(n+1);
      SELECT v FROM prior_writes ORDER BY v;
      INSERT INTO prior_writes VALUES(n+2),(n);
    END`);
    await db.query("SET gtid_next='AUTOMATIC:partialcall'");
    await failedCall("query", "CALL write_then_fail(1); INSERT INTO prior_writes VALUES(99)", [], [1,2]);
    assert.deepEqual(await rows(observer), [1,2]);
    await tagged("1-2");
    await db.beginTransaction();
    await failedCall("execute", "CALL write_then_fail(?)", [5], [1,2,5,6]);
    assert.deepEqual(await rows(db), [1,2,5,6]);
    assert.deepEqual(await rows(observer), [1,2]);
    await db.rollback();
    assert.deepEqual(await rows(db), [1,2]);
    await tagged("1-2");
    await db.beginTransaction();
    await failedCall("query", "CALL write_then_fail(7)", [], [1,2,7,8]);
    await db.commit();
    assert.deepEqual(await rows(observer), [1,2,7,8]);
    await tagged("1-3");
    await db.query("SET gtid_next=AUTOMATIC");
  } finally {
    await db.end();
    await observer.end();
  }
}
