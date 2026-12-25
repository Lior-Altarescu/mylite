import assert from "node:assert/strict";

// Connect without a default schema so the probe only tests account policy.
export async function passwordExpiration(admin, connect) {
  const account = "'expiry_test'@'localhost'";
  const policy = async () => (await admin.query(
    "SELECT password_expired,password_lifetime,account_locked FROM mysql.user WHERE User='expiry_test' AND Host='localhost'"
  ))[0][0];
  const alter = clause => admin.query("ALTER USER " + account + " " + clause);
  let existing, reset;
  try {
    await admin.query("CREATE USER " + account + " PASSWORD EXPIRE NEVER");
    const never = await policy();
    existing = await connect("expiry_test", []);
    await alter("PASSWORD EXPIRE INTERVAL 30 DAY");
    for (const days of [0, 65536]) {
      await assert.rejects(alter(`PASSWORD EXPIRE INTERVAL ${days} DAY`), {
        errno: 1525, sqlState: "HY000"
      });
    }
    const interval = await policy();
    await alter("PASSWORD EXPIRE DEFAULT");
    const inherited = await policy();
    await alter("PASSWORD EXPIRE");
    const expired = await policy();
    const active = (await existing.query("SELECT 1 AS n"))[0];
    await assert.rejects(connect("expiry_test", []), {errno:1862,sqlState:"HY000"});
    reset = await connect("expiry_test", ["CAN_HANDLE_EXPIRED_PASSWORDS"]);
    for (const sql of ["SELECT 1","SELECT CURRENT_USER()"]) {
      await assert.rejects(reset.query(sql), {errno:1820,sqlState:"HY000"});
    }
    await reset.query("ALTER USER USER() IDENTIFIED BY ''");
    const restored = (await reset.query("SELECT 2 AS n"))[0];
    const changed = await policy();
    await alter("PASSWORD EXPIRE");
    await alter("PASSWORD EXPIRE NEVER");
    const stillExpired = await policy();
    await alter("IDENTIFIED BY ''");
    const cleared = await policy();
    for (const sql of ["SET PASSWORD = ''", "SET PASSWORD FOR " + account + " = ''"]) {
      await reset.end();
      await alter("PASSWORD EXPIRE");
      reset = await connect("expiry_test", ["CAN_HANDLE_EXPIRED_PASSWORDS"]);
      await assert.rejects(reset.query("SELECT 1"), {errno:1820,sqlState:"HY000"});
      await reset.query(sql);
      assert.deepEqual((await reset.query("SELECT 2 AS n"))[0], restored);
      assert.equal((await policy()).password_expired, "N");
    }
    assert.equal(stillExpired.password_expired,"Y");
    assert.equal(cleared.password_expired,"N");
    return {never,interval,inherited,expired,active,restored,changed,stillExpired,cleared};
  } finally {
    await reset?.end();
    await existing?.end();
    await admin.query("DROP USER IF EXISTS " + account);
  }
}

// Run on an isolated server. Restore the inherited lifetime even on failure.
export async function passwordDefaults(admin) {
  const query = async sql => (await admin.query(sql))[0];
  const values = () => query(
    "SELECT @@global.default_password_lifetime AS days_value, @@disconnect_on_expired_password AS disconnect_value"
  );
  const [original] = await values();
  try {
    for (const name of ["default_password_lifetime", "disconnect_on_expired_password"]) {
      await assert.rejects(query("SELECT @@session." + name), {errno:1238, sqlState:"HY000"});
    }
    await assert.rejects(query("SET SESSION default_password_lifetime=1"), {errno:1229, sqlState:"HY000"});
    await assert.rejects(query("SET GLOBAL disconnect_on_expired_password=OFF"), {errno:1238, sqlState:"HY000"});
    for (const [requested, expected] of [[65536, 65535], [-1, 0]]) {
      await query("SET GLOBAL default_password_lifetime=" + requested);
      const [warning] = await query("SHOW WARNINGS");
      assert.equal(warning.Code, 1292);
      assert.equal(warning.Message, "Truncated incorrect default_password_lifetime value: '" + requested + "'");
      assert.equal((await values())[0].days_value, expected);
    }
    await query("SET GLOBAL default_password_lifetime=30");
    const changed = await values();
    const display = await query("SHOW VARIABLES LIKE 'disconnect_on_expired_password'");
    await query("SET GLOBAL default_password_lifetime=DEFAULT");
    return {original, changed, display, reset: await values()};
  } finally {
    await query("SET GLOBAL default_password_lifetime=" + Number(original.days_value));
  }
}

