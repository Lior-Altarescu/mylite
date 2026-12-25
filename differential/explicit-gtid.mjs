import assert from "node:assert/strict";

export const origin = "beef1234-abcd-4000-aaaa-0123456789ab";
export const assign = n => `SET GTID_NEXT='${origin}:${n}'`;

export async function explicitTransactions(query) {
  const state = async (next, owned = false) => {
    const [row] = await query("SELECT @@session.gtid_next AS id, @@session.gtid_owned AS held");
    assert.equal(row.id, origin + ":" + next);
    assert.equal(row.held, owned ? row.id : "");
  };
  for (const bad of ["0", "1-2", "1:2", "blue:0", "9223372036854775807"]) {
    await assert.rejects(query(assign(bad)), {errno:1774});
  }
  await query(assign(5));
  await state(5, true);
  await assert.rejects(query(assign(6)), {errno:1790});
  await state(5);
  await query(assign(5));
  await query("CREATE TABLE explicit_t(id INT PRIMARY KEY)");
  await state(5);
  await assert.rejects(query("INSERT INTO explicit_t VALUES(1)"), {errno:1837});
  await query(assign("Blue:7"));
  await state("blue:7", true);
  await query("BEGIN");
  await query("INSERT INTO explicit_t VALUES(1),(2)");
  await assert.rejects(query("CREATE TABLE unwanted(i INT)"), {errno:1778});
  await query("ROLLBACK");
  await state("blue:7");
  await query(assign("blue:7"));
  await query("BEGIN");
  await query("INSERT INTO explicit_t VALUES(1)");
  await query("INSERT INTO explicit_t VALUES(2)");
  await query("COMMIT");
  await state("blue:7");
  await query(assign("blue:7"));
  await state("blue:7");
  await query("BEGIN");
  await query("INSERT INTO explicit_t VALUES(3)");
  await query("DELETE FROM explicit_t WHERE id=1");
  await query("COMMIT");
  await query(assign(7));
  await query("BEGIN");
  await query("COMMIT");
  await query(assign(6));
  await query("UPDATE explicit_t SET id=8 WHERE id=42");
  await state(6, true);
  await query("UPDATE explicit_t SET id=8 WHERE id=2");
  await state(6);
  await query(assign(8));
  await assert.rejects(query("INSERT INTO explicit_t VALUES(1)"), {errno:1062});
  await state(8);
  await query("SET GTID_NEXT='AUTOMATIC'");
  assert.deepEqual(await query("SELECT * FROM explicit_t ORDER BY id"), [{id:1},{id:8}]);
  const [{ids}] = await query("SELECT @@global.gtid_executed AS ids");
  assert.ok(ids.split(/,\s*/).includes(origin + ":5-7:blue:7"), ids);
}

// Run only on the disposable source after all replication fixtures have stopped.
export async function localAssignments(query, connect) {
  const [{uuid}] = await query("SELECT @@server_uuid AS uuid");
  await query("CREATE TABLE local_sequence(id INT PRIMARY KEY)");
  await query("RESET BINARY LOGS AND GTIDS");
  const owner = await connect();
  const claim = n => owner.query("SET GTID_NEXT=?", [uuid + ":" + n]);
  const expect = async suffix => {
    const [{ids}] = await query("SELECT @@global.gtid_executed AS ids");
    assert.equal(ids, uuid + ":" + suffix);
  };
  let row = 0;
  const write = () => query("INSERT INTO local_sequence VALUES(" + (++row) + ")");
  try {
    await claim(6);
    await owner.query("COMMIT");
    await write();
    await expect("1:6");
    await claim(2);
    await write();
    await expect("1:3:6");
    await query("FLUSH BINARY LOGS");
    await owner.query("ROLLBACK");
    await write();
    await expect("1-3:6");
    await write();
    await write();
    await write();
    await expect("1-7");
    await query("SET GTID_NEXT='AUTOMATIC:batch'");
    await claim("batch:1");
    await write();
    await expect("1-7:batch:2");
    await owner.query("ROLLBACK");
    await write();
    await expect("1-7:batch:1-2");
    await claim("batch:5");
    await owner.query("COMMIT");
    await write();
    await expect("1-7:batch:1-3:5");
    await write();
    await write();
    await expect("1-7:batch:1-6");
    await query("SET GTID_NEXT=AUTOMATIC");
    return uuid;
  } finally {
    await owner.end();
  }
}

export async function explicitAccounts(query) {
  const next = n => query(assign("accounts:" + n));
  const user = "'gtid_member'@'%'";
  const role = "'gtid_reader'@'%'";
  await next(1);
  await query("CREATE USER " + user);
  await assert.rejects(query("GRANT SELECT ON ddl_test.* TO " + user), {errno:1837});
  await next(1);
  await query("DROP USER " + user);
  assert.equal((await query("SHOW GRANTS FOR " + user)).length, 1);
  await next(2);
  await query("CREATE USER IF NOT EXISTS " + user);
  await next(3);
  await query("BEGIN");
  await assert.rejects(query("GRANT SELECT ON ddl_test.* TO " + user), {errno:1778});
  await query("ROLLBACK");
  await next(4);
  await assert.rejects(query("CREATE USER " + user), {errno:1396});
  assert.deepEqual(await query("SELECT @@gtid_owned AS held"), [{held:""}]);
  await next(5);
  await query("CREATE ROLE " + role);
  await next(6);
  await query("GRANT SELECT ON ddl_test.* TO " + role);
  await next(7);
  await query("GRANT " + role + " TO " + user);
  await next(8);
  await query("SET DEFAULT ROLE ALL TO " + user);
  await next(9);
  await query("REVOKE " + role + " FROM " + user);
  await next(10);
  await query("ALTER USER " + user + " ACCOUNT LOCK");
  await next(11);
  await query("DROP USER " + user);
  await next(12);
  await query("DROP ROLE " + role);
  await next(13);
  await query("DROP USER IF EXISTS " + user);
  await query("SET GTID_NEXT=AUTOMATIC");
  const [{ids}] = await query("SELECT @@global.gtid_executed AS ids");
  assert.match(ids, /:accounts:1-2:5-13(?:[:,]|$)/);
}

export async function explicitProcedures(query) {
  const next = n => query(assign("routine:" + n));
  const value = async n => assert.deepEqual(await query("SELECT n FROM routine_t"), [{n}]);
  await query("CREATE TABLE routine_t(id INT PRIMARY KEY, n INT)");
  await query("INSERT INTO routine_t VALUES(1,0)");
  await query("CREATE PROCEDURE bump_once() BEGIN UPDATE routine_t SET n=n+1; END");
  await query("CREATE PROCEDURE bump_twice() BEGIN UPDATE routine_t SET n=n+1; UPDATE routine_t SET n=n+2; END");
  await next(1);
  await query("CALL bump_once()");
  await assert.rejects(query("CALL bump_once()"), {errno:1837});
  await next(1);
  await query("CALL bump_once()");
  await value(1);
  await next(2);
  await assert.rejects(query("CALL bump_twice()"), {errno:1837});
  await value(2);
  await next(3);
  await query("BEGIN");
  await query("CALL bump_twice()");
  await query("COMMIT");
  await value(5);
  await next(4);
  await query("BEGIN");
  await query("CALL bump_twice()");
  await query("ROLLBACK");
  await value(5);
  await query("SET GTID_NEXT=AUTOMATIC");
  const [{ids}] = await query("SELECT @@global.gtid_executed AS ids");
  assert.match(ids, /:routine:1-3(?:[:,]|$)/);
}
