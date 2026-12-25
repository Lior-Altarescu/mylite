import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";

async function waiting(monitor, who) {
  // INNODB_TRX may cache a previous sample for 100 ms.
  for (let i=0;i<15;i++) {
    await sleep(130);
    const [rows]=await monitor.query(
      "SELECT trx_weight,trx_lock_structs,trx_rows_locked,trx_rows_modified,trx_isolation_level,trx_is_read_only " +
      "FROM information_schema.innodb_trx WHERE trx_state='LOCK WAIT' AND trx_mysql_thread_id="+who.threadId);
    if (rows.length) return rows[0];
  }
  throw Error("Transaction did not enter lock wait");
}

async function compete(c,id) {
  try {
    await c.execute("UPDATE deadlock_rows SET n=n+10 WHERE id=?",[id]);
    await c.commit();
    return "committed";
  } catch (e) {
    return [e.errno,e.sqlState,e.sqlMessage];
  }
}

export async function deadlockCases(a,b,monitor) {
  const out=[];
  for (const c of [a,b]) await c.query("SET innodb_lock_wait_timeout=5");
  await a.query("CREATE TABLE deadlock_rows(id INT PRIMARY KEY,n INT)");
  await a.query("INSERT INTO deadlock_rows VALUES(1,0),(2,0),(3,0),(4,0),(5,0)");
  for (const scenario of ["second larger","first larger","repeated write","savepoint","equal"]) {
    await a.query("UPDATE deadlock_rows SET n=0");
    await a.beginTransaction();
    await b.beginTransaction();
    await a.query("UPDATE deadlock_rows SET n=n+1 WHERE id=1");
    await b.query("UPDATE deadlock_rows SET n=n+1 WHERE id=2");
    if (scenario==="repeated write") {
      await b.query("UPDATE deadlock_rows SET n=n+1 WHERE id=2");
    } else if (scenario!=="equal") {
      const large=scenario==="first larger" ? a : b;
      await large.query("SAVEPOINT more_work");
      await large.query("UPDATE deadlock_rows SET n=n+1 WHERE id IN (3,4,5)");
      if (scenario==="savepoint") await large.query("ROLLBACK TO SAVEPOINT more_work");
    }
    const first=compete(a,2);
    out.push(await waiting(monitor,a));
    const result=await Promise.all([first,compete(b,1)]);
    const victim=["second larger","repeated write"].includes(scenario)?0:1;
    assert.deepEqual(result[victim].slice(0,2),[1213,"40001"],scenario);
    assert.equal(result[1-victim],"committed",scenario);
    out.push(result);
    out.push((await [a,b][victim].query("SHOW WARNINGS"))[0]);
    out.push((await a.query("SELECT id,n FROM deadlock_rows ORDER BY id"))[0]);
  }
  return out;
}

export async function sharedBlockers(a,b,writer,monitor) {
  const out=[];
  const clients=[a,b,writer];
  const threads=await Promise.all(clients.map(async c=>{
    await c.query("SET innodb_lock_wait_timeout=5");
    return (await c.query("SELECT PS_CURRENT_THREAD_ID() AS id"))[0][0].id;
  }));
  const labels=["a","b","w"];
  const label=id=>labels[threads.indexOf(id)];
  async function expectWaits(...expected) {
    for (let i=0;i<150;i++) {
      const [rows]=await monitor.query(
        "SELECT ENGINE,REQUESTING_THREAD_ID,BLOCKING_THREAD_ID FROM performance_schema.data_lock_waits");
      const edges=rows.map(r=>{
        assert.equal(r.ENGINE,"INNODB");
        return label(r.REQUESTING_THREAD_ID)+"->"+label(r.BLOCKING_THREAD_ID);
      }).sort();
      if (edges.join()===expected.join() || i===149) {
        assert.deepEqual(edges,expected);
        // Status counts waiting statements, even when two readers block one writer.
        const [status]=await monitor.query("SHOW GLOBAL STATUS LIKE 'Innodb_row_lock_current_waits'");
        assert.equal(Number(status[0].Value),new Set(edges.map(e=>e.split("->")[0])).size);
        out.push(edges);
        return;
      }
      await sleep(10);
    }
  }
  await a.query("CREATE TABLE shared_rows(id INT PRIMARY KEY,n INT)");
  await a.query("INSERT INTO shared_rows VALUES (1,0),(2,0),(3,0),(4,0)");
  const update=(c,id)=>c.query("UPDATE shared_rows SET n=n+1 WHERE id="+id)
    .then(([r])=>r.affectedRows,e=>[e.errno,e.sqlState]);
  for (const victim of [null,b,a]) {
    try {
      for (const c of clients) await c.beginTransaction();
      for (const reader of [a,b]) await reader.query("SELECT * FROM shared_rows WHERE id=1 FOR SHARE");
      await writer.query("UPDATE shared_rows SET n=n+1 WHERE id IN (2,3,4)");
      const writing=update(writer,1);
      await expectWaits("w->a","w->b");
      if (victim) {
        const reading=update(victim,2);
        // The writer follows the newer reader until it releases its lock.
        if (victim===a) {
          await expectWaits("a->w","w->a","w->b");
          await b.rollback();
        }
        const error=await reading;
        assert.deepEqual(error,[1213,"40001"]);
        out.push(error);
      } else await b.rollback();
      if (victim!==a) {
        await expectWaits("w->a");
        await a.rollback();
      }
      const affected=await writing;
      assert.equal(affected,1);
      out.push(affected);
      await expectWaits();
    } finally {
      await Promise.allSettled(clients.map(c=>c.rollback()));
    }
  }
  return out;
}
