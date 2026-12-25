import assert from "node:assert/strict";

export async function connectionLimits(admin, connect) {
  const account = "'quota_app'@'localhost'";
  const sessions = [];
  const query = async (client, sql) => (await client.query(sql))[0];
  const limits = client => query(client,
    "SELECT @@session.max_user_connections AS per_account, @@global.max_user_connections AS fallback");
  const open = async () => {
    const client = await connect("quota_app");
    sessions.push(client);
    return client;
  };
  async function rejected() {
    try {
      await open();
      throw Error("Connection limit not enforced");
    } catch (error) {
      if (!error.errno) throw error;
      return [error.errno, error.sqlState];
    }
  }
  const [[{ original }]] = await admin.query("SELECT @@global.max_user_connections AS original");
  try {
    await admin.query(`CREATE USER ${account} REQUIRE NONE WITH MAX_USER_CONNECTIONS 1 ACCOUNT UNLOCK`);
    await admin.query(`GRANT SELECT ON ddl_test.* TO ${account}`);
    const first = await open();
    const result = {
      metadata: await query(admin, "SELECT max_user_connections FROM mysql.user WHERE User='quota_app'"),
      initial: await limits(first),
      accountError: await rejected(),
    };
    await admin.query(`ALTER USER ${account} WITH MAX_USER_CONNECTIONS 0`);
    const second = await open();
    result.reset = await limits(first);
    await admin.query("SET GLOBAL max_user_connections=1");
    result.inherited = await limits(second);
    result.globalError = await rejected();
    await admin.query(`ALTER USER ${account} WITH MAX_USER_CONNECTIONS 3`);
    result.override = await limits(await open());
    return result;
  } finally {
    await Promise.allSettled(sessions.map(c => c.end()));
    await admin.query("SET GLOBAL max_user_connections=" + Number(original));
    await admin.query(`DROP USER IF EXISTS ${account}`);
  }
}

export async function hourlyLimits(admin, connect) {
  const account = "'quota_hourly'@'localhost'";
  const query = async (db, sql) => {
    try {
      const [result] = await db.query(sql);
      return Array.isArray(result) ? result : result.affectedRows;
    } catch (error) {
      if (!error.errno) throw error;
      return [error.errno, error.sqlState, error.message];
    }
  };
  const login = async () => {
    try {
      const db = await connect("quota_hourly");
      await db.end();
      return "ok";
    } catch (error) {
      if (!error.errno) throw error;
      return [error.errno, error.sqlState, error.message];
    }
  };
  const result = {};
  try {
    await admin.query("CREATE TABLE hourly_probe(id INT)");
    await admin.query(`CREATE USER ${account} WITH MAX_CONNECTIONS_PER_HOUR 2 MAX_QUERIES_PER_HOUR 3 MAX_UPDATES_PER_HOUR 1`);
    await admin.query(`GRANT SELECT,INSERT,UPDATE ON ddl_test.* TO ${account}`);
    result.metadata = await query(admin, "SELECT max_questions,max_updates,max_connections,max_user_connections FROM mysql.user WHERE User='quota_hourly'");
    const db = await connect("quota_hourly");
    try {
      result.select = await query(db, "SELECT 1 AS n");
      result.insert = await query(db, "INSERT INTO hourly_probe VALUES (1)");
      result.updateError = await query(db, "UPDATE hourly_probe SET id=id+1");
      result.queryError = await query(db, "SELECT 2 AS n");
      // MySQL checks hourly SQL quotas on COM_QUERY, even when the same
      // connection can still run prepared statements via COM_STMT_EXECUTE.
      result.preparedSelect = (await db.execute("SELECT ? AS n", [3]))[0];
      result.preparedInsert = (await db.execute("INSERT INTO hourly_probe VALUES (?)", [2]))[0].affectedRows;
      result.stillLimited = await query(db, "SELECT 4 AS n");
    } finally {
      await db.end();
    }
    result.reconnect = [await login(), await login()];
    await admin.query(`ALTER USER ${account} ACCOUNT UNLOCK`);
    result.unlock = await login();
    await admin.query(`ALTER USER ${account} IDENTIFIED BY ''`);
    result.password = await login();
    await admin.query("FLUSH PRIVILEGES");
    result.privileges = [await login(), await login()];
    await admin.query(`ALTER USER ${account} WITH MAX_CONNECTIONS_PER_HOUR 1`);
    result.alter = [await login(), await login()];
    await admin.query("FLUSH USER_RESOURCES");
    result.flush = [await login(), await login()];
    await admin.query(`ALTER USER ${account} WITH MAX_CONNECTIONS_PER_HOUR 0`);
    result.unlimited = [await login(), await login()];
    return result;
  } finally {
    await admin.query(`DROP USER IF EXISTS ${account}`);
    await admin.query("DROP TABLE IF EXISTS hourly_probe");
  }
}

export async function limitCases(reference, candidate, referenceConnect, candidateConnect) {
  const expected = await connectionLimits(reference, referenceConnect);
  assert.deepEqual(expected.accountError, [1226, "42000"]);
  assert.deepEqual(expected.globalError, [1203, "42000"]);
  const actual = await connectionLimits(candidate, candidateConnect);
  const cases = Object.keys(expected).map(key => ({
    name: "connection limits " + key, expected: expected[key], actual: actual[key],
  }));
  const expectedHourly = await hourlyLimits(reference, referenceConnect);
  assert.deepEqual(expectedHourly.updateError.slice(0, 2), [1226, "42000"]);
  assert.deepEqual(expectedHourly.queryError.slice(0, 2), [1226, "42000"]);
  assert.deepEqual(expectedHourly.preparedSelect, [{ n: 3 }]);
  assert.equal(expectedHourly.preparedInsert, 1);
  assert.deepEqual(expectedHourly.stillLimited, expectedHourly.queryError);
  assert.equal(expectedHourly.reconnect[0], "ok");
  assert.deepEqual(expectedHourly.reconnect[1].slice(0, 2), [1226, "42000"]);
  assert.deepEqual(expectedHourly.unlock, expectedHourly.reconnect[1]);
  assert.deepEqual(expectedHourly.password, expectedHourly.reconnect[1]);
  assert.deepEqual(expectedHourly.privileges, ["ok", "ok"]);
  assert.equal(expectedHourly.alter[0], "ok");
  assert.deepEqual(expectedHourly.alter[1].slice(0, 2), [1226, "42000"]);
  assert.equal(expectedHourly.flush[0], "ok");
  assert.deepEqual(expectedHourly.flush[1].slice(0, 2), [1226, "42000"]);
  assert.deepEqual(expectedHourly.unlimited, ["ok", "ok"]);
  const actualHourly = await hourlyLimits(candidate, candidateConnect);
  cases.push({name: "hourly resource limits", expected: expectedHourly, actual: actualHourly});
  return cases;
}
