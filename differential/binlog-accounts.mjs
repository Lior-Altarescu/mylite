import assert from "node:assert/strict";
import mysql from "mysql2/promise";

// The source and receiving server are disposable fixtures. Probe actual
// access with the replicated user rather than comparing password strings.
export async function createAccounts(source, password) {
  await source.query("CREATE USER 'log_member'@'localhost' IDENTIFIED BY ? ACCOUNT LOCK", [password]);
  await source.query("ALTER USER 'log_member'@'localhost' IDENTIFIED WITH caching_sha2_password BY ? WITH MAX_USER_CONNECTIONS 3 ACCOUNT UNLOCK", [password + "-changed"]);
  await source.query("CREATE ROLE 'log_read'");
  await source.query("GRANT SELECT ON ddl_test.* TO 'log_read'");
  await source.query("GRANT 'log_read' TO 'log_member'@'localhost'");
  await source.query("SET DEFAULT ROLE ALL TO 'log_member'@'localhost'");
  await source.query("GRANT INSERT ON ddl_test.* TO 'log_member'@'localhost'");
  await source.query("REVOKE INSERT ON ddl_test.* FROM 'log_member'@'localhost'");
  await source.query("GRANT SELECT (id,qty) ON ddl_test.inventory_log TO 'log_member'@'localhost'");
  await source.query("REVOKE SELECT(qty) ON ddl_test.inventory_log FROM 'log_member'@'localhost'");
  await source.query("CREATE USER 'log_empty'@'localhost' IDENTIFIED BY '' ACCOUNT LOCK");
  await source.query("DROP USER 'log_empty'@'localhost'");
}

export async function verifyAccounts(socketPath, password) {
  const options = {socketPath, user:"log_member", database:"ddl_test"};
  await assert.rejects(mysql.createConnection({...options, password}), {errno:1045});
  const c = await mysql.createConnection({...options, password:password + "-changed"});
  try {
    const [rows] = await c.query("SELECT qty FROM inventory_log");
    assert.deepEqual(rows,[{qty:8}]);
    await assert.rejects(c.query("INSERT INTO inventory_log VALUES(100,10)"), {errno:1142});
    await c.query("SET ROLE NONE");
    assert.deepEqual((await c.query("SELECT id FROM inventory_log"))[0],[{id:1}]);
    await assert.rejects(c.query("SELECT qty FROM inventory_log"), {errno:1143});
  } finally {
    await c.end();
  }
}
