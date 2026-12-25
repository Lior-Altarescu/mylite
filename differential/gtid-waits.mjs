import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";
import { assign, origin } from "./explicit-gtid.mjs";

export async function gtidWaits(connect) {
  const owner = await connect(), worker = await connect();
  const process = async (full = false) => {
    const [rows] = await owner.query(full ? "SHOW FULL PROCESSLIST" : "SHOW PROCESSLIST");
    return rows.find(row => row.Id === worker.threadId);
  };
  const assignment = assign("locktest:234");
  try {
    await worker.query("SET innodb_lock_wait_timeout=1");
    await owner.query(assignment);
    for (const [sql, expected] of [
      [assignment, [1210, "HY000", "Incorrect arguments to SET"]],
      [`SELECT WAIT_FOR_EXECUTED_GTID_SET('${origin}:locktest:234', 10) AS waiting_for_transaction`,
        [1317, "70100", "Query execution was interrupted"]],
    ]) {
      const pending = worker.query(sql).then(() => "completed", e => [e.errno, e.sqlState, e.sqlMessage]);
      let row;
      for (let i=0; i<100; i++) {
        row = await process(true);
        if (row?.State === "Waiting for GTID to be committed") break;
        await sleep(10);
      }
      assert.equal(row.State, "Waiting for GTID to be committed");
      assert.equal(row.Command, "Query");
      assert.equal(row.Info, sql);
      assert.equal((await process()).Info, sql.slice(0,100));
      assert.deepEqual((await owner.query("SELECT ENGINE FROM performance_schema.data_lock_waits"))[0], []);
      const [status] = await owner.query("SHOW GLOBAL STATUS LIKE 'Innodb_row_lock_current_waits'");
      assert.equal(status[0].Value, "0");
      // GTID ownership outlives the InnoDB statement timeout.
      if (sql === assignment) await sleep(1100);
      await owner.query("KILL QUERY " + worker.threadId);
      assert.deepEqual(await pending, expected);
      // The error packet can arrive before MySQL finishes statement cleanup.
      for (let i=0; i<100; i++) {
        row = await process();
        if (row?.Command === "Sleep") break;
        await sleep(10);
      }
      assert.equal(row?.Command, "Sleep");
      assert.equal(row.Info, null);
      assert.deepEqual((await worker.query("SELECT @@gtid_next AS id,@@gtid_owned AS held"))[0],
        [{id:"AUTOMATIC",held:""}]);
    }
  } finally {
    await owner.end();
    await worker.end();
  }
}
