import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";

export async function orphanEvents(db) {
  const run = async sql => (await db.query(sql))[0];
  const user = "'orphan_event_owner'@'localhost'";
  const state = () => run(`SELECT EVENT_NAME, STATUS, LAST_EXECUTED IS NOT NULL AS ran
    FROM information_schema.EVENTS WHERE EVENT_SCHEMA='ddl_test'
    AND EVENT_NAME IN ('orphan_once','orphan_repeat') ORDER BY EVENT_NAME`);
  const rows = () => run("SELECT id FROM orphan_event_log ORDER BY id");
  const until = async (label, check) => {
    const deadline = Date.now() + 10000;
    do {
      if (await check()) return;
      await delay(100);
    } while (Date.now() < deadline);
    assert.fail(`Timed out waiting for ${label}: ${JSON.stringify([await state(), await rows()])}`);
  };
  try {
    await run("SET GLOBAL event_scheduler=OFF");
    await run("CREATE TABLE orphan_event_log(id INT)");
    await run("CREATE USER " + user);
    await run("GRANT EVENT ON ddl_test.* TO " + user);
    await run("GRANT INSERT ON ddl_test.orphan_event_log TO " + user);
    await run(`CREATE DEFINER=${user} EVENT orphan_once ON SCHEDULE AT CURRENT_TIMESTAMP + INTERVAL 1 SECOND
      ON COMPLETION PRESERVE DO INSERT INTO orphan_event_log VALUES(1)`);
    await run(`CREATE DEFINER=${user} EVENT orphan_repeat ON SCHEDULE EVERY 1 SECOND
      STARTS CURRENT_TIMESTAMP + INTERVAL 1 SECOND ON COMPLETION PRESERVE
      DO INSERT INTO orphan_event_log VALUES(2)`);
    await run("DROP USER " + user);
    await run("SET GLOBAL event_scheduler=ON");
    await until("both scheduled attempts", async () => {
      const events = await state();
      return events.length === 2 && events.every(e => e.ran === 1);
    });
    const orphaned = await state();
    const orphanWrites = await rows();
    assert.deepEqual(orphanWrites, []);
    assert.deepEqual(orphaned, [
      { EVENT_NAME: "orphan_once", STATUS: "DISABLED", ran: 1 },
      { EVENT_NAME: "orphan_repeat", STATUS: "ENABLED", ran: 1 },
    ]);

    await run("CREATE USER " + user + " ACCOUNT LOCK");
    await run("GRANT INSERT ON ddl_test.orphan_event_log TO " + user);
    const last = async () => (await run("SELECT LAST_EXECUTED FROM information_schema.EVENTS WHERE EVENT_NAME='orphan_repeat'"))[0].LAST_EXECUTED;
    const previous = String(await last());
    await until("next attempt without EVENT", async () => String(await last()) !== previous);
    assert.deepEqual(await rows(), []);
    await run("GRANT EVENT ON ddl_test.* TO " + user);
    await until("recurring event write after owner recreation", async () => (await rows()).some(row => row.id === 2));
    const recovered = await state();
    const recoveredWrites = [...new Set((await rows()).map(row => row.id))];
    assert.deepEqual(recoveredWrites, [2]);
    return { orphaned, orphanWrites, recovered, recoveredWrites };
  } finally {
    await run("SET GLOBAL event_scheduler=OFF");
    await run("DROP EVENT IF EXISTS orphan_once");
    await run("DROP EVENT IF EXISTS orphan_repeat");
    await run("DROP TABLE IF EXISTS orphan_event_log");
    await run("DROP USER IF EXISTS " + user);
  }
}
