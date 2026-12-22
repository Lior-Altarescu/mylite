// Run only against the disposable, private sockets from standalone.sh.
import { resolve } from "node:path";
import { randomBytes } from "node:crypto";
import assert from "node:assert/strict";
import { MyLiteDBServer } from "mylitedb/server";
const { default: mysql } = await import(resolve(process.argv[3]));
for (const release of ["8.4.10", "9.7.4", "26.7.0", "26.10.0"]) {
  const version = release.slice(0, release.lastIndexOf("."));
  const server = await MyLiteDBServer.start({
    version,
    executable: process.argv[4],
  });
  const options = {
    socketPath: resolve(process.argv[2], release + ".s"),
    user: "root",
  };
  const clients = [];
  const open = async (options) => {
    const c = await mysql.createConnection(options);
    clients.push(c);
    return c;
  };
  try {
    const ref = await open(options),
      db = await open(server.connectionOptions);
    const run = async (c, sql) => {
      try {
        const [r] = await c.query(sql);
        return Array.isArray(r) ? r : r.affectedRows;
      } catch (e) {
        return [e.errno, e.sqlState];
      }
    };
    const pwd = randomBytes(12).toString("hex");
    const account = "'fixture'@'localhost'";
    const cases = [
      "SELECT VERSION() AS v",
      "CREATE DATABASE IF NOT EXISTS server_test",
      "USE server_test",
      "CREATE TABLE t(id INT PRIMARY KEY)",
      "INSERT INTO t VALUES(1)",
      "START TRANSACTION",
      "INSERT INTO t VALUES(2)",
      "ROLLBACK",
      "SELECT * FROM t",
      "ALTER TABLE t ADD COLUMN label VARCHAR(20)",
      "UPDATE t SET label='kept' WHERE id=1",
      "SELECT id,label FROM server_test.t",
      "SELECT TABLE_NAME FROM information_schema.TABLES WHERE TABLE_SCHEMA='server_test'",
      "SELECT COLUMN_NAME FROM information_schema.COLUMNS WHERE TABLE_SCHEMA='server_test' ORDER BY ORDINAL_POSITION",
      "SELECT INDEX_NAME FROM information_schema.STATISTICS WHERE TABLE_SCHEMA='server_test'",
      "SELECT COLUMN_NAME FROM information_schema.KEY_COLUMN_USAGE WHERE TABLE_SCHEMA='server_test'",
      "CREATE VIEW v AS SELECT id FROM t",
      "SELECT TABLE_NAME FROM information_schema.VIEWS WHERE TABLE_SCHEMA='server_test'",
      "DROP VIEW v",
      "SHOW GLOBAL VARIABLES LIKE 'read_only'",
      "SET GLOBAL sync_binlog=7",
      "SELECT @@global.sync_binlog AS n",
      "SET GLOBAL sync_binlog=1",
      "SET GLOBAL read_only=ON",
      "SELECT @@global.read_only AS ro",
      "SET GLOBAL read_only=OFF",
      "SHOW REPLICA STATUS",
      "SHOW REPLICAS",
      `CREATE USER ${account} IDENTIFIED BY '${pwd}'`,
      `GRANT SELECT ON server_test.* TO ${account}`,
      `SHOW GRANTS FOR ${account}`,
      "SELECT User,Host,plugin,account_locked FROM mysql.user WHERE User='fixture'",
      "SELECT PRIVILEGE_TYPE,IS_GRANTABLE FROM information_schema.SCHEMA_PRIVILEGES WHERE TABLE_SCHEMA='server_test'",
      `GRANT UPDATE ON server_test.t TO ${account} WITH GRANT OPTION`,
      "SELECT TABLE_NAME,PRIVILEGE_TYPE,IS_GRANTABLE FROM information_schema.TABLE_PRIVILEGES WHERE TABLE_SCHEMA='server_test'",
      `ALTER USER ${account} ACCOUNT LOCK`,
      "SELECT account_locked FROM mysql.user WHERE User='fixture'",
      `ALTER USER ${account} ACCOUNT UNLOCK`,
      "FLUSH PRIVILEGES",
      `ALTER USER ${account} IDENTIFIED BY '${pwd}a'`,
      `REVOKE SELECT ON server_test.* FROM ${account}`,
      "CREATE ROLE 'report'",
      "GRANT SELECT ON server_test.* TO 'report'",
      "GRANT 'report' TO 'root'@'localhost'",
      "SET DEFAULT ROLE 'report' TO 'root'@'localhost'",
      "SET ROLE DEFAULT",
      "SELECT CURRENT_ROLE() AS role_name",
      "SELECT * FROM information_schema.enabled_roles",
      "SELECT * FROM mysql.role_edges WHERE FROM_USER='report'",
      "SELECT * FROM mysql.default_roles WHERE DEFAULT_ROLE_USER='report'",
      "SET ROLE NONE",
      "DROP ROLE 'report'",
      `GRANT PROCESS ON *.* TO ${account}`,
      "SELECT PRIVILEGE_TYPE,IS_GRANTABLE FROM information_schema.USER_PRIVILEGES WHERE GRANTEE LIKE '%fixture%'",
      `DROP USER ${account}`,
      "SELECT COUNT(*) AS n FROM mysql.user WHERE User='fixture'",
      "SELECT COUNT(*) AS n FROM information_schema.PROCESSLIST WHERE ID=CONNECTION_ID()",
      "SELECT COUNT(*) AS n FROM performance_schema.threads WHERE PROCESSLIST_ID=CONNECTION_ID()",
      "SELECT COUNT(*) AS n FROM information_schema.INNODB_TRX WHERE trx_mysql_thread_id=CONNECTION_ID()",
      "SHOW GLOBAL STATUS LIKE 'Threads_running'",
      "SHOW GLOBAL VARIABLES WHERE Variable_name = 'read_only'",
      "SELECT VARIABLE_VALUE FROM performance_schema.global_variables WHERE VARIABLE_NAME='read_only'",
      "SHOW GLOBAL VARIABLES LIKE 'sync_binlog'",
      "SELECT @@global.max_connections AS n",
      "SELECT @@session.innodb_lock_wait_timeout AS n",
      "SELECT @@session.lock_wait_timeout AS l, @@global.wait_timeout AS w, @@max_connect_errors AS m, @@connect_timeout AS c, @@net_read_timeout AS r, @@net_write_timeout AS n",
      "SET SESSION lock_wait_timeout=12",
      "SET GLOBAL max_user_connections=7",
      "SELECT @@global.max_user_connections AS n",
      "SET GLOBAL max_user_connections=0",
      "SET SESSION wait_timeout=300",
      "SELECT @@lock_wait_timeout AS l,@@wait_timeout AS w,@@global.wait_timeout AS g",
      "SET SESSION max_execution_time=25",
      "SELECT SLEEP(0.2) AS n",
      "SET SESSION max_execution_time=20000",
      "SELECT @@session.max_execution_time AS ms",
      "SET PERSIST max_connections=500",
      "SET PERSIST_ONLY max_connections=510",
      "SELECT @@global.max_connections AS n",
      "SELECT VARIABLE_NAME,VARIABLE_VALUE FROM performance_schema.persisted_variables WHERE VARIABLE_NAME='max_connections'",
      "RESET PERSIST IF EXISTS \`max_connections\`",
      "SELECT VARIABLE_NAME,VARIABLE_VALUE FROM performance_schema.persisted_variables WHERE VARIABLE_NAME='max_connections'",
      "SET GLOBAL max_connections=151",
      "LOCK TABLES t WRITE",
      "UNLOCK TABLES",
      "ANALYZE TABLE t",
      "SET SESSION innodb_lock_wait_timeout=3",
      "SHOW SESSION VARIABLES LIKE 'innodb_lock_wait_timeout'",
      "SELECT VARIABLE_VALUE FROM performance_schema.session_variables WHERE VARIABLE_NAME='innodb_lock_wait_timeout'",
      "SELECT VARIABLE_VALUE FROM performance_schema.global_variables WHERE VARIABLE_NAME='innodb_lock_wait_timeout'",
      "SELECT VARIABLE_VALUE FROM performance_schema.session_status WHERE VARIABLE_NAME='Com_delete'",
      "SELECT @@session.innodb_lock_wait_timeout AS n, @@global.innodb_lock_wait_timeout AS g",
      "SELECT GTID_SUBSET('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa:1-3','aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa:1-2:3-9') AS ok",
      "SELECT GTID_SUBTRACT('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa:1-9','aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa:3-4:8') AS result",
      "DELETE FROM t WHERE id=1",
      "CREATE TABLE widths (small_col TINYTEXT,medium_col MEDIUMTEXT,large_col LONGTEXT)",
      "INSERT INTO widths VALUES ('abc','xy','longer')",
      "SELECT small_col,medium_col,large_col FROM widths",
      "SELECT DATA_TYPE FROM information_schema.COLUMNS WHERE TABLE_SCHEMA='server_test' AND TABLE_NAME='widths' ORDER BY ORDINAL_POSITION",
      "DROP DATABASE server_test",
    ];
    let failed = 0;
    for (const sql of cases) {
      const expected = await run(ref, sql),
        actual = await run(db, sql);
      try {
        assert.deepEqual(actual, expected);
        assert.ok(!Array.isArray(expected) || typeof expected[0] !== "number");
      } catch {
        console.log(release, sql.split(" IDENTIFIED")[0], actual, expected);
        failed++;
      }
    }
    console.log(
      release,
      cases.length - failed,
      "/",
      cases.length,
      "server checks",
    );
    if (failed) process.exitCode = 1;
  } finally {
    await Promise.all(clients.map((c) => c.end()));
    await server.stop();
  }
}