// Compare timestamps within one server, since each server has its own clock.
export async function passwordChangeMetadata(admin) {
  const account = "'expiry_stamp'@'localhost'";
  const read = async () => (await admin.query(
    "SELECT password_last_changed AS stamp, password_expired, password_lifetime " +
    "FROM mysql.user WHERE User='expiry_stamp' AND Host='localhost'"
  ))[0][0];
  const stamp = row => {
    assert.ok(row.stamp != null);
    const milliseconds = new Date(row.stamp).getTime();
    assert.ok(Number.isFinite(milliseconds));
    return milliseconds;
  };
  try {
    await admin.query("CREATE USER " + account);
    const created = stamp(await read());
    await admin.query("ALTER USER " + account + " PASSWORD EXPIRE INTERVAL 31 DAY");
    const policy = await read();
    assert.equal(stamp(policy), created);
    await admin.query("ALTER USER " + account + " PASSWORD EXPIRE");
    const expired = await read();
    assert.equal(stamp(expired), created);
    await admin.query("ALTER USER " + account + " IDENTIFIED BY ''");
    const reset = await read();
    assert.ok(stamp(reset) >= created);
    return [policy, expired, reset].map(row => [row.password_expired, row.password_lifetime]);
  } finally {
    await admin.query("DROP USER IF EXISTS " + account);
  }
}

// Include an empty result to catch field packets inferred from the first row.
export async function accountFields(admin, { dateStrings = false } = {}) {
  const account = "'expiry_fields'@'localhost'";
  const sql = "SELECT password_last_changed AS stamp, password_lifetime, " +
    "Password_reuse_history, Password_reuse_time, Password_require_current, password_expired, account_locked, User_attributes, User, Host, plugin, max_questions, " +
    "max_updates, max_connections, max_user_connections, ssl_type, ssl_cipher, " +
    "x509_issuer, x509_subject, Select_priv, Insert_priv, Update_priv, Delete_priv " +
    "FROM mysql.user AS u WHERE User=? AND Host='localhost'";
  const output = [];
  try {
    await admin.query("CREATE USER " + account + " PASSWORD EXPIRE INTERVAL 42 DAY");
    for (const method of ["query", "execute"]) {
      for (const user of ["expiry_fields", "expiry_fields_absent"]) {
        const [rows, fields] = await admin[method](sql, [user]);
        assert.equal(rows.length, user === "expiry_fields" ? 1 : 0);
        if (rows.length) {
          if (dateStrings) {
            assert.match(rows[0].stamp, /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/);
          } else {
            assert.ok(rows[0].stamp instanceof Date);
            assert.ok(Number.isFinite(rows[0].stamp.getTime()));
          }
          assert.equal(rows[0].password_lifetime, 42);
        }
        output.push(fields.map(f => [
          f.name, f.orgName, f.table, f.orgTable, f.schema, f.columnType,
          f.columnLength, f.flags, f.decimals, f.characterSet
        ]));
      }
    }
    for (const fields of output.slice(1)) assert.deepEqual(fields, output[0]);
    return output[0];
  } finally {
    await admin.query("DROP USER IF EXISTS " + account);
  }
}

