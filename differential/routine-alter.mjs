import assert from "node:assert/strict";

export async function alterRoutines(admin, connect) {
  const account = "'routine_editor'@'localhost'";
  const results = [];
  const metadata = `SELECT ROUTINE_NAME, ROUTINE_TYPE, SECURITY_TYPE, SQL_MODE,
    ROUTINE_COMMENT, SQL_DATA_ACCESS, IS_DETERMINISTIC, EXTERNAL_LANGUAGE, ROUTINE_BODY
    FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA='ddl_test'
    AND ROUTINE_NAME IN ('edit_proc','edit_fn') ORDER BY ROUTINE_NAME`;
  let db;
  async function snapshot() {
    results.push((await admin.query(metadata))[0]);
  }
  try {
    await admin.query("CREATE USER " + account);
    await admin.query("CREATE TABLE edit_log(v INT)");
    await admin.query("SET sql_mode=''");
    await admin.query(`CREATE PROCEDURE edit_proc(n INT) LANGUAGE SQL MODIFIES SQL DATA
      COMMENT 'initial' NOT DETERMINISTIC INSERT INTO edit_log VALUES(n)`);
    await admin.query(`CREATE FUNCTION edit_fn(n INT) RETURNS INT NO SQL
      COMMENT 'café' DETERMINISTIC RETURN n+1`);
    await admin.query("SET sql_mode='STRICT_ALL_TABLES'");
    await snapshot();
    await admin.query("GRANT EXECUTE ON PROCEDURE ddl_test.edit_proc TO " + account);
    db = await connect("routine_editor");
    await db.execute("CALL edit_proc(?)",[1]);
    const alter = "ALTER PROCEDURE ddl_test.edit_proc SQL SECURITY INVOKER";
    await assert.rejects(db.query(alter),{errno:1370});
    await admin.query("GRANT ALTER ROUTINE ON PROCEDURE ddl_test.edit_proc TO " + account);
    await assert.rejects(db.query(alter),{errno:1227});
    await admin.query("GRANT SYSTEM_USER ON *.* TO " + account);
    await db.end();
    db = await connect("routine_editor");
    await db.query(alter);
    await assert.rejects(db.execute("CALL edit_proc(?)",[2]),{errno:1142});
    await admin.query("ALTER FUNCTION edit_fn LANGUAGE SQL SQL SECURITY INVOKER READS SQL DATA COMMENT 'updated'");
    await snapshot();
    await admin.query("ALTER PROCEDURE edit_proc COMMENT 'first' COMMENT 'last' SQL SECURITY DEFINER");
    await db.execute("CALL edit_proc(?)",[3]);
    await admin.query("ALTER FUNCTION edit_fn COMMENT ''");
    await assert.rejects(admin.query("ALTER PROCEDURE edit_proc DETERMINISTIC"),{errno:1064});
    await assert.rejects(admin.query("ALTER FUNCTION edit_proc COMMENT 'wrong type'"),{errno:1305});
    await assert.rejects(admin.query("ALTER FUNCTION edit_fn LANGUAGE JAVASCRIPT"),{errno:6004});
    await snapshot();
    results.push((await admin.query("SELECT edit_fn(v) AS v FROM edit_log ORDER BY v"))[0]);
    assert.deepEqual(results.at(-1),[{v:2},{v:4}]);
    return results;
  } finally {
    await db?.end();
    await admin.query("SET sql_mode=DEFAULT");
    await admin.query("DROP PROCEDURE IF EXISTS edit_proc");
    await admin.query("DROP FUNCTION IF EXISTS edit_fn");
    await admin.query("DROP TABLE IF EXISTS edit_log");
    await admin.query("DROP USER IF EXISTS " + account);
  }
}
