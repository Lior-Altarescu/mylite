import assert from "node:assert/strict";

export async function orphanTrigger(admin) {
  const account = "'orphan_trigger'@'%'";
  const table = "orphan_trigger_table";
  const trigger = "orphan_trigger_before_insert";
  const result = {};
  try {
    await admin.query(`CREATE TABLE ${table} (i INT)`);
    await admin.query(`CREATE USER ${account}`);
    await admin.query(
      `CREATE DEFINER='orphan_trigger'@'%' TRIGGER ${trigger} BEFORE INSERT ON ${table} FOR EACH ROW SET NEW.i=2`
    );
    await admin.query(`DROP USER ${account}`);

    await assert.rejects(
      admin.query(`INSERT INTO ${table} VALUES (1)`),
      error => {
        result.error = {
          errno: error.errno,
          sqlState: error.sqlState,
          message: error.sqlMessage ?? error.message,
        };
        assert.equal(result.error.errno, 1449);
        assert.equal(result.error.sqlState, "HY000");
        assert.match(result.error.message, /The user specified as a definer.*does not exist/);
        return true;
      }
    );

    await admin.query(`CREATE USER ${account}`);
    await admin.query(`GRANT ALL PRIVILEGES ON ${table} TO ${account}`);
    await admin.query(`INSERT INTO ${table} VALUES (1)`);
    result.rows = (await admin.query(`SELECT i FROM ${table}`))[0];
    assert.deepEqual(result.rows, [{ i: 2 }]);
    return result;
  } finally {
    await admin.query(`DROP TRIGGER IF EXISTS ${trigger}`);
    await admin.query(`DROP TABLE IF EXISTS ${table}`);
    await admin.query(`DROP USER IF EXISTS ${account}`);
  }
}