// Reconnect after each grant so global privileges are active on both servers.
export async function passwordPolicyPrivileges(admin, connect) {
  const account = "'expiry_operator'@'localhost'";
  const lifetime = "default_password_lifetime";
  const disconnect = "disconnect_on_expired_password";
  const [[{ original }]] = await admin.query("SELECT @@global.default_password_lifetime AS original");
  const saved = async () => (await admin.query(
    "SELECT VARIABLE_NAME, VARIABLE_VALUE FROM performance_schema.persisted_variables " +
    "WHERE VARIABLE_NAME IN ('default_password_lifetime','disconnect_on_expired_password') ORDER BY VARIABLE_NAME"
  ))[0];
  assert.deepEqual(await saved(), []);
  const denied = (client, sql, errno) =>
    assert.rejects(client.query(sql), {errno, sqlState: "42000"});
  let client;
  try {
    await admin.query("CREATE USER " + account);
    client = await connect("expiry_operator");
    await denied(client, "SET PERSIST_ONLY " + lifetime + "=15", 3630);
    await denied(client, "SET PERSIST " + lifetime + "=10", 1227);
    await admin.query("SET PERSIST_ONLY " + disconnect + "=OFF");
    await denied(client, "RESET PERSIST " + disconnect, 3630);
    await client.end();
    await admin.query("GRANT SYSTEM_VARIABLES_ADMIN ON *.* TO " + account);
    client = await connect("expiry_operator");
    await denied(client, "SET PERSIST_ONLY " + lifetime + "=15", 3630);
    await denied(client, "RESET PERSIST " + disconnect, 3630);
    await client.query("SET PERSIST " + lifetime + "=10");
    const applied = await saved();
    await client.query("RESET PERSIST " + lifetime);
    await client.end();
    await admin.query("GRANT PERSIST_RO_VARIABLES_ADMIN ON *.* TO " + account);
    client = await connect("expiry_operator");
    await client.query("RESET PERSIST " + disconnect);
    await client.query("SET PERSIST_ONLY " + disconnect + "=ON");
    await client.query("SET PERSIST_ONLY " + lifetime + "=15");
    const staged = await saved();
    const [[{ active }]] = await admin.query("SELECT @@global.default_password_lifetime AS active");
    return {applied, staged, active};
  } finally {
    await client?.end();
    await admin.query("RESET PERSIST IF EXISTS " + lifetime);
    await admin.query("RESET PERSIST IF EXISTS " + disconnect);
    await admin.query("SET GLOBAL default_password_lifetime=" + Number(original));
    await admin.query("DROP USER IF EXISTS " + account);
  }
}

// This case uses an empty synthetic credential on disposable servers only.
export async function requireCurrentPassword(admin, connect) {
  const account = "'current_test'@'localhost'";
  const policy = async () => (await admin.query(
    "SELECT Password_require_current AS policy FROM mysql.user WHERE User='current_test' AND Host='localhost'"
  ))[0][0].policy;
  const [[{ inherited }]] = await admin.query("SELECT @@global.password_require_current AS inherited");
  let client;
  try {
    await assert.rejects(admin.query("SELECT @@session.password_require_current"), {errno:1238, sqlState:"HY000"});
    await assert.rejects(admin.query("SET SESSION password_require_current=ON"), {errno:1229, sqlState:"HY000"});
    await admin.query("CREATE USER " + account + " PASSWORD REQUIRE CURRENT");
    await assert.rejects(admin.query("ALTER USER " + account + " IDENTIFIED BY '' REPLACE ''"), {errno:3893, sqlState:"HY000"});
    const required = await policy();
    client = await connect("current_test");
    for (const sql of ["ALTER USER USER() IDENTIFIED BY ''", "SET PASSWORD = ''"]) {
      await assert.rejects(client.query(sql), {errno:3892, sqlState:"HY000"});
      await client.query(sql + " REPLACE ''");
    }
    await admin.query("ALTER USER " + account + " PASSWORD REQUIRE CURRENT OPTIONAL");
    const optional = await policy();
    await admin.query("SET GLOBAL password_require_current=ON");
    await assert.rejects(client.query("SET PASSWORD = '' REPLACE 'incorrect'"), {errno:3891, sqlState:"HY000"});
    await client.query("SET PASSWORD = ''");
    await admin.query("ALTER USER " + account + " PASSWORD REQUIRE CURRENT DEFAULT");
    const restored = await policy();
    await assert.rejects(client.query("SET PASSWORD = ''"), {errno:3892, sqlState:"HY000"});
    await client.query("SET PASSWORD = '' REPLACE ''");
    return {inherited, required, optional, restored};
  } finally {
    await admin.query("SET GLOBAL password_require_current=" + Number(inherited));
    await client?.end();
    await admin.query("DROP USER IF EXISTS " + account);
  }
}

