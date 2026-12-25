import assert from "node:assert/strict";

// Both clients use the same disposable database. A committed peer write
// separates the start of each transaction from its first consistent read.
export async function isolationCases(a, b) {
  const out = [];
  await a.query("CREATE TABLE snapshots(id INT PRIMARY KEY, n INT)");
  await a.query("INSERT INTO snapshots VALUES(1,0)");
  const set = n => b.query("UPDATE snapshots SET n="+n+" WHERE id=1");
  const read = async (suffix="") => {
    const [[{n}]] = await a.query("SELECT n FROM snapshots WHERE id=1"+suffix);
    out.push(n);
  };
  const failed = async (sql,errno,sqlState) => {
    await assert.rejects(a.query(sql),{errno,sqlState});
    out.push([errno,sqlState]);
  };
  const start = async (sql, readOnly=false) => {
    const [r] = await a.query(sql);
    assert.equal(r.serverStatus & 8193,readOnly ? 8193 : 1,sql);
  };
  await start("BEGIN");
  await a.query("SELECT 1");
  await set(1);
  await read();
  await a.commit();
  await start("START TRANSACTION WITH CONSISTENT SNAPSHOT");
  await set(2);
  await read();
  await a.query("SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED");
  out.push((await a.query("SELECT @@transaction_isolation AS level"))[0]);
  await failed("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ",1568,"25001");
  await read(" FOR UPDATE");
  await read();
  await a.commit();
  await start("START TRANSACTION WITH CONSISTENT SNAPSHOT");
  out.push((await a.query("SHOW WARNINGS"))[0]);
  await set(3);
  await read();
  await a.rollback();
  await a.query("set transaction isolation level repeatable read, read only");
  await start("BEGIN",true);
  out.push((await a.query("SELECT @@transaction_read_only AS ro, @@transaction_isolation AS level"))[0]);
  await read();
  await set(4);
  await read();
  await failed("UPDATE snapshots SET n=99",1792,"25006");
  await failed("SELECT * FROM snapshots FOR UPDATE",1792,"25006");
  await read(" FOR SHARE");
  await start("COMMIT AND CHAIN",true);
  await failed("DELETE FROM snapshots",1792,"25006");
  await a.rollback();
  await start("BEGIN");
  await read();
  await set(5);
  await read();
  await a.commit();
  await a.query("CREATE PROCEDURE update_snapshot() BEGIN UPDATE snapshots SET n=42; END");
  await a.query("SET SESSION TRANSACTION READ ONLY");
  await failed("CALL update_snapshot()",1792,"25006");
  await failed("CREATE TABLE denied_table(id INT)",1792,"25006");
  await start("START TRANSACTION READ WRITE");
  await a.query("UPDATE snapshots SET n=6");
  await a.commit();
  await failed("INSERT INTO snapshots VALUES(2,7)",1792,"25006");
  await a.query("SET SESSION transaction_read_only=0");
  await a.query("DROP PROCEDURE update_snapshot");
  await a.query("SET @@session.transaction_isolation='REPEATABLE-READ'");
  await start("START TRANSACTION READ ONLY, WITH CONSISTENT SNAPSHOT",true);
  await set(7);
  await read();
  await a.rollback();
  await read();
  const rows = "SELECT id,n FROM snapshots ORDER BY id";
  const writer = "SELECT n FROM snapshots WHERE id=1 FOR UPDATE NOWAIT";
  const locked = async (c,sql) => {
    await assert.rejects(c.query(sql),{errno:3572,sqlState:"HY000"});
    out.push("locked");
  };
  await a.query("SET SESSION TRANSACTION ISOLATION LEVEL SERIALIZABLE");
  out.push((await a.query("SELECT @@transaction_isolation AS iso"))[0]);
  await b.beginTransaction();
  await set(8);
  // A standalone SELECT is a consistent read in autocommit mode.
  await read();
  await b.rollback();
  for (const mode of ["BEGIN","START TRANSACTION READ ONLY","SET autocommit=0"]) {
    await a.query(mode);
    out.push((await a.execute("SELECT n FROM snapshots WHERE id=?",[1]))[0]);
    out.push((await b.query("SELECT n FROM snapshots WHERE id=1 FOR SHARE NOWAIT"))[0]);
    await locked(b,writer);
    await a.rollback();
    out.push((await b.query(writer))[0]);
  }
  await a.query("SET autocommit=1");
  await a.query("SET SESSION transaction_isolation='READ-UNCOMMITTED'");
  out.push((await a.query("SELECT @@transaction_isolation AS iso"))[0]);
  await b.beginTransaction();
  await set(9);
  await b.query("INSERT INTO snapshots VALUES(2,10)");
  out.push((await a.query(rows))[0]);
  await a.beginTransaction();
  await locked(a,writer);
  await b.query("SAVEPOINT dirty_point");
  await b.query("DELETE FROM snapshots WHERE id=1");
  out.push((await a.query(rows))[0]);
  await b.query("ROLLBACK TO SAVEPOINT dirty_point");
  out.push((await a.query(rows))[0]);
  await b.rollback();
  out.push((await a.query(rows))[0]);
  await b.beginTransaction();
  await set(11);
  await read();
  await b.commit();
  await read();
  await a.commit();
  await a.query("SET SESSION transaction_isolation=DEFAULT");
  return out;
}
