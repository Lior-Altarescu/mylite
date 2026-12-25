import assert from "node:assert/strict";

export async function eventOwnerPrivileges(admin, connect) {
  const editor = "'event_editor'@'localhost'";
  const owner = "'event_owner'@'localhost'";
  const events = ["event_self", "event_other", "event_absent", "event_self_any", "event_other_any", "event_absent_allowed"];
  const records = [];
  const create = async (db, phase, name, definer) => {
    const sql = `CREATE DEFINER=${definer} EVENT ${name} ON SCHEDULE EVERY 1 DAY DISABLE DO SELECT 1`;
    try {
      const [{warningStatus}] = await db.query(sql);
      const warnings = (await db.query("SHOW WARNINGS"))[0];
      records.push({phase, name, warningStatus, warnings});
    } catch (error) {
      records.push({phase, name, errno: error.errno, sqlState: error.sqlState});
    }
  };
  let db;
  try {
    await admin.query("CREATE USER " + editor);
    await admin.query("CREATE USER " + owner);
    await admin.query("GRANT EVENT ON ddl_test.* TO " + editor);

    db = await connect("event_editor");
    await create(db, "event_only_self", events[0], editor);
    await create(db, "event_only_other", events[1], owner);
    await db.end();
    db = undefined;

    await admin.query("GRANT SET_ANY_DEFINER ON *.* TO " + editor);
    db = await connect("event_editor");
    await create(db, "set_any_self", events[3], editor);
    await create(db, "set_any_other", events[4], owner);
    await create(db, "set_any_absent", events[2], "'missing_event_owner'@'localhost'");
    await db.end();
    db = undefined;

    await admin.query("GRANT ALLOW_NONEXISTENT_DEFINER ON *.* TO " + editor);
    db = await connect("event_editor");
    await create(db, "allow_missing", events[5], "'missing_event_owner'@'localhost'");
    await db.end();
    db = undefined;

    assert.equal(records[0].errno, undefined);
    assert.equal(records[1].errno, 1227);
    assert.equal(records[4].errno, 1227);
    assert.equal(records[5].errno, undefined);
    return records;
  } finally {
    if (db) await db.end();
    for (const name of events) await admin.query(`DROP EVENT IF EXISTS ${name}`);
    await admin.query("DROP USER IF EXISTS " + editor);
    await admin.query("DROP USER IF EXISTS " + owner);
  }
}