// Disposable synthetic account, independent of the test server's admin login.
export async function passwordReusePolicy(admin) {
  const account = "'history_test'@'localhost'";
  const policy = async () => (await admin.query(
    "SELECT Password_reuse_history, Password_reuse_time FROM mysql.user WHERE User='history_test' AND Host='localhost'"
  ))[0][0];
  const alter = clause => admin.query("ALTER USER " + account + " " + clause);
  const change = password => admin.query("ALTER USER " + account + " IDENTIFIED BY ?", [password]);
  const conflict = {errno:3638, sqlState:"HY000"};
  const [[defaults]] = await admin.query(
    "SELECT @@global.password_history AS history_count, @@global.password_reuse_interval AS days_value"
  );
  try {
    await admin.query("CREATE USER " + account + " IDENTIFIED BY 'fixture-one' PASSWORD HISTORY 2 PASSWORD REUSE INTERVAL 0 DAY");
    const count = async () => (await admin.query(
      "SELECT COUNT(*) AS n FROM mysql.password_history WHERE User='history_test' AND Host='localhost'"
    ))[0][0].n;
    const limited = await policy();
    assert.equal(await count(), 1);
    await assert.rejects(change("fixture-one"), conflict);
    await change("fixture-two");
    await assert.rejects(change("fixture-one"), conflict);
    assert.equal(await count(), 2);
    await change("fixture-three");
    assert.equal(await count(), 2);
    await change("fixture-one");
    await alter("PASSWORD HISTORY DEFAULT PASSWORD REUSE INTERVAL DEFAULT");
    const inherited = await policy();
    assert.equal(await count(), 2);
    await alter("PASSWORD HISTORY 0 PASSWORD REUSE INTERVAL 7 DAY");
    await change("fixture-four");
    await change("fixture-five");
    await assert.rejects(change("fixture-four"), conflict);
    const interval = await policy();
    assert.equal(await count(), 4);
    await alter("ACCOUNT LOCK PASSWORD HISTORY 3 PASSWORD REQUIRE CURRENT");
    const combined = await policy();
    await alter("PASSWORD HISTORY 65536 PASSWORD REUSE INTERVAL 65536 DAY");
    return {defaults, limited, inherited, interval, combined, maximum: await policy()};
  } finally {
    await admin.query("DROP USER IF EXISTS " + account);
  }
}

export async function passwordReuseDefaults(admin) {
  const account = "'history_default'@'localhost'";
  const settings = ["password_history", "password_reuse_interval"];
  const read = async name => (await admin.query("SELECT @@global." + name + " AS n"))[0][0].n;
  const original = await Promise.all(settings.map(read));
  const observations = [];
  try {
    for (const name of settings) {
      await assert.rejects(admin.query("SELECT @@session." + name), {errno:1238, sqlState:"HY000"});
      await assert.rejects(admin.query("SET SESSION " + name + "=1"), {errno:1229, sqlState:"HY000"});
      for (const n of [65536, 4294967296, -1]) {
        await admin.query("SET GLOBAL " + name + "=" + n);
        const [warnings] = await admin.query("SHOW WARNINGS");
        observations.push([name, await read(name), warnings.map(row => row.Code)]);
      }
      await admin.query("SET GLOBAL " + name + "=DEFAULT");
    }
    await admin.query("SET GLOBAL password_history=2");
    await admin.query("CREATE USER " + account + " IDENTIFIED BY 'first-fixture'");
    const change = value => admin.query("ALTER USER " + account + " IDENTIFIED BY ?", [value]);
    await change("second-fixture");
    await assert.rejects(change("first-fixture"), {errno:3638, sqlState:"HY000"});
    await admin.query("SET GLOBAL password_history=1");
    await change("first-fixture");
    await admin.query("SET GLOBAL password_reuse_interval=1");
    await change("third-fixture");
    await assert.rejects(change("first-fixture"), {errno:3638, sqlState:"HY000"});
    return observations;
  } finally {
    await admin.query("DROP USER IF EXISTS " + account);
    for (const [i, name] of settings.entries()) {
      await admin.query("SET GLOBAL " + name + "=" + Number(original[i]));
    }
  }
}

