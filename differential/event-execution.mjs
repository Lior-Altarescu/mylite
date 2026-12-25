import {setTimeout as delay} from "node:timers/promises";
import assert from "node:assert/strict";

// Wait for observable transitions. The scheduler and client clocks need
// neither a common millisecond boundary nor a fixed query latency.
export async function eventExecution(db) {
  const run = async sql => (await db.query(sql))[0];
  const state = () => run(`SELECT EVENT_NAME,STATUS,LAST_EXECUTED IS NOT NULL AS ran
    FROM information_schema.EVENTS WHERE EVENT_SCHEMA='ddl_test' AND EVENT_NAME LIKE 'job_%'
    ORDER BY EVENT_NAME`);
  const rows = () => run("SELECT id FROM scheduler_log ORDER BY id");
  async function until(label, check) {
    const deadline=Date.now()+10000;
    do {
      if (await check()) return;
      await delay(100);
    } while(Date.now()<deadline);
    assert.fail(`Timed out waiting for ${label}: ${JSON.stringify([await state(),await rows()])}`);
  }
  const user="'job_writer'@'%'";
  await run("SET GLOBAL event_scheduler=OFF");
  await run("CREATE TABLE scheduler_log(id INT)");
  await run(`CREATE USER ${user}`);
  try {
    await run(`GRANT EVENT ON ddl_test.* TO ${user}`);
    const at="ON SCHEDULE AT CURRENT_TIMESTAMP + INTERVAL 1 SECOND";
    await run(`CREATE EVENT job_once ${at} ON COMPLETION PRESERVE DO INSERT INTO scheduler_log VALUES(1)`);
    await run(`CREATE EVENT job_drop ${at} DO INSERT INTO scheduler_log VALUES(2)`);
    await run(`CREATE DEFINER=${user} EVENT job_denied ${at} ON COMPLETION PRESERVE DO INSERT INTO scheduler_log VALUES(3)`);
    await run(`CREATE EVENT job_disabled ${at} DISABLE DO INSERT INTO scheduler_log VALUES(4)`);
    await delay(1250);
    const off=await rows();
    assert.deepEqual(off,[]);
    await run("SET GLOBAL event_scheduler=ON");
    await until("overdue events",async () => {
      const s=await state();
      return s.length===3 && s.filter(e=>e.ran===1).length===2 && (await rows()).length>=2;
    });
    const once=await state();
    const writes=await rows();
    assert.deepEqual(writes,[{id:1},{id:2}]);
    await run(`GRANT INSERT ON ddl_test.scheduler_log TO ${user}`);
    await run(`CREATE DEFINER=${user} EVENT job_recurring ON SCHEDULE EVERY 1 SECOND
      STARTS NOW() + INTERVAL 1 SECOND ENDS NOW() + INTERVAL 3 SECOND
      ON COMPLETION PRESERVE DO INSERT INTO scheduler_log VALUES(5)`);
    await until("recurring event completion",async () => (await state()).some(e=>e.EVENT_NAME==="job_recurring" && e.STATUS==="DISABLED"));
    const repeated=(await rows()).filter(r=>r.id===5).length;
    assert.ok(repeated>=2 && repeated<=3, `expected 2 or 3 runs, got ${repeated}`);
    const final=await state();
    await run("CREATE TABLE job_history(id INT PRIMARY KEY)");
    const record=async (name,body)=>run(`CREATE EVENT job_${name} ${at} ON COMPLETION PRESERVE DO BEGIN ${body}; END`);
    await record("partial",`
      INSERT INTO job_history VALUES(10);
      INSERT INTO job_history VALUES(11);
      SIGNAL SQLSTATE '45000';
      INSERT INTO job_history VALUES(12)`);
    await record("loop",`
      DECLARE n INT DEFAULT 1;
      WHILE n<4 DO
        INSERT INTO job_history VALUES(n);
        SET n=n+1;
      END WHILE`);
    await record("recover",`
      DECLARE n INT DEFAULT 0;
      DECLARE CONTINUE HANDLER FOR 1062 BEGIN
        GET STACKED DIAGNOSTICS CONDITION 1 n=MYSQL_ERRNO;
      END;
      INSERT INTO job_history VALUES(20);
      INSERT INTO job_history VALUES(20);
      INSERT INTO job_history VALUES(n)`);
    const history=()=>run("SELECT id FROM job_history ORDER BY id");
    await until("compound event writes",async ()=>(await history()).length>=7);
    const committed=await history();
    assert.deepEqual(committed.map(row=>row.id),[1,2,3,10,11,20,1062]);
    return {off,once,writes,final,committed};
  } finally {
    await run("SET GLOBAL event_scheduler=OFF");
    for(const n of ["once","drop","disabled","denied","recurring","partial","loop","recover"])await run(`DROP EVENT IF EXISTS job_${n}`);
    await run("DROP TABLE IF EXISTS job_history");
    await run("DROP TABLE scheduler_log");
    await run(`DROP USER ${user}`);
  }
}
