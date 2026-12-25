import assert from "node:assert/strict";

export async function routinePrivileges(admin, connect) {
  const owner = "'routine_owner'@'localhost'";
  const caller = "'routine_client'@'localhost'";
  const metadata = `SELECT ROUTINE_NAME,ROUTINE_TYPE,SECURITY_TYPE,DEFINER
    FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA='ddl_test'
    AND ROUTINE_NAME IN ('save_private','save_public','score_value') ORDER BY ROUTINE_NAME`;
  const results = [];
  let client;
  async function check(db, sql, errno) {
    try {
      const [rows] = await db.query(sql);
      assert.equal(errno, undefined, sql);
      results.push(Array.isArray(rows) ? rows : rows.affectedRows);
    } catch (error) {
      assert.equal(error.errno, errno, sql + " " + error.message);
      if (!errno || !error.sqlState || error.fatal) throw error;
      results.push([error.errno, error.sqlState]);
    }
  }
  async function grants() {
    const [rows] = await client.query("SHOW GRANTS");
    results.push(rows.map(row => Object.values(row)[0]).filter(s => s.includes("EXECUTE")).sort());
  }
  try {
    await admin.query("CREATE TABLE routine_sink(v INT)");
    await admin.query(`CREATE USER ${owner}`);
    await admin.query(`CREATE USER ${caller}`);
    await admin.query(`GRANT SELECT ON ddl_test.routine_sink TO ${caller}`);
    await admin.query(`CREATE DEFINER=${owner} PROCEDURE save_private(n INT) SQL SECURITY DEFINER
      BEGIN INSERT INTO routine_sink VALUES(n); END`);
    await admin.query(`CREATE DEFINER=${owner} PROCEDURE save_public(n INT) SQL SECURITY INVOKER
      INSERT INTO routine_sink VALUES(n)`);
    await admin.query("CREATE FUNCTION score_value(n INT) RETURNS INT DETERMINISTIC SQL SECURITY INVOKER RETURN n+1");
    client = await connect("routine_client");
    await check(client,metadata);
    await check(client,"CALL save_private(1)",1370);
    await check(client,"CALL unknown_routine()",1370);
    await check(client,"SELECT score_value(2) AS n",1370);
    await check(admin,`GRANT EXECUTE ON PROCEDURE ddl_test.missing_proc TO ${caller}`,1305);
    await check(admin,`GRANT EXECUTE ON ddl_test.routine_sink TO ${caller}`,1144);
    await admin.query(`GRANT EXECUTE ON PROCEDURE ddl_test.save_private TO ${caller}`);
    await admin.query(`GRANT EXECUTE ON PROCEDURE save_public TO ${caller}`);
    await admin.query(`GRANT EXECUTE ON FUNCTION ddl_test.score_value TO ${caller}`);
    await grants();
    await check(client,metadata);
    await check(client,"SELECT score_value(3) AS n");
    await check(client,"CALL save_private(2)",1370);
    await check(client,"CALL save_public(3)",1142);
    await admin.query(`GRANT EXECUTE ON PROCEDURE ddl_test.save_private TO ${owner}`);
    await check(client,"CALL save_private(4)",1142);
    await admin.query(`GRANT INSERT ON ddl_test.routine_sink TO ${owner}`);
    await check(client,"CALL ddl_test.save_private(5)");
    await check(client,"INSERT INTO routine_sink VALUES(6)",1142);
    await check(client,"CALL save_public(7)",1142);
    await admin.query(`REVOKE EXECUTE ON PROCEDURE ddl_test.save_private FROM ${owner}`);
    await check(admin,`REVOKE EXECUTE ON PROCEDURE ddl_test.save_private FROM ${owner}`,1403);
    await check(client,"CALL save_private(8)",1370);
    await admin.query(`GRANT INSERT ON ddl_test.routine_sink TO ${caller}`);
    await check(client,"CALL save_public(9)");
    await admin.query(`DROP USER ${owner}`);
    await check(client,"CALL save_private(10)",1449);
    await check(client,"CALL save_public(11)");
    await admin.query("DROP PROCEDURE save_private");
    await admin.query("CREATE PROCEDURE save_private(n INT) INSERT INTO routine_sink VALUES(n)");
    await check(client,"CALL save_private(12)",1370);
    await grants();
    await admin.query(`GRANT EXECUTE ON ddl_test.* TO ${caller}`);
    await check(client,"CALL save_private(13)",1370);
    await client.query("USE ddl_test");
    await check(client,"CALL save_private(14)");
    await admin.query(`REVOKE EXECUTE ON ddl_test.* FROM ${caller}`);
    await check(client,"CALL save_private(15)");
    await client.query("USE ddl_test");
    await check(client,"CALL save_private(16)",1370);
    await admin.query(`GRANT EXECUTE ON *.* TO ${caller}`);
    await check(client,"CALL save_private(17)",1370);
    await client.end();
    client = await connect("routine_client");
    await check(client,"CALL save_private(18)");
    await admin.query(`REVOKE EXECUTE ON *.* FROM ${caller}`);
    await check(client,"CALL save_private(19)");
    await client.end();
    client = await connect("routine_client");
    await check(client,"CALL save_private(20)",1370);
    await check(client,"SELECT v FROM routine_sink ORDER BY v");
    assert.deepEqual(results.at(-1),[{v:5},{v:9},{v:11},{v:14},{v:15},{v:18},{v:19}]);
    return results;
  } finally {
    await client?.end();
    await admin.query("DROP PROCEDURE IF EXISTS save_private");
    await admin.query("DROP PROCEDURE IF EXISTS save_public");
    await admin.query("DROP FUNCTION IF EXISTS score_value");
    await admin.query("DROP TABLE IF EXISTS routine_sink");
    await admin.query(`DROP USER IF EXISTS ${owner}`);
    await admin.query(`DROP USER IF EXISTS ${caller}`);
  }
}