// Exercise account configuration independently of the login counter.
export async function passwordLockSettings(admin) {
  const account = "'lock_settings'@'localhost'";
  const alter = clause => admin.query("ALTER USER " + account + " " + clause);
  const read = async () => (await admin.query(
    "SELECT account_locked, User_attributes FROM mysql.user WHERE User='lock_settings' AND Host='localhost'"
  ))[0][0];
  try {
    await admin.query("CREATE USER " + account);
    const settings = [await read()];
    for (const clause of [
      "FAILED_LOGIN_ATTEMPTS 3", "PASSWORD_LOCK_TIME 2", "PASSWORD_LOCK_TIME UNBOUNDED",
      "ACCOUNT LOCK FAILED_LOGIN_ATTEMPTS 4", "ACCOUNT UNLOCK",
      "FAILED_LOGIN_ATTEMPTS 0 PASSWORD_LOCK_TIME 0"
    ]) {
      await alter(clause);
      settings.push(await read());
    }
    for (const key of ["FAILED_LOGIN_ATTEMPTS", "PASSWORD_LOCK_TIME"]) {
      await assert.rejects(alter(key + " 32768"), {errno:1525, sqlState:"HY000"});
    }
    assert.deepEqual(await read(), settings[0]);
    return settings;
  } finally {
    await admin.query("DROP USER IF EXISTS " + account);
  }
}

// Compare account comments, merged user attributes and password-lock metadata.
export async function userMetadata(admin) {
  const account = "'metadata_test'@'localhost'";
  const read = async () => ({
    user: (await admin.query(
      "SELECT User_attributes FROM mysql.user WHERE User='metadata_test' AND Host='localhost'"
    ))[0][0],
    attributes: (await admin.query(
      "SELECT USER, HOST, ATTRIBUTE FROM information_schema.USER_ATTRIBUTES WHERE USER='metadata_test' AND HOST='localhost'"
    ))[0],
  });
  try {
    await admin.query("CREATE USER " + account);
    const states = [await read()];
    await admin.query("ALTER USER " + account + " COMMENT 'abc'");
    states.push(await read());
    await admin.query("ALTER USER " + account + " ATTRIBUTE '{\"x\":1}'");
    states.push(await read());
    await admin.query("ALTER USER " + account + " ATTRIBUTE '{\"comment\":null,\"x\":null}'");
    states.push(await read());
    await admin.query("ALTER USER " + account + " COMMENT ''");
    states.push(await read());
    await admin.query("ALTER USER " + account + " FAILED_LOGIN_ATTEMPTS 1");
    states.push(await read());
    return states;
  } finally {
    await admin.query("DROP USER IF EXISTS " + account);
  }
}

