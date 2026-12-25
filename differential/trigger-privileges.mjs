import assert from "node:assert/strict";

export async function triggerPrivileges(admin, connect) {
  const account = "'audit_owner'@'localhost'";
  const events = [];
  let owner;
  const check = async (db, sql, errno) => {
    try {
      const [rows] = await db.query(sql);
      events.push(Array.isArray(rows) ? rows : rows.affectedRows);
      assert.equal(errno, undefined, sql);
    } catch (e) {
      if (e.fatal || !e.errno || !e.sqlState) throw e;
      assert.equal(e.errno, errno, sql);
      events.push([e.errno, e.sqlState]);
    }
  };
  const metadata = "SELECT TRIGGER_NAME,DEFINER FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA='ddl_test' AND EVENT_OBJECT_TABLE='audit_input' ORDER BY TRIGGER_NAME";
  const insert = n => `INSERT INTO audit_input VALUES(${n})`;
  const after = "TRIGGER audit_record AFTER INSERT ON audit_input FOR EACH ROW INSERT INTO audit_output VALUES(NEW.v)";
  try {
    await admin.query("CREATE TABLE audit_input(v INT)");
    await admin.query("CREATE TABLE audit_output(v INT)");
    await admin.query(`CREATE USER ${account}`);
    await admin.query(`GRANT INSERT ON ddl_test.audit_input TO ${account}`);
    owner = await connect("audit_owner");
    await admin.query(`CREATE DEFINER=${account} ${after}`);
    await check(owner, metadata);
    await check(owner, "DROP TRIGGER audit_record", 1142);
    await check(admin, insert(1), 1142);
    await admin.query(`GRANT TRIGGER ON ddl_test.audit_input TO ${account}`);
    await check(owner, metadata);
    await check(admin, insert(2), 1142);
    await admin.query(`GRANT INSERT ON ddl_test.audit_output TO ${account}`);
    await check(admin, insert(3), 1143);
    await admin.query(`GRANT SELECT(v) ON ddl_test.audit_input TO ${account}`);
    await check(admin, insert(4));
    await check(owner, "DROP TRIGGER audit_record");
    await admin.query("CREATE TABLE audit_restricted(v INT)");
    await admin.query(`CREATE DEFINER=${account} TRIGGER restricted_update AFTER UPDATE ON audit_input FOR EACH ROW BEGIN
      IF NEW.v=OLD.v THEN INSERT INTO audit_output VALUES(NEW.v);
      ELSE INSERT INTO audit_restricted VALUES(NEW.v);
      END IF;
    END`);
    await check(admin, "UPDATE audit_input SET v=v WHERE v=4");
    await check(admin, "UPDATE audit_input SET v=40 WHERE v=4", 1142);
    await check(admin, "SELECT v FROM audit_restricted");
    await check(owner, "CREATE " + after, 1419);
    await admin.query("SET GLOBAL log_bin_trust_function_creators=ON");
    try {
      await check(owner, "CREATE " + after);
      await check(owner, metadata);
      await check(owner, "DROP TRIGGER audit_record");
    } finally {
      await admin.query("SET GLOBAL log_bin_trust_function_creators=OFF");
    }
    await admin.query(`CREATE DEFINER=${account} TRIGGER audit_before BEFORE INSERT ON audit_input FOR EACH ROW SET NEW.v=NEW.v+1`);
    await check(admin, insert(5), 1143);
    await admin.query(`GRANT UPDATE(v) ON ddl_test.audit_input TO ${account}`);
    await check(admin, insert(6));
    await admin.query(`REVOKE TRIGGER ON ddl_test.audit_input FROM ${account}`);
    await check(admin, insert(7), 1142);
    await check(admin, "UPDATE audit_input SET v=0 WHERE v=999");
    await check(admin, "UPDATE audit_input SET v=v WHERE v=4", 1142);
    await admin.query("DROP TRIGGER restricted_update");
    await admin.query("DROP TRIGGER audit_before");
    await admin.query("CREATE " + after);
    await admin.query(`REVOKE INSERT ON ddl_test.audit_output FROM ${account}`);
    await check(owner, insert(8));
    await check(owner, "INSERT INTO audit_output VALUES(9)", 1142);
    await admin.query("DROP TRIGGER audit_record");
    await admin.query(`CREATE DEFINER=${account} ${after}`);
    await owner.end();
    owner = undefined;
    await admin.query(`DROP USER ${account}`);
    await check(admin, insert(10), 1449);
    await check(admin, "SELECT v FROM audit_input ORDER BY v");
    await check(admin, "SELECT v FROM audit_output ORDER BY v");
    assert.deepEqual(events.slice(-2), [[{v:4},{v:7},{v:8}], [{v:4},{v:4},{v:8}]]);
    return events;
  } finally {
    await owner?.end();
    await admin.query("DROP TABLE IF EXISTS audit_input");
    await admin.query("DROP TABLE IF EXISTS audit_output");
    await admin.query("DROP TABLE IF EXISTS audit_restricted");
    await admin.query(`DROP USER IF EXISTS ${account}`);
  }
}
