import assert from "node:assert/strict";

export async function localTags(query) {
  const read = async value => {
    const [row] = await query("SELECT @@session.gtid_next AS setting");
    assert.equal(row.setting, value);
  };
  await read("AUTOMATIC");
  await assert.rejects(query("SELECT @@global.gtid_next"), {errno:1238});
  await assert.rejects(query("SET GLOBAL gtid_next='AUTOMATIC'"), {errno:1228});
  await assert.rejects(query("SET gtid_next='ANONYMOUS'"), {errno:1782});
  await query("SET @@session.gtid_next='automatic:Orders_1'");
  await read("AUTOMATIC:orders_1");
  for (const tag of ["", "1bad", "bad-tag", "a".repeat(33)]) {
    await assert.rejects(query("SET gtid_next='AUTOMATIC:" + tag + "'"), {errno:1774});
  }
  await query("CREATE TABLE tagged_source(id INT PRIMARY KEY)");
  await query("BEGIN");
  await query("INSERT INTO tagged_source VALUES(1)");
  await assert.rejects(query("SET gtid_next='AUTOMATIC'"), {errno:1766});
  await query("ROLLBACK");
  await read("AUTOMATIC:orders_1");
  await query("SET SESSION gtid_next='AUTOMATIC:returns_1'");
  await query("INSERT INTO tagged_source VALUES(2)");
  await query("SET gtid_next='AUTOMATIC:orders_1'");
  await query("BEGIN");
  await query("INSERT INTO tagged_source VALUES(3)");
  await query("INSERT INTO tagged_source VALUES(4)");
  await query("COMMIT");
  await read("AUTOMATIC:orders_1");
  await query("SET gtid_next=DEFAULT");
  await read("AUTOMATIC");
  const [{ids}] = await query("SELECT @@global.gtid_executed AS ids");
  assert.match(ids, /:orders_1:1-2(?:[:,]|$)/);
  assert.match(ids, /:returns_1:1(?:[:,]|$)/);
}

export async function tagPrivileges(query, connect) {
  await query("CREATE USER 'tagger'@'%'");
  await query("GRANT SELECT ON ddl_test.* TO 'tagger'@'%'");
  const c = await connect();
  try {
    const tag = "SET GTID_NEXT='AUTOMATIC:blue'";
    await assert.rejects(c.query("SET GTID_NEXT=AUTOMATIC"), {errno:1227});
    await assert.rejects(c.query(tag), {errno:6038});
    await query("GRANT SESSION_VARIABLES_ADMIN ON *.* TO 'tagger'@'%'");
    await c.query("SET GTID_NEXT=AUTOMATIC");
    await assert.rejects(c.query(tag), {errno:6038});
    await query("GRANT TRANSACTION_GTID_TAG ON *.* TO 'tagger'@'%'");
    await c.query(tag);
    assert.equal((await query("SELECT @@gtid_next AS v"))[0].v, "AUTOMATIC");
    assert.equal((await c.query("SELECT @@gtid_next AS v"))[0][0].v, "AUTOMATIC:blue");
    await c.reset();
    assert.equal((await c.query("SELECT @@gtid_next AS v"))[0][0].v, "AUTOMATIC");
  } finally {
    await c.end();
  }
}