// Exercise account lists as atomic operations with shared options.
export async function multipleAccounts(admin) {
  const a = "'multi_account_a'@'localhost'";
  const b = "'multi_account_b'@'localhost'";
  const duplicate = "'multi_account_existing'@'localhost'";
  const atomicTarget = "'multi_account_atomic'@'localhost'";
  const missing = "'multi_account_missing'@'localhost'";
  const read = async () => ({
    accounts: (await admin.query(
      "SELECT User, Host, account_locked, max_questions, max_updates, max_connections, max_user_connections, User_attributes " +
      "FROM mysql.user WHERE User IN ('multi_account_a','multi_account_b','multi_account_existing','multi_account_atomic') ORDER BY User"
    ))[0],
    attributes: (await admin.query(
      "SELECT USER, HOST, ATTRIBUTE FROM information_schema.USER_ATTRIBUTES " +
      "WHERE USER IN ('multi_account_a','multi_account_b','multi_account_existing','multi_account_atomic') ORDER BY USER"
    ))[0],
  });
  const conflict = {errno: 1396, sqlState: "HY000"};
  try {
    await admin.query("CREATE USER " + duplicate);
    await assert.rejects(
      admin.query("CREATE USER " + atomicTarget + ", " + duplicate),
      conflict,
    );
    const afterCreateFailure = await read();
    assert.equal(afterCreateFailure.accounts.some(row => row.User === "multi_account_atomic"), false);

    await admin.query(
      "CREATE USER " + a + ", " + b +
      " WITH MAX_QUERIES_PER_HOUR 17 " +
      "MAX_UPDATES_PER_HOUR 9 MAX_CONNECTIONS_PER_HOUR 20 MAX_USER_CONNECTIONS 3 " +
      " ACCOUNT LOCK FAILED_LOGIN_ATTEMPTS 2 COMMENT 'shared'"
    );
    const created = await read();
    await admin.query("ALTER USER " + a + ", " + b + " ATTRIBUTE '{\"kind\":\"batch\"}'");
    const attributed = await read();
    await assert.rejects(
      admin.query("ALTER USER " + a + ", " + missing + " ACCOUNT UNLOCK"),
      conflict,
    );
    const afterAlterFailure = await read();
    assert.deepEqual(afterAlterFailure, attributed);
    await admin.query(
      "ALTER USER " + a + ", " + b +
      " WITH MAX_QUERIES_PER_HOUR 27 MAX_UPDATES_PER_HOUR 11 " +
      "MAX_CONNECTIONS_PER_HOUR 30 MAX_USER_CONNECTIONS 4 ACCOUNT UNLOCK COMMENT 'updated'"
    );
    const updated = await read();
    await admin.query("ALTER USER " + a + ", " + b + " ATTRIBUTE '{\"source\":\"alter\"}'");
    const altered = await read();
    await assert.rejects(
      admin.query("DROP USER " + a + ", " + missing),
      conflict,
    );
    const afterDropFailure = await read();
    assert.deepEqual(afterDropFailure, altered);
    await admin.query("DROP USER " + a + ", " + b + ", " + duplicate);
    const cleaned = await read();
    assert.deepEqual(cleaned, {accounts: [], attributes: []});
    return {created, afterCreateFailure, attributed, afterAlterFailure, updated, altered, afterDropFailure, cleaned};
  } finally {
    await admin.query("DROP USER IF EXISTS " + a + ", " + b + ", " + duplicate + ", " + atomicTarget + ", " + missing);
  }
}

export async function attributePatches(admin) {
  const account = "'patch_test'@'localhost'";
  const sql = "SELECT USER, HOST, ATTRIBUTE FROM information_schema.USER_ATTRIBUTES WHERE USER=?";
  const states = [];
  const read = async () => {
    const [rows, fields] = await admin.execute(sql, ["patch_test"]);
    states.push([rows, fields.map(f => [f.name, f.columnType, f.columnLength, f.flags, f.characterSet])]);
  };
  try {
    await admin.query("CREATE USER " + account + " ATTRIBUTE ?", [
      JSON.stringify({ a: null, nested: { b: 1, c: 2 }, list: [0, 1] }),
    ]);
    await read();
    await admin.query("ALTER USER " + account + " ATTRIBUTE ?", [
      JSON.stringify({ nested: { b: null, k: "ok" }, list: [3] }),
    ]);
    await read();
    for (const suffix of ["ATTRIBUTE '[]'", "ATTRIBUTE 'abc'", "COMMENT 'x' ATTRIBUTE '{}'"]) {
      await assert.rejects(admin.query("ALTER USER " + account + " " + suffix), error => {
        states.push([error.errno, error.sqlState]);
        return true;
      });
    }
    await read();
    return states;
  } finally {
    await admin.query("DROP USER IF EXISTS " + account);
  }
}