export async function routineCreators(admin, connect) {
  const account = "'routine_creator'@'localhost'";
  const procedure = "CREATE PROCEDURE creator_p() SELECT 42 AS v";
  const fn = "CREATE FUNCTION creator_f() RETURNS INT DETERMINISTIC RETURN 7";
  const results = [];
  let db;
  async function denied(sql, errno) {
    await assert.rejects(db.query(sql), {errno,sqlState:"42000"}, sql);
    results.push(errno);
  }
  async function grants() {
    const [rows] = await db.query("SHOW GRANTS");
    results.push(rows.map(row => Object.values(row)[0]).filter(s => / ON (PROCEDURE|FUNCTION) /.test(s)).sort());
  }
  try {
    await admin.query("CREATE USER " + account);
    await admin.query("GRANT SELECT ON ddl_test.* TO " + account);
    db = await connect("routine_creator");
    await denied(procedure,1044);
    await denied("DROP PROCEDURE creator_p",1370);
    await admin.query("GRANT CREATE ROUTINE ON ddl_test.* TO " + account);
    await denied(procedure,1044);
    await db.query("USE ddl_test");
    await db.query(procedure);
    await grants();
    assert.match(results.at(-1)[0], /EXECUTE, ALTER ROUTINE ON PROCEDURE/);
    results.push((await db.query("CALL creator_p()"))[0][0]);
    await admin.query("REVOKE EXECUTE ON PROCEDURE ddl_test.creator_p FROM " + account);
    await denied(procedure,1304);
    await denied("CALL creator_p()",1370);
    await grants();
    await db.query("DROP PROCEDURE creator_p");
    await grants();
    assert.deepEqual(results.at(-1),[]);
    await admin.query("SET GLOBAL automatic_sp_privileges=OFF");
    await admin.query("SET GLOBAL log_bin_trust_function_creators=ON");
    await db.query(fn);
    await denied("SELECT creator_f()",1370);
    await denied("DROP FUNCTION creator_f",1370);
    await admin.query("GRANT EXECUTE, ALTER ROUTINE ON FUNCTION ddl_test.creator_f TO " + account);
    results.push((await db.query("SELECT creator_f() AS v"))[0]);
    await db.query("DROP FUNCTION creator_f");
    await grants();
    assert.equal(results.at(-1).length,1);
    await admin.query("SET GLOBAL automatic_sp_privileges=ON");
    await db.query(fn);
    await db.query("DROP FUNCTION creator_f");
    await grants();
    await admin.query("GRANT EXECUTE ON ddl_test.* TO " + account);
    await db.query("USE ddl_test");
    await db.query(procedure);
    await grants();
    assert.match(results.at(-1)[0], /EXECUTE, ALTER ROUTINE ON PROCEDURE/);
    await db.query("DROP PROCEDURE creator_p");
    await admin.query("GRANT ALTER ROUTINE ON ddl_test.* TO " + account);
    await db.query("USE ddl_test");
    await db.query(procedure);
    await grants();
    assert.deepEqual(results.at(-1),[]);
    await db.query("DROP PROCEDURE creator_p");
    await admin.query("REVOKE EXECUTE, ALTER ROUTINE ON ddl_test.* FROM " + account);
    await db.query("USE ddl_test");
    await admin.query("CREATE PROCEDURE protected_p() SELECT 3 AS v");
    const visible = "SELECT ROUTINE_NAME FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA='ddl_test' AND ROUTINE_NAME='protected_p'";
    results.push((await db.query(visible))[0]);
    await admin.query("GRANT ALTER ROUTINE ON PROCEDURE ddl_test.protected_p TO " + account);
    await denied("DROP PROCEDURE protected_p",1227);
    await admin.query("REVOKE CREATE ROUTINE ON ddl_test.* FROM " + account);
    await db.query(procedure);
    await db.query("DROP PROCEDURE creator_p");
    await db.query("USE ddl_test");
    await denied(procedure,1044);
    results.push((await db.query(visible))[0]);
    await admin.query("GRANT SYSTEM_USER ON *.* TO " + account);
    await db.end();
    db = await connect("routine_creator");
    await db.query("DROP PROCEDURE protected_p");
    await grants();
    return results;
  } finally {
    await db?.end();
    await admin.query("SET GLOBAL automatic_sp_privileges=ON");
    await admin.query("SET GLOBAL log_bin_trust_function_creators=OFF");
    await admin.query("DROP PROCEDURE IF EXISTS protected_p");
    await admin.query("DROP PROCEDURE IF EXISTS creator_p");
    await admin.query("DROP FUNCTION IF EXISTS creator_f");
    await admin.query("DROP USER IF EXISTS " + account);
  }
}

