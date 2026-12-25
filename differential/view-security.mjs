import assert from "node:assert/strict";

export async function viewSecurity(admin, connect) {
  const owner = "'view_owner'@'localhost'";
  const user = "'view_reader'@'localhost'";
  const results = [];
  let creator, reader;
  const meta = `SELECT TABLE_NAME,DEFINER,SECURITY_TYPE,VIEW_DEFINITION FROM information_schema.VIEWS
    WHERE TABLE_SCHEMA='ddl_test' AND TABLE_NAME IN ('v_def','v_inv','v_hidden','v_layer')
    ORDER BY TABLE_NAME`;
  async function snapshot(db) {
    const [rows] = await db.query(meta);
    // Canonical SQL formatting varies. Compare who can inspect each definition.
    results.push(rows.map(r => ({...r,VIEW_DEFINITION:!!r.VIEW_DEFINITION})));
  }
  async function denied(db, sql, errno) {
    await assert.rejects(db.query(sql), {errno}, sql);
    results.push(errno);
  }
  try {
    await admin.query("CREATE TABLE view_data(v INT)");
    await admin.query("INSERT INTO view_data VALUES(2)");
    await admin.query("CREATE USER " + owner);
    await admin.query("CREATE USER " + user);
    await admin.query("GRANT SELECT ON ddl_test.view_data TO " + owner);
    creator = await connect("view_owner");
    const create = "CREATE VIEW v_def AS SELECT * FROM view_data";
    await denied(creator,create,1142);
    await admin.query("GRANT CREATE VIEW ON ddl_test.* TO " + owner);
    await denied(creator,create,1142);
    await creator.query("USE ddl_test");
    await creator.query(create);
    await denied(creator,"CREATE OR REPLACE VIEW v_def AS SELECT * FROM view_data",1142);
    await creator.query("CREATE SQL SECURITY INVOKER VIEW v_inv AS SELECT * FROM view_data");
    await admin.query(`CREATE DEFINER=${owner} SQL SECURITY DEFINER VIEW v_hidden AS SELECT v FROM view_data`);
    await admin.query("CREATE SQL SECURITY INVOKER VIEW v_layer AS SELECT v FROM v_def");
    for (const view of ["v_def","v_inv","v_layer"]) {
      await admin.query(`GRANT SELECT, INSERT, UPDATE, DELETE ON ddl_test.${view} TO ${user}`);
    }
    reader = await connect("view_reader");
    await admin.query("ALTER VIEW v_inv AS SELECT v FROM view_data");
    await snapshot(admin);
    await admin.query("GRANT DROP ON ddl_test.* TO " + owner);
    await creator.query("USE ddl_test");
    await denied(creator,"ALTER VIEW v_layer AS SELECT 1 AS v",1227);
    await denied(creator,"DROP VIEW v_layer",1227);
    await denied(creator,"ALTER VIEW v_missing AS SELECT 1 AS v",1146);
    await denied(creator,"ALTER VIEW view_data AS SELECT 1 AS v",1347);
    await creator.query("ALTER SQL SECURITY INVOKER VIEW v_def AS SELECT * FROM view_data");
    await denied(reader,"SELECT v FROM v_def",1356);
    await creator.query("ALTER SQL SECURITY DEFINER VIEW v_def AS SELECT * FROM view_data");
    await snapshot(reader);
    await admin.query("GRANT SHOW VIEW ON ddl_test.v_def TO " + user);
    await snapshot(reader);
    await denied(reader,"SELECT * FROM v_hidden",1142);
    await denied(reader,"SELECT * FROM view_data",1142);
    results.push((await reader.query("SELECT v FROM v_layer"))[0]);
    await denied(reader,"SELECT * FROM v_inv",1356);
    await denied(reader,"INSERT INTO v_def VALUES(3)",1356);
    await denied(reader,"UPDATE v_def SET v=4",1356);
    await denied(reader,"DELETE FROM v_def",1356);
    await admin.query("GRANT INSERT, UPDATE, DELETE ON ddl_test.view_data TO " + owner);
    await reader.query("INSERT INTO v_def VALUES(3)");
    await reader.query("UPDATE v_def SET v=4 WHERE v=2");
    await reader.query("DELETE FROM v_def WHERE v=3");
    await admin.query("REVOKE UPDATE, DELETE ON ddl_test.v_def FROM " + user);
    await denied(reader,"REPLACE INTO v_def VALUES(6)",1142);
    await denied(reader,"INSERT INTO v_def VALUES(7) ON DUPLICATE KEY UPDATE v=8",1142);
    await admin.query("GRANT SELECT ON ddl_test.view_data TO " + user);
    results.push((await reader.query("SELECT v FROM v_inv"))[0]);
    assert.deepEqual(results.at(-1),[{v:4}]);
    await admin.query("REVOKE SELECT ON ddl_test.view_data FROM " + owner);
    await denied(reader,"SELECT * FROM v_def",1356);
    await denied(admin,"SELECT * FROM v_def",1356);
    results.push((await reader.query("SELECT v FROM v_inv"))[0]);
    await admin.query("DROP USER " + owner);
    await denied(reader,"SELECT * FROM v_def",1045);
    await denied(admin,"SELECT * FROM v_def",1449);
    results.push((await reader.query("SELECT v FROM v_inv"))[0]);
    return results;
  } finally {
    await creator?.end();
    await reader?.end();
    for (const view of ["v_layer","v_hidden","v_inv","v_def"]) await admin.query("DROP VIEW IF EXISTS " + view);
    await admin.query("DROP TABLE IF EXISTS view_data");
    await admin.query("DROP USER IF EXISTS " + owner);
    await admin.query("DROP USER IF EXISTS " + user);
  }
}