export async function delegatedDefiners(admin, connect) {
  const creator = "'definer_editor'@'localhost'";
  const owner = "'delegated_owner'@'localhost'";
  const results = [];
  const procedure = (name, account) =>
    `CREATE DEFINER=${account} PROCEDURE ${name}() SELECT 7 AS v`;
  const delegated = procedure("owned_p",owner);
  const missing = procedure("absent_p","'absent_owner'@'localhost'");
  const protectedProc = procedure("system_p","'root'@'localhost'");
  const trigger = `CREATE DEFINER=${owner} TRIGGER delegated_tr BEFORE INSERT ON delegated_t
    FOR EACH ROW SET NEW.v=NEW.v+1`;
  let db;
  async function denied(sql, errno=1227) {
    await assert.rejects(db.query(sql), {errno}, sql);
    results.push(errno);
  }
  try {
    await admin.query("CREATE TABLE delegated_t(v INT)");
    await admin.query("CREATE USER " + creator);
    await admin.query("CREATE USER " + owner);
    await admin.query("GRANT CREATE ROUTINE, TRIGGER ON ddl_test.* TO " + creator);
    await admin.query("GRANT SELECT, UPDATE, TRIGGER ON ddl_test.delegated_t TO " + owner);
    await admin.query("SET GLOBAL log_bin_trust_function_creators=ON");
    db = await connect("definer_editor");
    await db.query(procedure("own_p",creator));
    await denied(delegated);
    await denied(trigger);
    await admin.query("GRANT SET_ANY_DEFINER ON *.* TO " + creator);
    await db.query(delegated);
    await denied("CALL owned_p()",1370);
    await admin.query("GRANT EXECUTE ON PROCEDURE ddl_test.owned_p TO " + owner);
    results.push((await db.query("CALL owned_p()"))[0][0]);
    await db.query(trigger);
    await admin.query("INSERT INTO delegated_t VALUES(4)");
    results.push((await admin.query("SELECT v FROM delegated_t"))[0]);
    await denied(missing);
    await denied(protectedProc);
    await admin.query("GRANT ALLOW_NONEXISTENT_DEFINER ON *.* TO " + creator);
    await db.query(missing);
    await denied("CALL absent_p()",1449);
    await admin.query("GRANT SYSTEM_USER ON *.* TO " + creator);
    await db.query(protectedProc);
    await admin.query("REVOKE SET_ANY_DEFINER ON *.* FROM " + creator);
    await denied(procedure("revoked_p",owner));
    results.push((await admin.query(`SELECT ROUTINE_NAME,DEFINER FROM information_schema.ROUTINES
      WHERE ROUTINE_SCHEMA='ddl_test' AND ROUTINE_NAME IN ('own_p','owned_p','absent_p','system_p')
      ORDER BY ROUTINE_NAME`))[0]);
    return results;
  } finally {
    await db?.end();
    await admin.query("SET GLOBAL log_bin_trust_function_creators=OFF");
    for (const name of ["own_p","owned_p","absent_p","system_p","revoked_p"]) {
      await admin.query("DROP PROCEDURE IF EXISTS " + name);
    }
    await admin.query("DROP TABLE IF EXISTS delegated_t");
    await admin.query("DROP USER IF EXISTS " + creator);
    await admin.query("DROP USER IF EXISTS " + owner);
  }
}
