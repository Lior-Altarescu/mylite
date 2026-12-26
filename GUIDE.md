# mylitedb user guide

[Overview and installation](README.md) · [Compatibility and test results](COMPATIBILITY.md)

## Quick start

Run from this directory. The included builds were tested with Node.js 26 and Chromium.

```sh
node demo.mjs
node verify.mjs
node bench.mjs
```

The demo applies an UPDATE and a DELETE to a branch and runs a grouped LEFT JOIN on both copies. The original keeps both of Ada's orders totaling 35 and Lin's order totaling 17. The branch shows Ada's new total of 40 and Lin with zero orders.

```js
import { MyLiteDB } from './index.mjs';

const db = new MyLiteDB();
db.query('CREATE TABLE stock (sku VARCHAR(20) PRIMARY KEY, qty INT NOT NULL DEFAULT 0)');
db.query('INSERT INTO stock (sku, qty) VALUES (?, ?)', ['pen', 12]);

const sale = db.fork();
sale.query('UPDATE stock SET qty = qty - ? WHERE sku = ?', [3, 'pen']);
console.log(sale.query('SELECT * FROM stock').rows); // [{ sku: 'pen', qty: 9 }]
console.log(db.query('SELECT * FROM stock').rows);   // [{ sku: 'pen', qty: 12 }]
sale.close();
db.close();
```

For a browser, serve the directory over HTTP with the WASM MIME type application/wasm. Run this in a module on that origin.

```js
import { initMyLiteDB } from './browser.mjs';
import { scenario } from './scenario.mjs';
const MyLiteDB = await initMyLiteDB();
console.log(scenario(MyLiteDB));
```

Call close() once per instance. A child can outlive its parent. Each query accepts one statement and optional positional parameters. Use strings, safe integers, booleans or null. Bind precise decimal column values as strings. SELECT returns rows as objects. Give duplicate output columns different aliases. INSERT returns affectedRows and insertId. UPDATE returns matched affectedRows and changedRows. DELETE returns affectedRows.

## Prepared statements

The Rust engine caches the parsed command on the current session. Parameter values are bound separately. The Rust methods are `prepare`, `parameter_count`, `execute_prepared` and `release`. Node and browser callers can use this API.

```js
const lookup = db.prepare('SELECT name FROM users WHERE id = ?');
try {
  console.log(lookup.execute([1]).rows);
  console.log(lookup.execute([2]).rows);
} finally {
  lookup.close();
}
```

Use a separate handle for each session. Reset clears handles and user variables. The SQL subset also accepts PREPARE from a string literal, SET @variable, EXECUTE USING and DEALLOCATE PREPARE.

## Connect a MySQL driver

The optional Rust executable hosts a fresh in-memory database inside its own process. This process shares committed changes between socket connections. An embedded mylitedb instance runs separately. The packaged executable targets Linux x86-64. Build from source on a compatible Unix host with the following command.

```sh
cargo build --release --locked --manifest-path wire/Cargo.toml
```

Start the packaged build from this directory. Give it a new directory under a trusted parent. On Linux keep the full socket path under 108 bytes. It creates that directory with mode 0700 and prints the socket path.

```sh
./bin/mylite-wire "$PWD/test-socket" 26.10
```

With mysql2 installed, use a second terminal in the same directory.

```js
import mysql from 'mysql2/promise';
const connection = await mysql.createConnection({
  socketPath: process.cwd() + '/test-socket/mysql.sock',
  database: 'ddl_test',
  user: 'test',
  charset: 'utf8mb4',
  flags: '-IGNORE_SPACE',
});
try {
  await connection.query('CREATE TABLE items (id INT PRIMARY KEY, label VARCHAR(32))');
  await connection.execute('INSERT INTO items VALUES (?, ?)', [1, 'coffee']);
  const [rows] = await connection.execute('SELECT label FROM items WHERE id=?', [1]);
  console.log(rows);
} finally {
  await connection.end();
}
```

Stop the process with Ctrl+C. This discards its database. Remove the leftover socket and directory before reusing that path.

```sh
rm test-socket/mysql.sock
rmdir test-socket
```

Use only with trusted local tests. The Unix directory permissions control access. The server accepts passwordless connections and does not verify usernames. TCP uses the separate authenticated mode below. Keep the Unix socket private. Each connection has its own prepared statements and transaction. The current source build accepts classic protocol requests up to 64 MiB, including continued packets. It supports zlib compression, read-only prepared cursors and streamed UTF-8 parameters. Cursor results are materialized in memory. Complete type metadata, arbitrary binary parameters and general ORM compatibility remain open.

## TCP test servers

Run `npm install -D mylitedb@0.1.0-rc.10 mysql2` for this release. Use `mylitedb@latest` or `mylitedb@next` to follow an npm channel. These entry points run in Node. Native builds are included for Linux and macOS on x64 and arm64, plus Windows x64. The integration suite ran on Linux x64, native Windows x64, and Linux ARM64 under QEMU. Both macOS binaries were cross-compiled and still need a macOS runtime check. To build locally, run `cargo build --release --locked --manifest-path wire/Cargo.toml` and pass the output path as `executable`.

```js
import { MyLiteDBServer } from "mylitedb/server";

let server;
beforeAll(async () => {
  server = await MyLiteDBServer.start({ version: "8.4", port: 0, database: "app" });
  await server.query("CREATE TABLE t(id INT PRIMARY KEY)");
});
afterAll(async () => { await server?.stop(); });
```

- Pass `server.connectionOptions` to the application under test. The default administrative user is `root`. Omitting `password` generates a random password. An explicit `password: ""` allows passwordless access for local test fixtures. Keep options out of logs. The child reads configuration on standard input.
- `server.query(sql, params)` reuses one connection and returns rows or a result header. Use `await server.connect(options)` to open an independent mysql2 connection and call `end()` when finished.
- For trusted SQL scripts, use `const c = await server.connect({ multipleStatements: true })` and `await c.query(sql)`. Results follow statement order. Execution stops at the first error and earlier commits remain. Keep this option disabled for untrusted input.
- `MyLiteDBCluster.start({ replicas: 2 })` from `mylitedb/cluster` starts one primary and two replicas. Pass `coPrimary: true` for a writable first replica. This uses one replica slot, so `replicas: 1` makes a pair and `replicas: 2` adds one read-only replica. The maximum replica count is 32. Stopping any node ends the shared process.
- `cluster.waitForReplication({ timeout: 5000 })` waits for every replica. `cluster.promote(i)` selects the current zero-based replica index, rejects stale histories and switches the old primary to read-only. Read `cluster.primary` again after promotion.
- For a single Jest or Vitest test, return the promise from `withServer` or `withCluster` in `mylitedb/testing`. See the [examples](README.md#tcp-and-replication).

### Local fixture imports

The native server disables `LOAD DATA LOCAL INFILE` by default. In a trusted test, an administrator can enable it for one node. The client must also negotiate `LOCAL_FILES`. Use an exact fixture name and supply a stream for that name only. Keep the stream factory independent of the filesystem.

```js
import { Readable } from "node:stream";

const client = await server.connect();
try {
  await client.query("CREATE TABLE sample (id INT PRIMARY KEY, label VARCHAR(32))");
  await client.query("SET GLOBAL local_infile=ON");
  try {
    await client.query({
      sql: "LOAD DATA LOCAL INFILE 'sample.tsv' INTO TABLE sample",
      infileStreamFactory(name) {
        if (name !== "sample.tsv") throw Error("Unexpected fixture");
        return Readable.from([Buffer.from("1\talpha\n2\tbeta\n")]);
      },
    });
  } finally {
    await client.query("SET GLOBAL local_infile=OFF");
  }
} finally {
  await client.end();
}
```

The server accepts simple fixture names without paths and checks INSERT permission before requesting data. A disabled server or client returns error 3948. By default duplicate keys produce warnings and skip the conflicting rows. Use `LOAD DATA LOCAL INFILE 'fixture.tsv' REPLACE INTO TABLE t` to replace conflicting rows. This also requires DELETE permission before upload. The import participates in the session's transaction.

The current subset supports tab-separated input, single-byte field separators, optional enclosures and escaping, line terminators up to 16 bytes, skipped header lines, and an optional column list. With `LINES STARTING BY 'payload:'`, the importer skips header lines first, ignores lines without the marker and reads the data after the first marker on each matching line. A short row produces warning 1261 for each missing selected table column. In the tested string and numeric columns, a missing field resets to an empty string, zero or NULL. An omitted column outside the input list keeps its declared default. Extra data produces one warning 1262 per row. The 65,535-field limit counts extra fields and padding for missing fields. The server closes the connection if the upload exceeds 16 MiB. The client protocol uses the same end marker for a stream error and ordinary completion. Use a transaction and roll back on client errors if a partial import would be unacceptable.

To transform a field during the same upload, replace the example query with this SQL and keep the stream factory.

```sql
LOAD DATA LOCAL INFILE 'sample.tsv' INTO TABLE sample
  (id, @raw) SET label = UPPER(@raw)
```

The example stores `ALPHA` and `BETA`. The same connection can read `@raw` afterward, including after a rollback. It contains the last input value, even if the server skipped that row because of a duplicate key. Missing variable fields become `NULL` without a missing-column warning. Assignments run from left to right and can read earlier targets, input variables and session variables. The importer supports a subset of scalar expressions. It cannot read files on the server.

### Binary values

Use mysql2 prepared statements to pass buffers to `BINARY`, `VARBINARY`, or BLOB columns. Both `query` and `execute` return those columns as buffers.

```js
await client.query("CREATE TABLE payloads (id INT PRIMARY KEY, data VARBINARY(32))");
await client.execute("INSERT INTO payloads VALUES (?, ?)", [1, Buffer.from([0, 255, 128])]);
const [rows] = await client.execute("SELECT data, HEX(data) AS h FROM payloads WHERE id = ?", [1]);
// rows[0].h is "00FF80"
```

`BINARY(n)` pads short inputs with zero bytes. `VARBINARY(n)` preserves the original length. For the embedded Node and browser APIs, use `UNHEX(?)` with a hexadecimal string parameter. Embedded results use strings for UTF-8 and byte arrays for other sequences. Select `HEX(data)` for a consistent string representation.

### Connection and query attributes

Use a connection attribute to identify a test worker in Performance Schema. Set it when opening the connection.

```js
const client = await server.connect({ connectAttributes: { worker: "schema-test" } });
try {
  const [rows] = await client.query(
    "SELECT ATTR_VALUE FROM performance_schema.session_account_connect_attrs " +
    "WHERE PROCESSLIST_ID = CONNECTION_ID() AND ATTR_NAME = 'worker'"
  );
  console.log(rows);
} finally {
  await client.end();
}
```

Keep attributes small and free of secrets. The server retains complete attribute pairs within a 512-byte buffer per session. The account view includes other connections owned by the same account. Users with SELECT on `performance_schema.session_connect_attrs` can see attributes across accounts.

Per-query `attributes` in mysql2 have a separate purpose. The transport accepts them on both `query` and `execute` and discards them before SQL execution.

### TLS for local tests

Pass paths to a PEM certificate chain and matching private key. The default listener is plaintext. With TLS configured, `required: true` rejects plaintext with error 3159. With `required: false` either transport is allowed. Use a test certificate with a subject alternative name for 127.0.0.1 and keep the key private.

```js
import { readFile } from "node:fs/promises";
import { MyLiteDBServer } from "mylitedb/server";

const server = await MyLiteDBServer.start({
  tls: { cert: "server.pem", key: "server-key.pem", required: true },
});
try {
  const ssl = { ca: await readFile("ca.pem"), rejectUnauthorized: true, verifyIdentity: true };
  const client = await server.connect({ ssl, compress: true });
  try {
    console.log((await client.query("SHOW SESSION STATUS LIKE 'Ssl_cipher'"))[0]);
  } finally {
    await client.end();
  }
} finally {
  await server.stop();
}
```

Pass the same `ssl` option to pools and application clients. The convenience `server.query()` uses plaintext. Use the explicitly configured client when TLS is required. Account-level `REQUIRE SSL` and `REQUIRE NONE` control individual users. TCP supports the SHA-2 plugin's full password exchange inside TLS and its fast response on plaintext connections. For accounts created with `REQUIRE X509`, set the server's `tls.ca` to a PEM file containing the trusted client CA certificates. Supply the client certificate and private key as `ssl.cert` and `ssl.key` buffers alongside the server trust settings above. Accounts without that policy may omit the client certificate. The server rejects any presented certificate that fails validation.

Use `REQUIRE SUBJECT '/CN=client' AND ISSUER '/CN=test-ca'` to restrict certificate names. Use `REQUIRE CIPHER 'TLS_AES_256_GCM_SHA384'` to restrict the negotiated cipher. Each restriction requires a trusted client certificate, including a cipher restriction on its own. Names use OpenSSL slash notation in certificate order. Common single-valued attributes with printable ASCII values are supported. Unsupported attributes, encodings and names containing backslashes fail the name check. Unencrypted RSA key exchange and custom authentication plugins remain open.

### Fixtures and connections

Supply either `initFile` (a path or file URL) or `initSql` (SQL text) to the server or cluster. The script runs in the selected database before the listener is ready. With `dataDir` it runs only when creating the initial snapshot. An SQL error or an open transaction rejects startup. Cluster nodes begin with independent copies of the same initialized state. Use SQL statements supported by the engine and omit mysql client commands such as SOURCE.

The [fixture example](README.md#load-a-fixture-and-connect-an-application) uses `MyLiteDBContainer`. Its builder also accepts `withUsername`, `withPassword` and `withInitSql`. The configured startup account is an administrator. Create additional SQL users for permission tests. `await server.createPool(options)` returns a mysql2 promise pool. Check out a single connection for an entire transaction and release it in a finally block. A node crash closes its managed pools. Create a fresh pool after restart.

### Persisted settings across processes

Pass the same existing private directory to successive standalone servers to keep `SET PERSIST` and `SET PERSIST_ONLY` records across process exits. The server loads these records before running initialization SQL. Each directory supports one active server.

```js
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { withServer } from "mylitedb/testing";

const persistedGlobalsDir = await mkdtemp(join(tmpdir(), "settings-"));
try {
  const options = { version: "8.4", persistedGlobalsDir };
  await withServer(server => server.query("SET PERSIST_ONLY max_connections=200"), options);
  await withServer(async server => {
    console.log(await server.query("SELECT @@global.max_connections")); // 200
    await server.query("RESET PERSIST");
  }, options);
} finally {
  await rm(persistedGlobalsDir, { recursive: true, force: true });
}
```

Use a trusted local directory separate from any MySQL data directory. The native server locks it and atomically replaces its own JSON file (up to 1 MiB). A failed write returns an error and leaves the previous values in place. Invalid records prevent startup. This option covers settings only. Clusters with replicas use in-memory settings only.

### Base tables across processes

For small, trusted fixtures, pass an existing private local directory as `dataDir` to `MyLiteDBServer.start()` or `withServer()`. Reopen it with the same profile and database. Use a directory created for MyLiteDB, separate from any MySQL data directory. One standalone server can open it at a time. To keep persisted globals too, set `persistedGlobalsDir` to the same path.

```js
const options = {
  version: "8.4",
  dataDir,
  initSql: "CREATE TABLE items(id INT PRIMARY KEY)"
};
await withServer(server => server.query("INSERT INTO items VALUES(1)"), options);
await withServer(async server => {
  console.log(await server.query("SELECT * FROM items")); // [{ id: 1 }]
}, options);
```

Each commit replaces a checksummed snapshot of schemas, supported base tables, rows and auto-increment counters. This runs even with `sql_log_bin=0`. A failed table save returns an error before the new table image becomes visible. Reopening rebuilds indexes and rejects damaged snapshots or an incompatible release. The file contains readable data. Keep it private.

SQL-created accounts retain password verifiers, transport requirements, account locks, connection limits, grants and default roles. Treat the directory and backups as sensitive and use disposable credentials. Reopen with the same startup username. The launcher supplies that account’s credentials and privileges on each start. Active sessions and connection counts reset. Local account recovery works independently of the `binlogAccounts` export option.

Use `CREATE USER 'app'@'localhost' WITH MAX_QUERIES_PER_HOUR 100 MAX_UPDATES_PER_HOUR 20 MAX_CONNECTIONS_PER_HOUR 10 MAX_USER_CONNECTIONS 3` to limit a test account. The first three limits share an hourly window across sessions on one server. The last limit caps simultaneous connections. Set an hourly limit to zero with `ALTER USER` to disable it. Inspect limits in `mysql.user` and run `FLUSH USER_RESOURCES` as an administrator to reset usage for all accounts. Restarting clears usage while retaining the configured limits in `dataDir`.

You can create, alter or drop several users in one statement. Place each password clause directly after its account name. Resource limits, locking options and metadata at the end apply to all affected accounts.

```sql
CREATE USER 'daily'@'localhost', 'weekly'@'localhost'
  WITH MAX_USER_CONNECTIONS 3 ACCOUNT LOCK COMMENT 'Reporting';
ALTER USER 'daily'@'localhost', 'weekly'@'localhost' ACCOUNT UNLOCK;
DROP USER IF EXISTS 'daily'@'localhost', 'weekly'@'localhost';
```

A failed account change leaves the other accounts unchanged. Use `CREATE USER IF NOT EXISTS` to skip existing users or `ALTER USER IF EXISTS` and `DROP USER IF EXISTS` to skip missing users. Run `SHOW WARNINGS` to see which accounts were skipped.

Use `RENAME USER` to change a SQL-created account’s name or host while retaining its credentials, grants, default roles, resource limits and metadata. MyLiteDB checks the pairs in order. A later pair can reuse an earlier name. If any pair fails, no names change.

```sql
RENAME USER 'daily'@'localhost' TO 'archive'@'localhost',
            'weekly'@'localhost' TO 'daily'@'localhost';
```

Renaming a granted role returns error 3532. Events, views, stored routines and triggers keep their original `DEFINER` when an account is renamed or dropped. For administrator sessions, `CREATE USER`, `DROP USER` and `RENAME USER` report warning 4005 once per referenced object type and account. This includes creating an account whose name matches an existing definer. Inspect `SHOW WARNINGS` on the same connection before running another statement. Reconnect with the new name to test access. The launcher supplies the startup account on every start, so use SQL-created accounts for rename and recovery tests.

When an administrator creates a view, stored routine, trigger or event with an explicit missing definer, `SHOW WARNINGS` reports note 1449 with the account name and host. A view or routine that runs as the missing definer fails with error 1449. A trigger with that definer also prevents the triggering write. Views and routines declared with `SQL SECURITY INVOKER` use the caller’s privileges. To restore definer access, recreate the exact account and grant the required privileges again.

Use a final `COMMENT` or `ATTRIBUTE` clause to attach metadata to accounts. Supply one clause per statement. Comments set the `comment` key. An attribute must be a JSON object. The 8.4 profile keeps explicit nulls in the first document. The 9.7, 26.7 and 26.10 profiles remove them immediately. Subsequent patches merge nested objects, remove null-valued keys and replace arrays.

```sql
CREATE USER 'reporter'@'localhost' COMMENT 'Daily reports';
ALTER USER 'reporter'@'localhost' ATTRIBUTE '{"team":"finance","region":"EU"}';
ALTER USER 'reporter'@'localhost' ATTRIBUTE '{"region":null}';
SELECT USER, HOST, ATTRIBUTE FROM information_schema.USER_ATTRIBUTES WHERE USER='reporter';
```

The view returns metadata as JSON text. Ordinary users see their own account. Readers with schema-wide `SELECT` on `mysql.*` can see all accounts. The JSON column `mysql.user.User_attributes` stores this object under `metadata`, alongside any login locking policy. Account metadata persists in `dataDir` and can appear in account binary log events. Keep secrets out of comments and attributes.

Use `ALTER USER 'app'@'localhost' FAILED_LOGIN_ATTEMPTS 3 PASSWORD_LOCK_TIME 2` to lock an account after three consecutive failed login attempts and automatically unlock it after two days. `PASSWORD_LOCK_TIME UNBOUNDED` keeps it locked until an administrator runs `ALTER USER 'app'@'localhost' ACCOUNT UNLOCK`. Set `FAILED_LOGIN_ATTEMPTS` to zero to disable failed-login locking. The options can be combined with `ACCOUNT LOCK` or `ACCOUNT UNLOCK`; an explicit account lock remains in effect until explicitly unlocked. These settings apply to login attempts and do not disconnect existing sessions. Inspect the configured values in `mysql.user.User_attributes.Password_locking`, under `failed_login_attempts` and `password_lock_time_days` (`-1` means unbounded). For example, `SELECT User_attributes FROM mysql.user WHERE User='app' AND Host='localhost'`. The configured policy persists in `dataDir`; the failed-attempt count and temporary lock state reset when the server restarts.

Use `ALTER USER 'app'@'localhost' PASSWORD EXPIRE` to require a reset on the next login. Existing sessions stay connected. By default a new login fails with error 1862 unless the client advertises reset support. With mysql2, pass `flags: ["CAN_HANDLE_EXPIRED_PASSWORDS"]` and connect without a default database. Ordinary queries return error 1820 until the client runs `ALTER USER USER() IDENTIFIED BY 'new-password'` or `SET PASSWORD = 'new-password'`. The server saves manual expiration and per-account lifetime settings in `dataDir`. Use `PASSWORD EXPIRE INTERVAL 30 DAY` for a 30-day lifetime or `PASSWORD EXPIRE NEVER` to disable age-based expiration. Changing the lifetime alone leaves a manual expiration in place.

Run `SET GLOBAL default_password_lifetime=30` to expire inherited passwords 30 days after the last password change. A value of zero disables age-based expiration. The setting applies to new logins on that node. Use `ALTER USER 'app'@'localhost' PASSWORD EXPIRE DEFAULT` to return an account to the global setting. Use `SET PERSIST` to keep a lifetime across restarts or `SET PERSIST_ONLY` to apply it at the next restart.

Pass `{ disconnectOnExpiredPassword: false }` to the server or cluster at startup to let clients without reset support connect in restricted mode. They still get error 1820 until they reset the password. The default is `true`. The SQL variable `disconnect_on_expired_password` is read-only at runtime. To override the startup option after restart, run `SET PERSIST_ONLY disconnect_on_expired_password=ON`. This requires both `SYSTEM_VARIABLES_ADMIN` and `PERSIST_RO_VARIABLES_ADMIN`. Run `RESET PERSIST disconnect_on_expired_password` and restart to restore the startup setting. For a standalone server, use `persistedGlobalsDir` to retain this override across process exits.

Use `ALTER USER 'app'@'localhost' PASSWORD REQUIRE CURRENT` to require the current password during a self-service change. With mysql2, run `await client.query("SET PASSWORD = ? REPLACE ?", [nextPassword, currentPassword])`. A missing current password returns error 3892. An incorrect one returns 3891, even when the check is optional. An administrator resetting another user's password must omit `REPLACE`.

Use `PASSWORD REQUIRE CURRENT OPTIONAL` to override a global requirement or `PASSWORD REQUIRE CURRENT DEFAULT` to inherit `@@global.password_require_current`, which defaults to `OFF`. The `mysql.user.Password_require_current` column reports `Y`, `N` or `NULL` for the three policies.

To prevent reuse of the last two passwords or any password used in the last seven days, run `ALTER USER 'app'@'localhost' PASSWORD HISTORY 2 PASSWORD REUSE INTERVAL 7 DAY`. Either restriction can cause error 3638. Use zero to disable a restriction, or `PASSWORD HISTORY DEFAULT PASSWORD REUSE INTERVAL DEFAULT` to inherit `password_history` and `password_reuse_interval`. Both global defaults are zero.

The server records nonempty password changes while history is enabled. A policy change alone leaves existing records intact. To inspect recorded changes, query `Host`, `User` and `Password_timestamp` in `mysql.password_history`. Treat the snapshot as sensitive because it includes password verifiers for the retained history.

For a SQL-created account, query `mysql.user.password_last_changed` to inspect its last password change. mysql2 returns a `Date` by default or a string with `dateStrings: true`. An older snapshot without a recorded change time returns `NULL`.

Views retain their query, definer, SQL security mode and check option. The server checks that it can reconstruct the same query before saving a view. It loads definitions without running them, so revoking a definer’s privileges can make a view unusable without preventing startup.

Supported procedures, stored functions and triggers keep their definitions, creation SQL modes and definers. Routine changes from ALTER, creator grants and trigger order survive restart. Routine and trigger source text can contain sensitive literals. Use disposable fixtures and keep the directory private. Only the definitions are recompiled on startup. Their bodies run when called or triggered.

Scheduled events retain their resolved schedules, definitions, definer, time zone, status and last attempted execution. Enable the scheduler after reopening with `SET GLOBAL event_scheduler=ON`, or use `SET PERSIST event_scheduler=ON` with `persistedGlobalsDir` configured. An overdue event may run as soon as scheduling starts.

The server saves each occurrence before running its body. If the save fails, the occurrence stays pending. A process exit after this save can leave the body unfinished. A restart skips that occurrence, including when its body failed. Check the affected rows before relying on a scheduled change.

The server rewrites the entire snapshot on each supported commit and scheduler claim, with a 64 MiB limit on the encoded file. This mode rejects definitions it cannot reconstruct. Standalone replication connection settings are process-local. Named import checkpoints persist with the target. Embedded databases and WASM do not use this storage mode. Native clusters use `clusterDir`.

The snapshot also saves `@@server_uuid` and the executed GTID set, including tags and gaps. Without binary capture, the server reports the recovered set as purged. `RESET BINARY LOGS AND GTIDS` clears the saved history and keeps the server UUID and tables. A snapshot created before UUID support receives a new UUID and empty history on first upgrade.

### Resuming a binary log after process exit

Use `{ dataDir, binlog: true }` on each start to retain supported binary log events inside the table snapshot. The server checks event sizes, positions and CRCs, then rotates to a new file. A wire client can resume from an unpurged filename and position or a GTID set. Log rotation, purge and reset update the saved index. Always reopen with the same `binlogAccounts` setting. Enabling account export can put password verifiers in the snapshot. Use synthetic credentials.

The encoded logs share the 64 MiB snapshot budget with the tables. Rotate and purge old files before approaching this limit. For supported table commits, the server stages log events and saves them with the rows and GTIDs in a single atomic snapshot replacement. A failed replacement leaves the previous snapshot and live log intact. An implicit commit before DDL and the DDL itself remain separate commits. If the connection drops before acknowledgment, check the committed data before retrying.

Writing with capture disabled can invalidate a saved log. Reopening with capture enabled then advances the filename and treats the recovered set as purged. Unsupported binary log events still make their file unavailable for replay.

The in-process SQL replication simulator still relies on its own in-memory transaction images. A replica missing transactions from before the source process restarted gets error 13114. Seed it with matching data and history, or use the wire log reader for retained events.

### Reopening a native cluster

Give `MyLiteDBCluster.start` an existing private directory. Keep the same node order, aliases, advertised ports, co-primary mode, MySQL profile, startup user and database on every launch.

```js
import { MyLiteDBCluster } from "mylitedb/cluster";
import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

const clusterDir = await mkdtemp(join(tmpdir(), "cluster-"));
const options = { clusterDir, nodes: [{ alias: "west" }, { alias: "east" }] };
const first = await MyLiteDBCluster.start(options);
try {
  await first.primary.query("CREATE TABLE saved(id INT PRIMARY KEY)");
  await first.waitForReplication();
  await first.promote(0);
} finally {
  await first.stop();
}
const second = await MyLiteDBCluster.start(options);
try {
  console.log(second.primary === second.nodes[1]); // true
} finally {
  await second.stop();
}
```

The cluster locks the directory, saves one snapshot per node and records the primary, node UUIDs, upstream links, channel settings, lag and requested receiver and applier states. Startup credentials come from the new launch. Use fresh connections because TCP ports may change. `initSql` runs only on first creation. Simulated partitions and crashes do not persist.

Call `waitForReplication()` before shutdown when possible. Pending simulator transactions are lost on exit. A receiver missing prior GTIDs reports error 13114. Nodes with different saved data can also report divergent history even with equal GTIDs, for example after `sql_log_bin=0`. Inspect the affected nodes before [replacing an offline replica](#replication-and-recovery). Each file is replaced separately. A crash during a multi-file change can require manual recovery. Keep backups of fixtures you need to retain.

### Replication and recovery

| Operation | Behavior |
| --- | --- |
| `await replica.setReplicationLag(500)` | Delay application until each commit is at least 500 ms old. Pass zero to remove the delay. |
| `await node.partition()` and `await node.heal()` | Interrupt and restore replication links in both directions. Client SQL is still available. |
| `await node.crash()` | Close client connections and stop accepting work on this node. The other nodes continue. |
| `await node.restart()` | Drop any remaining sessions and resume on the original port using the last committed data. Restore runtime defaults for the node’s role and apply its persisted settings. Reconnect external clients. |
| `await cluster.reseed(i)` | **Replace** an offline replica's data and accounts from the current primary. This discards divergent local changes. Restart it afterwards. |

Replica indices refer to the current `cluster.replicas` array. Use a saved node reference across promotions. A disconnected, stale or divergent target cannot be promoted. After a divergence, inspect each branch before choosing which data to retain. Reseeding is explicit and requires calling `crash()` on the target first.

`STOP REPLICA SQL_THREAD` pauses application while the receiver continues receiving transactions. `STOP REPLICA IO_THREAD` pauses reception. Use the matching START commands to resume. Inspect `@@global.gtid_executed`, `@@server_uuid`, `SHOW REPLICA STATUS` and `SHOW BINARY LOG STATUS`. Scalar `GTID_SUBSET` and `GTID_SUBTRACT` accept UUID interval sets with optional tags. On a native replica, use a scalar `SELECT WAIT_FOR_EXECUTED_GTID_SET(?, 5) AS result` with the primary's executed set. A result of 0 means the set was applied. A result of 1 means the timeout expired. The receiver can be ahead of the applier, so compare Retrieved_Gtid_Set with Executed_Gtid_Set. Each cluster uses its own local transaction identifiers. Delay and failover are test controls inside one Rust process.

### Local Group Replication tests

On a standalone native 8.4 or 9.7 server, exercise local bootstrap with the following SQL. Run the statement that disables bootstrap even if startup fails.

```sql
INSTALL PLUGIN group_replication SONAME 'group_replication.so';
SET GLOBAL group_replication_group_name='b4551d96-03a7-11f1-a56b-0242ac120002';
SET GLOBAL group_replication_local_address='127.0.0.1:33061';
SET GLOBAL group_replication_bootstrap_group=ON;
START GROUP_REPLICATION;
SET GLOBAL group_replication_bootstrap_group=OFF;
SELECT * FROM performance_schema.replication_group_members;
STOP GROUP_REPLICATION;
```

Stopping the online member enables both read-only flags. On a disposable test instance, use `SET GLOBAL read_only=OFF` before `UNINSTALL PLUGIN group_replication`. The 26.x profiles use the local server port and require a recovery account configured on the `group_replication_recovery` channel. See [the lifecycle test](differential/group-replication.mjs) for the setup.

For restart tests, use `SET PERSIST` for a runtime change that should survive restart or `SET PERSIST_ONLY` to defer it. The simulator keeps the plugin installed through `server.restart()`. To reopen a standalone server in a separate process, supply both `dataDir` for plugin installation and `persistedGlobalsDir` for the settings. Both may point to the same private directory.

```sql
SET PERSIST group_replication_start_on_boot=OFF;
SET PERSIST group_replication_member_weight=74;
SET PERSIST_ONLY group_replication_member_weight=35;
```

The weight is 74 until restart and 35 afterward. `RESET PERSIST group_replication_member_weight` removes the stored value. The next restart restores the default of 50. Uninstalling the plugin leaves its persisted records available if it is installed again. With `group_replication_start_on_boot=ON`, persist the group name, local address and seed list for a secondary to rejoin after `server.restart()`. Recovery requires a reachable seed, an authenticated current primary and retained history in the same wire process. A secondary can be the only seed. Missing configuration or a disabled startup flag leaves the plugin offline. A configured startup that fails authentication leaves the member read-only.

For a disposable single-member test, the [automatic bootstrap comparison](differential/group-replication.mjs) explicitly persists the bootstrap flag, reopens the server, turns the flag off and verifies the group GTID. **Never persist bootstrap on members of an existing group.** Bootstrapping more than one member can create independent writable groups. Use the same TCP port when reopening a 26.x profile because its MYSQL communication stack checks the persisted local address against the bound port. Keep `dataDir` private. Its plugin record can contain a recovery username and password verifier. No plaintext recovery password is saved by the simulator.

For a two-member test, start two fresh `MyLiteDBServer` instances in the same Node process with the same executable and version. Use the default database. To keep local data, give each member its own empty `dataDir`. Enable `binlog: true` to retain binary log files as well. See [groupPair](differential/group-replication.mjs) for a working sequence.

1. Install the plugin on both servers. With session binary logging disabled, create the recovery accounts and grant `REPLICATION SLAVE`, `GROUP_REPLICATION_STREAM` and `CONNECTION_ADMIN`. Restore logging and configure the recovery channels.
2. Assign a common group UUID, distinct local addresses and a seed list including at least one reachable group member. Bootstrap only the primary, then disable bootstrap.
3. Run `START GROUP_REPLICATION` on the empty secondary. Read `performance_schema.replication_group_members` on either server to find the secondary's member UUID.
4. Run `SELECT group_replication_set_as_primary('member-uuid')` with that UUID. The old primary becomes read-only and receives new writes from the promoted server.

The simulator copies a snapshot into a fresh member, then applies committed changes. With `dataDir`, reopening a member restores its rows, server UUID and executed GTIDs. Membership and replay cursors are process-local. Reopening both directories after process exit does not rebuild the group. After a clean SQL stop, a secondary can rejoin after a primary change with up to 256 missed transactions. It must have made no independent changes. If the current primary has purged its logs, a synchronized secondary with a valid recovery grant and complete history can supply the missing transactions. Both servers must remain in the same wire process. The simulation loads no shared libraries and uses no group network sockets. It provides no distributed durability or conflict detection.

Read `performance_schema.replication_group_member_stats` to compare local proposals and remote applies by member UUID. The simulator counts successful logged transactions once per commit and excludes recovery traffic. The counts survive a primary switch and reset when that member stops. It exposes peer counters immediately and tracks the last conflict-free GTID on the local member. Queue, rollback and conflict counters remain zero.

For a local failover test, join a third member and give the preferred secondary a higher `group_replication_member_weight` (default 50). Call `await primary.crash()` on the original server. If a synchronized majority survives, the highest-weight secondary becomes writable. Equal weights favor the lowest server UUID. The new primary skips the previous primary's reserved GTID block. To change the block size, set the same positive `group_replication_gtid_assignment_block_size` on each member before starting the group. The default is 1,000,000. With a block size of 7 and three transactions before a crash, the elected primary starts at 8. A second crash leaves a minority that rejects writes.

A planned switch preserves each writer’s unused GTID reservations. For example, if the second member joins after GTID 3 and the block size is 7, the first writer can use 4 and 5, the promoted member can use 11 and 12, and switching back lets the original writer use 6. Stopping the primary preserves the surviving member’s reservation. A member joining through recovery makes unused numbers available again. The group also reclaims gaps periodically. Compare GTID sets when checking progress because the latest transaction can fill a gap below an earlier sequence number.

The simulator detects loss immediately and blocks writes on a minority. With a positive `group_replication_unreachable_majority_timeout` the minority member remains ONLINE with its peers marked UNREACHABLE until the timeout expires, then reports ERROR. The default zero timeout keeps it waiting indefinitely. Resetting the timeout to zero after ERROR leaves the member in ERROR. The simulator skips the network failure detection and expulsion delays.

Use `await member.partition()` to isolate a server while leaving it available for inspection. Call `await member.heal()` to restore communication. A two-member group with the default majority timeout restores the same roles if both members still agree on membership and transaction history. In a three-member group, the remaining two can continue writing through their elected primary. An expelled member tries to recover on heal if `group_replication_autorejoin_tries` is positive. The limit includes the initial attempt. With the default of three, a failed attempt leaves up to two more attempts spaced five minutes apart. The wire server schedules retries independently of the SQL event scheduler and checks the donor's current recovery credentials, privileges and retained history on each attempt. The member remains read-only until recovery succeeds. Use `STOP GROUP_REPLICATION` to cancel pending attempts. A crash, restart or removal also cancels them.

### SQL administration

The engine supports individual CREATE, ALTER and DROP USER statements, account locking, GRANT, REVOKE, SHOW GRANTS and FLUSH PRIVILEGES. Use quoted accounts such as `'reader'@'%'`. TCP verifies the caching_sha2_password fast authentication response and checks supported privileges during execution. Embedded sessions are trusted administrators. User and grant changes apply immediately. Use CREATE ROLE, GRANT, SET DEFAULT ROLE and SET ROLE to assign and activate nested roles. The session keeps inherited database grants until it refreshes active roles or reconnects. Inspect CURRENT_ROLE(), information_schema.enabled_roles, mysql.role_edges and mysql.default_roles. A scoped WITH GRANT OPTION can delegate privileges the grantor holds in that scope. REPLICATION CLIENT allows status inspection.

`SET GLOBAL` accepts read_only, super_read_only, sync_binlog, innodb_flush_log_at_trx_commit, max_connections and innodb_lock_wait_timeout. The two durability settings are configuration values only. No data is flushed to disk. Read selected counters and active sessions with SHOW GLOBAL STATUS, mysql.user, information_schema.PROCESSLIST, information_schema.INNODB_TRX and performance_schema.threads. Compare SHOW SESSION STATUS with SHOW GLOBAL STATUS for per-connection and aggregate command counts. Selected variables and status rows are available through performance_schema.session_variables, session_status, global_variables and global_status.

Inspect schema and table grants through information_schema.SCHEMA_PRIVILEGES and TABLE_PRIVILEGES. `performance_schema.data_lock_waits` requires SELECT access and reports one row per blocking session on the first conflicting row. A writer waiting for two shared readers appears twice. Use `PS_CURRENT_THREAD_ID()` to match the thread IDs to sessions.

### Binary log inspection

On a native server, use `SHOW BINARY LOGS` to list files and `SHOW BINARY LOG STATUS` to get the active file, position and executed GTIDs. Use `SHOW BINLOG EVENTS IN 'binlog.000001' FROM 4 LIMIT 10` to inspect format, previous GTID, transaction ID and rotation entries. File names refer to an in-memory index. Committed rows move through snapshots. By default the index omits row images and reports simulated transaction positions. Enable capture to export supported changes.

`FLUSH BINARY LOGS` rotates the active file. `PURGE BINARY LOGS TO 'binlog.000002'` drops earlier files and preserves the named file. Use a file name from the listing. A replica that missed purged transactions reports receiver error 13114. Already received transactions can still be applied. Check `Source_Log_File` and `Relay_Source_Log_File` before comparing read and applied positions. `RESET BINARY LOGS AND GTIDS TO 7` clears the index and starts a new log at `binlog.000007`.

Listing files requires `REPLICATION CLIENT`. Inspecting events requires `REPLICATION SLAVE`. Rotation requires `RELOAD`, and purging requires `BINLOG_ADMIN`.

### Exporting committed row events

Enable binary capture explicitly when starting a native server. Create tables after startup to include their definitions in the stream. Anything in `initSql` runs before capture begins and must also exist on the receiving side. Grant `REPLICATION SLAVE` only to trusted readers since an export includes row values across databases.

```js
await withServer(async server => {
  await server.query("CREATE TABLE payments(id INT PRIMARY KEY, state VARCHAR(20))");
  await server.query("INSERT INTO payments VALUES (1, 'open')");
  await server.query("UPDATE payments SET state='paid' WHERE id=1");
  await server.query("FLUSH BINARY LOGS");
  const files = await server.query("SHOW BINARY LOGS");
  console.log(files);
  // Read the first file while this server is running.
}, {
  version: "8.4",
  binlog: true,
});
```

Use MySQL’s `mysqlbinlog --read-from-remote-server --raw --verify-binlog-checksum` with the server's loopback host, mapped port, credentials and a file name from the listing. Download each file separately into a private directory or add `--stop-never` to follow rotations. The [reader test](differential/binlog-reader.mjs) shows how to verify and replay a pair of files into an isolated MySQL instance with the same starting schema.

To use a real MySQL replica, use distinct server IDs and provision the same starting database on each side. Start with a dedicated source account with `REPLICATION SLAVE` and a matching snapshot. With GTID mode enabled on the replica, set `SOURCE_AUTO_POSITION=1` to request transactions missing from its GTID set. Alternatively use `SOURCE_AUTO_POSITION=0` with the file and position from `SHOW BINARY LOG STATUS`. The [live replica test](cluster-live.mjs) uses disposable instances and starts from an empty log. Its reset step discards history and belongs only in a fresh fixture. Registered readers appear in `SHOW REPLICAS` until they disconnect. Idle streams send negotiated heartbeats with roughly 40 ms polling granularity.

The GTID reader accepts sets that contain both tagged and untagged identifiers. Direct writes start untagged. To group local writes by workload, use the same TCP connection for the setting and the writes.

```sql
SET SESSION gtid_next = 'AUTOMATIC:orders';
INSERT INTO orders (id) VALUES (1);
SET SESSION gtid_next = 'AUTOMATIC';
```

Each tag has its own sequence under the server UUID. Tags are case insensitive and can contain up to 32 ASCII letters, digits or underscores. The first character must be a letter or underscore. Set the tag outside a transaction. It survives commit and rollback until changed or the connection is reset. Grant `TRANSACTION_GTID_TAG` together with `SESSION_VARIABLES_ADMIN`, `SYSTEM_VARIABLES_ADMIN` or `REPLICATION_APPLIER` to delegate tagging. These grants cover the GTID setting here.

To replay an individual transaction, set its complete GTID before starting the transaction. SQL accepts both a foreign UUID and the server’s own UUID. For a local UUID, automatic assignment chooses the lowest available positive number within the tag, skipping executed numbers and active claims. If a session rolls back its claim on number 2 after another session commits number 3, the next automatic transaction can take number 2. The Node import API still rejects the target’s own UUID when preserving the source GTID.

```sql
SET GTID_NEXT = 'beef1234-abcd-4000-aaaa-0123456789ab:orders:7';
BEGIN;
INSERT INTO orders (id) VALUES (7);
COMMIT;
SET GTID_NEXT = 'AUTOMATIC';
```

Check `@@session.gtid_owned` for the active claim. A competing session waits for its release. Replaying an executed GTID skips writes. Committing an empty transaction records the ID. Rollback releases the claim without recording it. After either boundary, set the next ID or restore automatic assignment before writing again. This TCP feature covers ordinary row changes, supported standalone DDL, account statements and stored procedure writes. Account changes still require the relevant privileges. To export account statements, enable `binlogAccounts` on the source. Use synthetic credentials.

Use `SHOW FULL PROCESSLIST` to find sessions in `Waiting for GTID to be committed`. Both competing assignments and `WAIT_FOR_EXECUTED_GTID_SET()` can enter this state. They do not count toward `Innodb_row_lock_current_waits`. A competing assignment can wait beyond `innodb_lock_wait_timeout`. To interrupt it, run `KILL QUERY` from an authorized connection. The waiting client receives error 1210 for assignment and 1317 for the scalar function.

When a procedure writes more than once under one explicit GTID, wrap the call in `BEGIN` and `COMMIT`. In autocommit mode the first write can consume the GTID. A second write then fails with error 1837 and the first write remains committed. Restore automatic assignment before running unrelated administrative commands.

For a local restore on a TCP connection, save and restore the session logging setting. Run all three statements on the same connection and restore the setting in a `finally` block if the load can fail.

```sql
SET @saved_logging = @@SESSION.sql_log_bin;
SET SESSION sql_log_bin = OFF;
-- Load snapshot data here.
SET SESSION sql_log_bin = @saved_logging;
```

Change the setting outside a transaction with `SESSION_VARIABLES_ADMIN` or `SYSTEM_VARIABLES_ADMIN`. With automatic GTID assignment, local changes made while logging is off consume no GTIDs. An explicit GTID followed by `COMMIT` can still produce an empty transaction. The in-process cluster keeps private rows separate from subsequent logged inserts. If a logged update needs a missing row or conflicts with local metadata, the simulated applier stops. Inspect `SHOW REPLICA STATUS` before continuing.

For mysql2 prepared statements, use `await connection.execute("SET SESSION sql_log_bin=?", [false])` and restore with a Boolean on the same connection. JavaScript numbers are sent as DOUBLE and cause error 1232. Keep the parameter type consistent across executions. After an integer binding, a later string such as `"ON"` can convert to zero and disable logging.

When restoring a snapshot to a disposable TCP server, record the transactions already included in the data with `SET GLOBAL gtid_purged`. For example, the second statement adds a disjoint tagged interval.

```sql
SET GLOBAL gtid_purged = 'beef1234-abcd-4000-aaaa-0123456789ab:1-500';
SET GLOBAL gtid_purged = '+beef1234-abcd-4000-aaaa-0123456789ab:orders:1-8';
```

Run this outside transactions with `SYSTEM_VARIABLES_ADMIN` and, for tags, `TRANSACTION_GTID_TAG`. A replacement must include the previous purged set. Added IDs must be absent from both executed and currently owned transactions. Seeding advances the executed and purged sets without copying rows or generating log events. A replica requesting missing seeded transactions by GTID receives error 1236. Start it from a snapshot that includes those transactions. Text queries support literal assignments and the additive prefix emitted by `mysqldump`. Binary prepared statements support string parameters for both GTID settings, including simple `CONCAT` expressions.

```js
await connection.execute("SET GLOBAL gtid_purged = ?", ["+" + snapshotGtids]);
await connection.execute("SET SESSION gtid_next = ?", ["AUTOMATIC:orders"]);
```

SQL-level prepared statements also support both settings over TCP. The connection reads the SQL text at preparation time and reads the parameter variables on each execution.

```sql
SET @sql = 'SET GLOBAL gtid_purged = ?';
PREPARE seed FROM @sql;
SET @snapshot = '+beef1234-abcd-4000-aaaa-0123456789ab:501-510';
EXECUTE seed USING @snapshot;
DEALLOCATE PREPARE seed;
```

**Run prepared snapshot assignments on an idle connection.** The first execution of a prepared `gtid_purged` statement rejects an open transaction. After a successful execution, reusing that handle can commit pending changes before validating the next GTID set. Even an overlap error leaves those changes committed. Drivers such as mysql2 can cache and reuse handles across calls to `execute`. The same rule applies to a named SQL statement. Preparing a replacement creates a fresh handle. The `gtid_next` setting continues to reject changes during a transaction. If the connection already owns a GTID outside a transaction, changing `gtid_next` or `gtid_purged` releases that claim and reports error 1790 or 3138 respectively.

A relay can also emit tagged source transactions. Only an exact match on source UUID, tag and sequence number suppresses a transaction. If a required transaction has been purged, the replica stops its I/O thread with error 13114. Reseed it from a matching snapshot before restarting.

The server handles finite and live `COM_BINLOG_DUMP` and `COM_BINLOG_DUMP_GTID` requests. It records direct row changes in write order and publishes them at commit. The row encoder supports NULLs and the following column types.

| Family | Types |
| --- | --- |
| Numeric | Integer types, `BOOLEAN`, `BIT`, `DECIMAL`, `FLOAT`, `DOUBLE` |
| Temporal | `DATE`, `DATETIME`, `TIMESTAMP`, `TIME` with supported fractional precision |
| String | ASCII and UTF-8 `CHAR`, `VARCHAR` and text types, `ENUM`, `SET` |
| Binary | `BINARY`, `VARBINARY` and the four BLOB sizes |
| Structured | JSON documents and `POINT` with SRID 0 |

Supported database and table DDL travels in standalone query events. The replay tests cover creating a database, creating and altering tables, renaming a table, truncating it and dropping a table. The source records pending writes under a separate GTID before implicit-commit DDL. A failed DDL statement leaves those writes committed and adds no query event. Each DDL event carries the source session’s supported SQL mode flags, including an explicit zero for an empty mode. Keep database defaults consistent across servers. Capture omits SQL comments and does not reproduce the full session environment.

The source also logs creation and removal of supported views, procedures, functions and triggers, plus changes made by ALTER VIEW, ALTER PROCEDURE and ALTER FUNCTION. It writes the authenticated account as the `DEFINER` on creation unless the definition specifies another account. Provision that account and its required privileges on the receiving server before replay. The log contains definition text, including any SQL literals in procedure bodies. Use synthetic fixture data. Procedure calls and trigger effects are exported as committed row changes, so the receiving server applies the audit rows once.

Account export is off by default. To replicate synthetic account changes to a disposable MySQL instance, start the source with `{ binlog: true, binlogAccounts: true }`. This enables supported `CREATE USER`, `ALTER USER`, `DROP USER`, role membership, default role, grant and revoke statements. The native source converts passwords into salted `caching_sha2_password` verifiers. The export supports passwords up to 256 bytes. Unsupported account statements or verifier generation failures invalidate that log file.

**Treat the exported files as sensitive.** The binary stream contains password verifiers even when `SHOW BINLOG EVENTS` redacts authentication changes. Restrict access to the source and its exports. Replay can change privileges and login credentials on the target. Use isolated test instances and unique fixture accounts. A relay must opt in separately to forward account changes.

The binary log carries the session's foreign key and unique check settings on DDL and row events. Repeated writes retain their individual images and check settings. Failed statements, no-op updates and writes rolled back to a savepoint leave no row images. The 8.4 profile relies on the receiving engine to apply cascades. The 9.7 and 26.x profiles log cascaded child changes before the parent. Match version profiles and foreign key definitions across the topology. An unsupported schema change, an account change without account export enabled, an unsupported row type or a file exceeding the 64 MiB capture limit makes that file unavailable for export with error 1236. Rotate to start a fresh file and align the reader's starting snapshot first. Captured data stays in memory until purge, reset or shutdown. A source restart loses the captured files. Use the import APIs below with a fresh snapshot if the original log is unavailable.

### Importing a closed MySQL row log

Use a trusted, disposable MySQL source with row logging, full row images, CRC32 checksums and GTIDs. Create identical tables on both sides before rotating the source log. Write the fixture, rotate again and supply the closed file to an idle target. Use Node 22.2 or newer with `zlib.crc32`.

```js
import { readFile } from "node:fs/promises";

const { transactions, changes } = await server.applyBinlog(
  await readFile("binlog.000002"),
);
```

The importer accepts one v4 file up to 64 MiB. It reads full insert, update and delete events for primary-key tables. Supported columns include integers, DECIMAL, FLOAT, DOUBLE, DATE, TIME, DATETIME, TIMESTAMP, UTF-8 CHAR, VARCHAR and TEXT, BINARY, VARBINARY and BLOB families, ENUM and SET. For ENUM and SET, declare identical members in the same order on both sides. Row events encode positions, so a different declaration can silently change values. Decimal groups are read as strings to retain precision. TIMESTAMP values use UTC. Zero dates and zero timestamps are unsupported. BIT values must fit within 53 significant bits.

Full packed JSON documents support both container sizes, nested arrays and objects, strings, booleans, nulls, finite doubles and signed or unsigned 64-bit integers. Use `server.connect({ jsonStrings: true })` to read the original integer digits and distinguish JSON `null` from SQL `NULL`. Opaque values, partial updates and documents with gaps between entries are unsupported. Match column order, character sets, widths, signedness and keys yourself. Minimal source metadata cannot identify every schema difference. Use simple identifiers and tables without triggers, generated columns or auto-increment. Tests cover simple cascading updates and deletes and ON DELETE SET NULL. Avoid cyclic cascades and combinations with triggers.

The importer honors `NO_FOREIGN_KEY_CHECKS_F` and `RELAXED_UNIQUE_CHECKS_F` on each row event using a dedicated connection. An unchecked source row can become an orphan on the target. Subsequent checked writes still enforce foreign keys. MyLiteDB continues checking unique indexes in either mode. Only import logs from trusted sources.

MyLiteDB applies the file in a single local transaction. The result counts source XIDs and individual row changes. Invalid checksums, incomplete transactions, mismatched before images and unsupported events abort the import. The importer never executes SQL from the log. Keep DDL and account changes outside the file. Source GTIDs and checkpoints are not retained. Apply each file once, in order.

### Following a running MySQL source

Use the same matching fixtures and row types as for closed files. Start at a transaction boundary from `SHOW BINARY LOG STATUS` taken while the target and source match. Supply a fresh, dedicated `mysql2/promise` connection with replication privileges for each pull. MyLiteDB consumes and closes it. Use a trusted test source with a unique server UUID.

```js
import mysql from "mysql2/promise";

const connect = () => mysql.createConnection(sourceOptions);
const first = await server.pullBinlog(await connect(), {
  file: status.File,
  position: status.Position,
});
let checkpoint = first.cursor;

for await (const batch of server.followBinlog(connect, checkpoint, {
  signal,
  intervalMs: 250,
  sourceRetries: 8,
})) {
  checkpoint = batch.cursor;
  console.log(batch.transactions, batch.changes);
}
```

For GTID auto-positioning, pass the GTID set already reflected in the target. Capture `status.Executed_Gtid_Set` while the source and target match, before writing the changes to replicate. Pass an empty string only if the target needs all source transactions and the source still has them.

```js
const batch = await server.pullBinlog(await connect(), {
  gtidSet: status.Executed_Gtid_Set,
});
const resumed = await server.pullBinlog(await connect(), batch.cursor);
```

Both `pullBinlog` and `followBinlog` accept either cursor format. GTID mode uses `COM_BINLOG_DUMP_GTID` to request missing intervals, including gaps within a source UUID. The returned cursor contains the source UUID and the updated set after the local commit. By default the target records its own local GTIDs for imported changes. Tagged and untagged intervals remain independent. For example, `uuid:1-5:blue:1-2` records five untagged transactions and two tagged transactions from the same source. MySQL normalizes tag names to lowercase. Anonymous transactions and source changes are unsupported in this mode.

By default each pull requests a nonblocking classic protocol dump up to 64 MiB and applies the entire row batch in one transaction. In file mode the returned cursor tracks the source UUID, filename and next byte position across rotation. The iterator polls every 250 ms by default, yields on progress and honors an AbortSignal between pulls. Breaking out of the loop stops polling. By default a failed pull throws and stops the iterator.

Set `sourceRetries` to the number of extra attempts allowed per poll. The example allows eight retries after the initial attempt and waits 250 ms between attempts. Each retry calls `connect` for a fresh connection and resumes at the same cursor. The iterator pins the first observed UUID even when the download fails before the first batch. A successful poll restores the retry allowance. Aborting the signal interrupts the retry delay.

Retries cover transient source connection and download failures, including a simulated node crash. Authentication failures, changed source identity, missing log files, invalid data and target errors stop the iterator. A direct `pullBinlog` call always makes one attempt. After a confirmed rollback, reconnect with the last successful cursor. If the local commit outcome is unknown, reconcile the fixture before retrying.

By default, keep the returned cursor together with the target state. There is no durable relay log, automatic source failover or protection against source log resets. This helper uses mysql2 command internals tested with 3.27.0. SQL replication channels remain separate.

### Saving a checkpoint on the target

Pass a checkpoint name to `pullBinlog` or `followBinlog` to keep a file or GTID cursor on the target node. Use a distinct name for each source and starting state. Names accept 1 to 64 ASCII letters, digits, underscores, dots or hyphens.

```js
const options = { checkpoint: "orders" };
const start = { gtidSet: status.Executed_Gtid_Set };
await server.pullBinlog(await connect(), start, options);
await server.crash();
await server.restart();
const saved = await server.getBinlogCheckpoint("orders");
const next = await server.pullBinlog(await connect(), start, options);
```

The first successful pull saves the cursor. Later pulls resume from the saved cursor even when given the original starting point. Changing the cursor format or source UUID fails. A missing checkpoint reads as `null`. The native server checks the prior cursor before committing and publishes the new one with the write. A failed transaction or migration leaves the previous cursor intact. If the client loses the reply, reconnect with the same checkpoint name.

By default, checkpoints live in the target node’s memory and survive simulated crashes and restarts. To keep them across process exits, start a standalone target with [dataDir](#base-tables-across-processes). The target saves each named cursor in the same snapshot as the imported rows or schema change. An empty pull can also advance a file cursor. This works with outbound binary logging enabled or disabled.

After reopening the directory, supply a fresh source connection and the same checkpoint name to resume. The application still starts the pull or follow loop. Checkpoints stay local to the target and are cleared when reseeding replaces its data. Resetting the target’s own binary logs leaves its import checkpoints intact.

### Relaying source GTIDs

To keep an upstream transaction's original UUID and sequence number, pass `preserveGtid: true` with a named checkpoint. Start the target with `binlog: true` if a downstream MySQL replica will connect to it. The source and target must have distinct UUIDs.

```js
const options = { checkpoint: "orders", preserveGtid: true };
const start = { gtidSet: status.Executed_Gtid_Set };
for (;;) {
  const batch = await relay.pullBinlog(await connect(), start, options);
  if (!batch.transactions) break;
}
```

Each successful pull processes at most one source transaction. The checkpoint supplies the next starting point. The relay records only the GTIDs it actually imports, including gaps. GTIDs already listed in the initial cursor are excluded from the download and do not enter the relay's own history. Downstream replicas can use auto-positioning to skip transactions they already have. Direct writes to the relay continue to use its own UUID.

Tagged GTIDs retain their original tag and sequence. A replica that has received `orders:1` can still receive `returns:1` from the same source. Duplicate GTIDs, transactions originating from the relay itself and anonymous transactions stop replay. Use the same options for all pulls on a channel. For supported additive DDL, also pass `ddlSchema`. The relay reconstructs events from local commits, so source file offsets, timestamps, table IDs and event grouping can differ.

### Replaying additive migrations

For a trusted disposable source, set `ddlSchema` on `pullBinlog` or `followBinlog` to accept a limited set of schema changes. This option limits each pull to **one source transaction**. MySQL commits DDL implicitly, so keep the cursor after every successful pull. A failed migration can be retried from the preceding cursor after correcting the target schema.

```js
let cursor = { gtidSet: status.Executed_Gtid_Set };
for (;;) {
  const batch = await server.pullBinlog(await connect(), cursor, {
    ddlSchema: "shop",
  });
  cursor = batch.cursor;
  if (!batch.transactions) break;
}
```

The importer reconstructs simple `CREATE DATABASE`, `CREATE TABLE`, `CREATE INDEX`, `CREATE UNIQUE INDEX` and `ALTER TABLE ... ADD COLUMN` statements for the named database. Grouped ADD COLUMN and multiple ADD clauses are supported, including named prefix indexes and invisible indexes. ENUM and SET members must be single-quoted strings without backslash escapes. Table definitions and `ALTER TABLE ... ADD` can include a table-level foreign key with an optional constraint name. The parent and child must both resolve to the configured schema. Query event flags allow child-first creation when the source suspended foreign key checks. Use simple identifiers, primary keys and integer or NULL defaults. Destructive changes, account commands, comments, expressions and multi-statement SQL stop replay. The scope applies to DDL only. Row events can still affect other databases in the same source log. Closed-file imports remain row-only.

This mode downloads the available log on each pull and keeps the 64 MiB limit. Use it for small migration fixtures. `followBinlog` requests the next transaction immediately after yielding a committed transaction and uses the polling interval when idle.

### Replication between test servers

Independent `MyLiteDBServer.start()` calls using the same executable in one Node module instance share a native process. Each server has its own listener, admin credentials, data and lifetime. Calling `stop()` removes that server and disconnects its replicas. The process exits when the last server stops. Each explicit `MyLiteDBCluster` has a separate process.

```js
const source = await MyLiteDBServer.start({ alias: "mysql-primary" });
try {
  const replica = await MyLiteDBServer.start({ alias: "mysql-replica" });
  try {
    await source.query("CREATE USER 'repl'@'%' IDENTIFIED BY 'fixture'");
    await source.query("GRANT REPLICATION SLAVE ON *.* TO 'repl'@'%'");
    await replica.query(
      "CHANGE REPLICATION SOURCE TO SOURCE_HOST=?, SOURCE_PORT=?, SOURCE_USER='repl', SOURCE_PASSWORD='fixture', SOURCE_AUTO_POSITION=1",
      [source.getHost(), source.advertisedPort],
    );
    await replica.startReplication();
  } finally {
    await replica.stop();
  }
} finally {
  await source.stop();
}
```

For a cluster, pass `nodes: [{ alias: "primary" }, { alias: "replica", advertisedPort: 3307 }]` in primary-first order. Aliases must be unique within the process. The default advertised port for an alias is 3306. Use `getHost()` and `advertisedPort` for replication identity, and `connectionOptions` for the actual loopback socket. Without an alias, use `127.0.0.1` and the mapped port. Only registered nodes can be sources. Inspect `SHOW REPLICAS` and `SHOW REPLICA STATUS` for the resulting topology.

A node can follow one channel at a time. To name a channel on an unconfigured replica, append `FOR CHANNEL 'east'` to `CHANGE REPLICATION SOURCE TO`. Use the same suffix on `START REPLICA`, `STOP REPLICA`, `SHOW REPLICA STATUS` and `RESET REPLICA`. Names are case insensitive for ASCII. The empty name selects the default channel. To replace the default channel on a preconfigured cluster replica, first run `STOP REPLICA` and `RESET REPLICA ALL`. Plain `RESET REPLICA` keeps the source and clears the delay. Neither reset removes replicated tables.

Read `performance_schema.replication_connection_configuration` for the source host, port, user, retry settings and heartbeat interval. Read `performance_schema.replication_applier_configuration` for the delay. A new channel defaults its heartbeat interval to half of `@@global.replica_net_timeout`. Use `SOURCE_CONNECT_RETRY`, `SOURCE_RETRY_COUNT` and `SOURCE_HEARTBEAT_PERIOD` to change the reported settings. Plain `RESET REPLICA` retains these settings.

The local simulator transfers snapshots in memory. Retry, heartbeat, `SOURCE_SSL` and `GET_SOURCE_PUBLIC_KEY` settings describe the requested configuration. They do not create a network connection, perform key exchange or schedule network retries. In particular, `SSL_ALLOWED` does not establish that a link is encrypted.

For monitoring, grant `REPLICATION CLIENT` on `*.*` to read replica and binary log status. `SHOW REPLICAS` requires `REPLICATION SLAVE`. Grant `REPLICATION_SLAVE_ADMIN` to an operator who needs to change sources or control replication threads. Reset commands require `RELOAD`.

To apply only part of a backlog, stop the SQL thread and give it a GTID boundary. For example, with the source UUID substituted below, the replica stops before applying transaction 42.

```sql
STOP REPLICA SQL_THREAD;
START REPLICA SQL_THREAD UNTIL SQL_BEFORE_GTIDS = 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee:42';
SHOW REPLICA STATUS;
```

Use `SQL_AFTER_GTIDS` to wait for the entire specified set to be applied before stopping. The IO thread can continue receiving transactions. Resume with `START REPLICA SQL_THREAD`. Use retained transaction history for bounded replay. A compacted snapshot cannot restore an intermediate position.

Run `STOP REPLICA` before changing sources. A new independent source requires both replication credentials. The server checks them when configuring the channel. Replication applies committed snapshots, so start with an empty replica. Stop replication on both sides of a link before using `RESET MASTER` or `RESET BINARY LOGS AND GTIDS`. These commands clear the local log and GTID history while retaining tables and accounts. Reset both members of a fresh pair before setting up bidirectional replication.

## Compatibility profiles

Select `8.4`, `9.7`, `26.7` or `26.10`. MySQL 8.0 is unsupported. Embedded databases default to 26.10 and retain their selection across forks. TCP helpers default to 8.4. The 8.4 profile ignores inline column REFERENCES. Use a table-level FOREIGN KEY for enforcement across all four profiles. VERSION_WITH_UPDATE() is unavailable on 8.4 and 26.7.

See [the compatibility report](COMPATIBILITY.md) for measurements, commands and gaps.

## Supported SQL

| Area | Scope |
| --- | --- |
| DDL | CREATE TABLE LIKE, RENAME TABLE, TRUNCATE TABLE, SET and DROP DEFAULT, ALTER TABLE ADD, DROP, MODIFY, CHANGE and RENAME COLUMN, FIRST and AFTER, named constraint and index changes, selected online DDL controls, multi-table DROP TABLE, inline prefix indexes, basic expression indexes, invisible columns |
| Catalog | DESCRIBE, SHOW [FULL] COLUMNS, SHOW INDEX, SHOW WARNINGS and SHOW ERRORS, selected system variables, KEY_COLUMN_USAGE, SHOW TABLES, SHOW CREATE TABLE, selected fields of information_schema.TABLES, COLUMNS, STATISTICS, PARTITIONS, TABLE_CONSTRAINTS, VIEWS, TRIGGERS, ROUTINES and SCHEMATA |
| Partitions | HASH, integer KEY, LINEAR, RANGE, LIST, COLUMNS, YEAR and HASH subpartition routing on supported keys, SELECT PARTITION and REMOVE PARTITIONING |
| Spatial | POINT columns, POINT(x,y), ST_X, ST_Y, ST_AsText, ST_Equals, ST_Distance, ST_SRID and ST_GeometryType for Cartesian points with SRID 0, spatial index declarations and validation, catalog visibility and DDL replay |
| Integrity | Column and table CHECK, generated expressions, foreign keys referencing unique keys, cascades and SET NULL |
| Additional types | DECIMAL up to 65 digits and scale 30, signed and unsigned integer widths through BIGINT, ENUM, and selected binary, BIT, SET, FLOAT and DOUBLE support |
| Tables | Arbitrary column counts, optional primary keys, INT, INTEGER, BIGINT, TINYINT, BOOL, BOOLEAN, VARCHAR(n), TEXT |
| Constraints | NULL, NOT NULL, constant and selected expression defaults, AUTO_INCREMENT, primary and unique keys including composite keys |
| Writes | INSERT VALUES and INSERT SELECT, INSERT IGNORE, REPLACE, ON DUPLICATE KEY UPDATE, single-table UPDATE and DELETE, multiple assignments evaluated left to right |
| Expressions | Positional parameters, integer addition, subtraction and multiplication, comparisons, AND, OR, IS NULL, IS NOT NULL, IN and selected CASE, ROUND, ABS, COALESCE, NULLIF, DIV, XOR and null-safe equality expressions |
| Indexes | Inline indexes, CREATE INDEX and CREATE UNIQUE INDEX on existing data. Primary, unique and secondary indexes are maintained on writes |
| Stored objects | Simple writable views, integer, decimal, text and temporal procedure parameters, declarations, SELECT INTO, IF, WHILE, LOOP and REPEAT, stored functions in projections, BEFORE assignments and AFTER row triggers |
| Binary bitwise operators | Use `_binary X'000F'`, `UNHEX` or binary columns for fixed-width byte operations. A bare bit literal such as `b'101'` shifts numerically. Bound strings initially shift as bytes. A numeric binding can cause MySQL to reprepare the statement and treat strings as integers. Equal-length binary masks preserve leading zeros. `BIT_COUNT` counts bits across the full byte string. |
| UUIDs | Each call to `UUID()` returns a version 1 identifier. `UUID_SHORT()` returns an unsigned integer with the low byte of the server ID in its high byte. The counter is shared within a native process or WASM instance and can repeat across restarts or instances. Use `IS_UUID` to validate text and `UUID_TO_BIN` to store 16 bytes. If you pass 1 to reorder time fields, pass 1 to `BIN_TO_UUID` when reading. |
| IP addresses | `INET_ATON` and `INET_NTOA` convert IPv4 integers. `INET6_ATON` and `INET6_NTOA` convert 4-byte and 16-byte addresses. Use `IS_IPV4` and `IS_IPV6` on text, and `IS_IPV4_COMPAT` and `IS_IPV4_MAPPED` on packed bytes. |
| Numeric bitwise operators | `&`, <code>&#124;</code>, `^`, `~`, `<<`, `>>` on 64-bit integers. The embedded API returns unsigned results as decimal strings. |
| String selection | ELT, MAKE_SET, EXPORT_SET with up to 64 mask bits |
| Temporal | DATE, DATETIME, TIME, TIMESTAMP, fractional seconds, TIMESTAMPADD, TIMESTAMPDIFF, DATE_FORMAT, TIME_FORMAT, TIMEDIFF, ADDTIME, SUBTIME, MAKETIME, TIME_TO_SEC, SEC_TO_TIME, MONTHNAME, DAYNAME, PERIOD_ADD, PERIOD_DIFF, MAKEDATE, TO_DAYS, TO_SECONDS, FROM_DAYS, WEEK, WEEKOFYEAR, YEARWEEK, UTC defaults, DATE_ADD, DATE_SUB, DATEDIFF and selected calendar functions |
| JSON | JSON columns and constructors, extraction with paths or arrows, validation, containment, selected mutations and inspection functions |
| Query composition | Nonrecursive and simple recursive CTEs, derived tables, UNION, INTERSECT and EXCEPT with DISTINCT or ALL, scalar, EXISTS and IN subqueries with selected qualified correlations, HAVING |
| Windows | Named and inline windows, ROW_NUMBER, RANK, DENSE_RANK, PERCENT_RANK, CUME_DIST, NTILE, LAG, LEAD, FIRST_VALUE, LAST_VALUE, NTH_VALUE and aggregates. ROWS supports integer offsets and parameters. RANGE supports numeric offsets and single-unit temporal intervals on one ordering column, plus CURRENT ROW and unbounded endpoints. |
| Scalar expressions | Selected CAST conversions, IF, IFNULL, CONCAT, SUBSTRING, LENGTH, CHAR_LENGTH, MOD, CEIL, FLOOR and other numeric and string functions |
| Reads | DISTINCT, LIMIT, OFFSET, named columns, wildcards, aliases, WHERE, chained INNER and LEFT JOIN with an equality between columns, GROUP BY and ORDER BY with columns, aliases, positions and simple expressions |
| Aggregates | DISTINCT on single input fields, COUNT(*), COUNT(column), MIN, MAX, SUM and AVG. NULL inputs are skipped. Integer and fixed-point SUM and AVG return decimal strings. AVG uses four extra fractional digits within the supported precision |

Use a named window to share a partition and ordering across functions. Here each row shows the number of orders so far and the total for the current order and up to two previous orders.

```sql
SELECT customer_id, order_id,
       COUNT(*) OVER customer_orders AS orders_so_far,
       SUM(amount) OVER (customer_orders ROWS 2 PRECEDING) AS rolling_total
FROM orders
WINDOW customer_orders AS (PARTITION BY customer_id ORDER BY order_id)
ORDER BY customer_id, order_id;
```

Use `OVER customer_orders` to reuse a window that already has a frame. MySQL treats `OVER (customer_orders)` as inheritance and rejects a parent that has a frame. Each SELECT can define up to 127 windows, including inline definitions. Multiple direct references count once.

`LAG(points, 2, 0)` returns the value two rows back in the partition. The default of zero applies only when that row is missing. If the row exists and its value is NULL, the result stays NULL. `NTH_VALUE(points, 2)` selects the second row of the current frame. Use `ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING` for the second row of the entire partition.

Window functions run after grouping and HAVING. To rank customers with at least two orders, put the aggregate directly in the window ordering clause.

```sql
SELECT customer_id, SUM(amount) AS total,
       RANK() OVER (ORDER BY SUM(amount) DESC) AS customer_rank
FROM orders
GROUP BY customer_id
HAVING COUNT(*) >= 2
ORDER BY customer_rank, customer_id;
```

You can refer to select list items by position. In the query above, `GROUP BY 1` groups by customer ID and `ORDER BY 3, 1` sorts by rank and then customer ID. Positions start at 1 after expanding wildcards. A prepared parameter in `ORDER BY ?` is a constant and cannot select a sort column. When an alias matches a source column name, `GROUP BY` prefers the source column and `ORDER BY` prefers the alias.

With `ONLY_FULL_GROUP_BY` enabled, you can select a column if the grouping keys determine its value. For example, when `customers.id` is a primary key, this query can return the customer name even if two customers share a name.

```sql
SELECT c.id, c.name, COUNT(o.order_id) AS order_count
FROM customers c LEFT JOIN orders o ON o.customer_id = c.id
GROUP BY c.id
ORDER BY c.id;
```

A nullable unique key can have multiple NULL values. Use `WHERE email IS NOT NULL` if you group by a unique email address and want to exclude customers without one. When grouping checks are disabled, avoid relying on which value is returned for a column that varies within a group.

For a rolling time period, use `RANGE` with a single date or datetime column. For example, `SUM(amount) OVER (ORDER BY ordered_at RANGE INTERVAL 7 DAY PRECEDING)` includes both endpoints and all rows tied at the current timestamp. For TIME durations, use clock units such as HOUR or MINUTE. Calendar units on TIME can produce different results from MySQL.

Indexes use persistent ordered maps from keys to sets of internal row IDs. Simple single-column equality filters and right-side equijoins can probe indexes. For joins without an index the engine builds a temporary lookup. Composite indexes enforce uniqueness where requested. Compound predicates and range queries currently scan. Each write updates a draft root that is published only after the entire statement succeeds. Forking shares the existing persistent trees and each branch maintains independent counters.

### Enabling a check on existing rows

You can add a check before cleaning up old data. While the check is disabled, inserts and updates can still introduce values that violate it. Enabling it validates every existing row. If validation fails, MyLiteDB returns error 3819 and leaves the check disabled.

```sql
ALTER TABLE orders ADD CONSTRAINT positive_amount CHECK (amount > 0) NOT ENFORCED;
SELECT order_id, amount FROM orders WHERE amount <= 0;
-- Correct the affected orders before enabling the check.
ALTER TABLE orders ALTER CHECK positive_amount ENFORCED;
```

A NULL amount passes this check. Declare the column `NOT NULL` if a value is required. Use `information_schema.TABLE_CONSTRAINTS.ENFORCED` to inspect the setting and `information_schema.CHECK_CONSTRAINTS.CHECK_CLAUSE` to inspect the expression. A single `ALTER TABLE` can drop several checks and foreign keys. An invalid drop leaves the original constraints in place.

### Migrating foreign keys

InnoDB tables need a supporting index whose leading columns match the foreign key in order. MyLiteDB creates one if needed. A wider explicit index can replace this automatic index. Dropping the constraint alone leaves its index in place.

```sql
CREATE TABLE owner (id INT PRIMARY KEY);
CREATE TABLE item (id INT PRIMARY KEY, owner_id INT,
  CONSTRAINT fk_owner FOREIGN KEY (owner_id) REFERENCES owner(id));
ALTER TABLE item ADD INDEX owner_items(owner_id, id);
ALTER TABLE item DROP FOREIGN KEY fk_owner;
ALTER TABLE item DROP INDEX owner_items;
```

Use `information_schema.STATISTICS` to check the current index name before dropping it. Query `information_schema.REFERENTIAL_CONSTRAINTS` for the parent key and actions, and `information_schema.KEY_COLUMN_USAGE` for the ordered column pairs.

### Importing child rows first

Use one connection for the entire import. Save the session setting before suspending checks and restore it in a cleanup step even when the import fails.

```sql
SET @saved_checks = @@session.foreign_key_checks, FOREIGN_KEY_CHECKS = 0;
SET @saved_unique = @@session.unique_checks, UNIQUE_CHECKS = 0;
-- Load tables and rows here.
SET FOREIGN_KEY_CHECKS = @saved_checks, UNIQUE_CHECKS = @saved_unique;
```

Each assignment reads the settings from the start of the statement. MyLiteDB tracks `unique_checks` for import scripts and continues enforcing unique indexes even when the setting is off. InnoDB also permits engines to check duplicates in this mode.

When using mysql2 with `execute("SET foreign_key_checks=?", [enabled])`, bind a JavaScript boolean. JavaScript numbers travel as DOUBLE and can cause MySQL error 1232. Use a consistent parameter type when reusing a prepared statement.

With foreign key checks off, parent deletes skip cascades and a child can reference a table that has yet to be created. The parent still needs compatible columns and a unique key when it is created. Re-enabling checks leaves existing orphans in place. Check imported rows explicitly before relying on referential integrity.

New connections inherit the global setting. On the four tested MySQL releases, explicitly assigning `DEFAULT` to the session variable returned the inverse of the global setting. Use the saved value or an explicit `ON` to restore enforcement.

### Changing secondary indexes

Use `ALTER INDEX` to hide a secondary index from ordinary lookups while keeping it up to date. An invisible unique index still rejects duplicates. Check `SHOW INDEX` or `information_schema.STATISTICS.IS_VISIBLE` to see the current setting.

```sql
CREATE INDEX by_customer ON orders(customer_id) INVISIBLE;
ALTER TABLE orders ALTER INDEX by_customer VISIBLE;
ALTER TABLE orders RENAME INDEX by_customer TO orders_customer;
```

One ALTER TABLE can swap two index names. Both source names must exist before the statement starts. A failed rename leaves the table unchanged. A successful swap can produce warning 1025 for collisions while updating index statistics. Use `SHOW WARNINGS` immediately after the statement to inspect them.

## Writing rows and handling conflicts

An INSERT SELECT reads a snapshot of its source before writing to the destination. This also applies when the source and destination are the same table. Large copies can require substantial memory.

| Write | Behavior |
| --- | --- |
| INSERT IGNORE | Skips duplicate rows and records warnings. Selected out-of-range integers are clipped and oversized character values are truncated. |
| REPLACE | Removes rows that conflict with a unique key and inserts the replacement. The affected count includes removed rows. |
| ON DUPLICATE KEY UPDATE | Updates the existing row. A new row counts as one, a changed row counts as two and an unchanged row counts as zero. A socket client using FOUND_ROWS receives one for an unchanged row. |

Use a row alias such as `AS incoming` for the proposed values. The older `VALUES(column)` form raises a deprecation warning. Use `SHOW WARNINGS` immediately after the write. A subsequent SELECT clears the diagnostic list. Numeric SQL errors can be inspected with `SHOW ERRORS`. The supported forms include `LIMIT offset, count` and `SHOW COUNT(*) WARNINGS`.

The session accepts an empty SQL mode, DEFAULT, or combinations of ONLY_FULL_GROUP_BY, NO_UNSIGNED_SUBTRACTION, NO_AUTO_VALUE_ON_ZERO, STRICT_TRANS_TABLES, STRICT_ALL_TABLES, NO_ENGINE_SUBSTITUTION and TIME_TRUNCATE_FRACTIONAL. Strict mode rejects selected out-of-range writes. NO_AUTO_VALUE_ON_ZERO preserves an explicit zero in an AUTO_INCREMENT column.

REPLACE and duplicate-key updates reject tables with triggers. Conflicts involving multiple secondary unique indexes can resolve in a different order from InnoDB. Warning text, generated identifiers and all combinations of IGNORE with other constraints need further testing.

## Transactions and scripts

```js
const db = new MyLiteDB();
db.exec("CREATE TABLE ledger (id INT PRIMARY KEY, amount INT); INSERT INTO ledger VALUES (1, 10)");
try {
  db.query("START TRANSACTION");
  db.query("UPDATE ledger SET amount = amount + ? WHERE id = 1", [5]);
  db.query("SAVEPOINT revised");
  db.query("DELETE FROM ledger");
  db.query("ROLLBACK TO SAVEPOINT revised");
  db.query("RELEASE SAVEPOINT revised");
  db.query("COMMIT");
  console.log(db.query("SELECT * FROM ledger").rows); // [{ id: 1, amount: 15 }]
} catch (error) {
  db.query("ROLLBACK");
  throw error;
} finally {
  db.close();
}
```

Each handle has one transaction. The following rules apply to isolated handles. BEGIN and START TRANSACTION commit an existing transaction before starting another. COMMIT and ROLLBACK support AND CHAIN. Rollback to a savepoint keeps that point and discards later ones. Reusing a name replaces the previous marker. A savepoint outside a transaction with autocommit enabled has no lasting effect. A failed DML statement leaves the transaction open. Generated IDs from successful inserts remain consumed after rollback. Non-temporary CREATE TABLE, CREATE INDEX, ALTER TABLE and permanent DROP TABLE implicitly commit preceding work. Temporary tables can be created outside transactions. Autocommit is on by default. After `SET autocommit=0`, the next ordinary table read or write begins a transaction. COMMIT and ROLLBACK leave the mode unchanged. Switching back with `SET autocommit=1` commits pending work. Inspect the session setting with `SELECT @@autocommit`.

fork() captures the current visible rows, including uncommitted edits, in a separate branch with no inherited transaction or savepoints. reset() rolls back active work, discards temporary tables and restores the default database. USE information_schema supports session selection only.

Use query(sql, params, { rowMode: 'array' }) to retain duplicate labels. exec(sql, { rowMode: 'array' }) parses a whole script up front and executes it statement by statement, returning one result per statement. It stops on execution errors. Earlier successful statements remain effective unless explicitly rolled back. Use query for bound parameters.

See [sql-ddl-kit integration and reproduction notes](KIT.md) for the native client and the optional mysql-wasm catalog adapter.

### Cross-database queries

A new instance starts in the reserved `ddl_test` database. Use qualified names to access another database without changing the current one. Run this example in a fresh instance with `db.exec()`.

```sql
CREATE DATABASE shop;
CREATE DATABASE warehouse;
USE shop;
CREATE TABLE orders(id INT PRIMARY KEY, sku INT);
CREATE TABLE warehouse.stock(sku INT PRIMARY KEY, qty INT);
INSERT INTO orders VALUES(1, 42);
INSERT INTO warehouse.stock VALUES(42, 7);
SELECT o.id, s.qty FROM orders o
JOIN warehouse.stock s ON o.sku = s.sku;
```

The result is one order with seven units available. Dropping the selected database clears the selection. Use `USE ddl_test` to return to the default. Views, procedures and triggers can reuse names across databases. A qualified CALL runs with the procedure’s database selected and restores the caller’s selection afterward. Test complex dependencies on MySQL.

## Shared sessions and stored objects

Use `FOR SHARE` for a shared row lock. Within a transaction, another reader can acquire the same shared lock. A competing `FOR UPDATE NOWAIT` fails until the other reader releases it. Named locks acquired with `GET_LOCK(name, 0)` belong to the connection. Repeated acquisitions require matching releases. Commit and rollback preserve them. Reset or close releases them. Use a timeout of zero because positive waits are not implemented.

The npm package exports `MyLiteDB` from `mylitedb` and `initMyLiteDB` from `mylitedb/browser`. TypeScript declarations describe object rows, array rows, prepared statements and SQL errors. The native socket executable is distributed separately.

A session shares committed data with its parent. A fork has independent data. Both run in Rust, including in a browser.

```js
const store = new MyLiteDB();
store.exec(`
  CREATE TABLE stock(id INT PRIMARY KEY, qty INT);
  CREATE TABLE audit_log(n INT);
  CREATE VIEW available AS SELECT * FROM stock WHERE qty > 0;
  CREATE TRIGGER qty_log AFTER UPDATE ON stock FOR EACH ROW
    INSERT INTO audit_log VALUES(NEW.qty);
  CREATE PROCEDURE replenish(IN delta INT)
    UPDATE stock SET qty = qty + delta WHERE id = 1;
  INSERT INTO stock VALUES(1,4);
  CALL replenish(1);
`);
const reader = store.session();
try {
  store.exec('BEGIN; UPDATE stock SET qty=99 WHERE id=1');
  console.log(reader.query('SELECT qty FROM available').rows); // [{qty:5}]
  try {
    reader.query('SELECT * FROM stock WHERE id=1 FOR UPDATE NOWAIT');
  } catch (error) {
    if (error.errno !== 3572) throw error;
  }
  store.query('ROLLBACK');
  console.log(reader.query('SELECT n FROM audit_log').rows); // [{n:5}]
} finally {
  reader.close();
  store.close();
}
```

The Rust API uses `Database::session()`. Open shared sessions outside transactions without temporary tables. Use `SET SESSION TRANSACTION ISOLATION LEVEL` followed by `READ UNCOMMITTED`, `READ COMMITTED`, `REPEATABLE READ` or `SERIALIZABLE` to change the default for future transactions. Omit `SESSION` for a one-transaction override before `BEGIN`. A shared repeatable-read transaction establishes its snapshot on its first consistent table read. Use `START TRANSACTION WITH CONSISTENT SNAPSHOT` to establish it immediately. Under read committed, MySQL ignores this option and emits warning 138.

Use `START TRANSACTION READ ONLY` to reject writes and `FOR UPDATE` with error 1792. Shared locking reads with `FOR SHARE` remain available. `SET SESSION TRANSACTION READ ONLY` changes the connection default. `START TRANSACTION READ WRITE` overrides it for one transaction. Chaining with `COMMIT AND CHAIN` or `ROLLBACK AND CHAIN` preserves the previous transaction’s characteristics.

Under `SERIALIZABLE`, a plain single-table read takes shared locks inside an explicit transaction or with autocommit disabled. A standalone autocommit read can still see the previous committed version while another session writes. The same restrictions on query shape apply as for `FOR SHARE`.

Under `READ UNCOMMITTED`, a plain read can see successful statements from another session’s unfinished transaction. Those rows can change or disappear on rollback or disconnect. Use this level to test dirty reads. A locking read still checks for conflicts, and committing the reader’s own changes does not publish another session’s writes.

Locking reads and writes use current committed rows. Disjoint updates can merge on commit. Single-table locking reads support FOR UPDATE, NOWAIT and SKIP LOCKED. Embedded conflicting writes return 1205 immediately. NOWAIT returns 3572. The server uses the session innodb_lock_wait_timeout value for blocked writes, defaulting to 50 seconds. When the server detects a deadlock, it rolls back the transaction with the lowest estimated weight in the cycle. The victim receives error 1213 with SQLSTATE 40001. Retry the whole transaction. A lock timeout (1205) can leave earlier writes pending, so roll back before retrying.

Inspect `information_schema.innodb_trx` for `trx_weight`, `trx_rows_modified`, `trx_rows_locked`, `trx_lock_structs`, `trx_isolation_level` and `trx_is_read_only`. Lock counts approximate small tables and can differ from InnoDB on multi-page scans and secondary indexes.

Commit, full rollback, reset and close release locks. A new BEGIN and ordinary non-temporary table DDL commit pending shared writes. Locking reads support LIMIT with simple column ordering. Shared handles do not support temporary tables.

### Column permissions

To let an editor change a quantity without reading costs, grant access to specific columns. Run these statements as an administrator with an existing table and account.

```sql
GRANT SELECT (id, qty), UPDATE (qty) ON ddl_test.stock TO 'editor'@'localhost';
SHOW GRANTS FOR 'editor'@'localhost';
REVOKE SELECT (qty) ON ddl_test.stock FROM 'editor'@'localhost';
```

After the revoke, the editor can still run `UPDATE stock SET qty=5 WHERE id=1`. The expression `qty=qty+1` reads the old quantity and requires `SELECT (qty)`. A wider table or schema grant still applies. Inspect explicit column grants in `information_schema.COLUMN_PRIVILEGES`.

For a joined `SELECT` on base tables, grant access to columns used in the result, filters and join conditions. For example, `SELECT s.qty FROM stock s JOIN orders o ON s.id=o.stock_id` needs `SELECT (qty,id)` on `stock` and `SELECT (stock_id)` on `orders`. MyLiteDB checks both sides of `USING` on all profiles, following MySQL 26.10. Earlier releases tested allowed an unselected key without a column grant. Subqueries, joined writes, duplicate-key updates and writes through views can require broader grants. MyLiteDB records `REFERENCES` grants but does not enforce all foreign key creation permissions.

### View permissions

A reader needs `SELECT` on the view. With the default `SQL SECURITY DEFINER`, the definer needs access to the underlying tables. With `SQL SECURITY INVOKER`, the caller needs that access. For example, the following view lets a reader see positive stock without a direct grant on `stock`. Create both accounts first and run these statements as an administrator in `ddl_test`.

```sql
GRANT SELECT ON ddl_test.stock TO 'inventory'@'localhost';
CREATE DEFINER='inventory'@'localhost' SQL SECURITY DEFINER VIEW available_stock
  AS SELECT id, qty FROM stock WHERE qty > 0;
GRANT SELECT ON ddl_test.available_stock TO 'reader'@'localhost';
```

For a narrower grant on this view, use `GRANT SELECT (id) ON ddl_test.available_stock TO 'reader'@'localhost'` in place of the full view grant. The reader can select `id`. Reading `qty` in a projection or filter fails with 1143 and `SELECT *` fails with 1142. Column grants use the output names of the view, including aliases. MyLiteDB resolves aliases, wildcards, nested views, joins and numeric addition, subtraction and multiplication. A left join makes the right side nullable in the view metadata, even when the source column is declared `NOT NULL`. Views with unsupported expressions or more than 64 layers can be absent from column metadata. It filters `information_schema.COLUMNS` using the caller’s table and column privileges, retaining the original ordinal positions.

For a writable view, grant `INSERT` and `UPDATE` using its output names. For example, `GRANT SELECT (id), UPDATE (qty) ON ddl_test.available_stock TO 'editor'@'localhost'` lets the editor run `UPDATE available_stock SET qty=5 WHERE id=1`. Incrementing the old value with `qty=qty+1` also requires `SELECT (qty)`.

The server rechecks base-table privileges when a view is used. If a definer loses access to `qty`, a view that simply projects `id, qty` can still return `id`. The `available_stock` view above also uses `qty` in its filter, so even a request for `id` still needs that grant. Queries using `*`, sorting or join conditions need the corresponding output privileges. For simple writable views, each effective account needs the corresponding privilege on the columns written in the next view or base table. A table-wide grant also works. The server checks `SELECT` separately for filters and expressions that read old values. Revoking one of these privileges can cause a prepared write to fail with error 1356 on its next execution. View creation requires `CREATE VIEW` and read access to the referenced tables. Replacing or altering a view also requires `DROP`. An `ALTER VIEW` that omits the definer or security mode retains the previous value. The definer and accounts with `SHOW VIEW` can inspect the stored query in `information_schema.VIEWS`. Its formatting can differ from MySQL.

### Writes through filtered views

Simple views over one table or another writable view can expose all visible columns or a list of direct column references, including aliases and reordered columns. Use `WITH CHECK OPTION` to reject writes that would make a row invisible.

```sql
CREATE VIEW positive_stock AS SELECT id, qty FROM stock WHERE qty > 0;
CREATE VIEW small_stock AS
  SELECT qty AS units, id FROM positive_stock WHERE qty < 10
  WITH CASCADED CHECK OPTION;
```

An insert of zero units through `small_stock` fails with error 1369 because the lower view requires a positive quantity. With `LOCAL` instead, the insert succeeds and the new row is invisible through both views. Lower views that specify their own checks still enforce them. Omitting the keyword before `CHECK OPTION` defaults to `CASCADED`.

An ordinary failed check rolls back the entire statement. `INSERT IGNORE` skips the rejected row and reports a warning. Inspect `CHECK_OPTION` and `IS_UPDATABLE` in `information_schema.VIEWS`. Views with joins, aggregates or computed projection expressions are read-only in MyLiteDB.

### Routine permissions

Procedures and functions default to `SQL SECURITY DEFINER`. The caller needs `EXECUTE`. The definer also needs `EXECUTE` and the privileges required by the procedure body. With `SQL SECURITY INVOKER`, the body uses the caller’s privileges. For example, to let a client append a value without granting direct table writes, run the following as an administrator in `ddl_test` with both accounts already created.

```sql
CREATE TABLE sink(v INT);
CREATE DEFINER='owner'@'localhost' PROCEDURE record_value(n INT)
  SQL SECURITY DEFINER INSERT INTO sink VALUES(n);
GRANT INSERT ON ddl_test.sink TO 'owner'@'localhost';
GRANT EXECUTE ON PROCEDURE ddl_test.record_value TO 'owner'@'localhost';
GRANT EXECUTE ON PROCEDURE ddl_test.record_value TO 'client'@'localhost';
```

Grant `CREATE ROUTINE` on `ddl_test.*` to let a user create procedures or functions. When binary logging is enabled, nonadministrators also need `log_bin_trust_function_creators=ON` to create a function. Use a literal account for an explicit definer. To specify another account on a procedure, function or trigger, a nonadministrator needs the global `SET_ANY_DEFINER` privilege. Naming a protected system account also requires `SYSTEM_USER`. Naming a missing account also requires `ALLOW_NONEXISTENT_DEFINER`. A call that needs the missing account fails with error 1449.

With the default `automatic_sp_privileges=ON`, a creator who lacks either `EXECUTE` or `ALTER ROUTINE` receives both on the new routine. Dropping it removes its object grants. With this setting off, creators receive no automatic privileges and explicit grants survive a routine drop. Dropping a routine requires `ALTER ROUTINE` and, if its definer has `SYSTEM_USER`, the same system privilege.

Routine-specific grants and revocations apply on the next operation. For database-level routine privileges, run `USE ddl_test` again. Reconnect for global changes.

### Changing routine characteristics

Use `ALTER PROCEDURE` or `ALTER FUNCTION` with the same privileges required for dropping the routine. For example, this change makes the caller responsible for the privileges used by the procedure body.

```sql
ALTER PROCEDURE ddl_test.record_value SQL SECURITY INVOKER
  MODIFIES SQL DATA COMMENT 'Records a value using caller permissions';
```

The body, definer, grants and original SQL mode stay in place. An empty comment leaves the previous comment intact. Inspect `SECURITY_TYPE`, `ROUTINE_COMMENT`, `SQL_DATA_ACCESS` and `IS_DETERMINISTIC` in `information_schema.ROUTINES`. Data access declarations describe the routine. They do not restrict what its statements can do. Set determinism at creation time. Only SQL bodies are supported.

### Calling an integer procedure

Over the classic protocol, a successful procedure that emits rows returns each `SELECT` result in order, followed by a final status packet. For example, with mysql2, `const [[rows, status]] = await connection.query("CALL list_items()")` reads one result set and its status. Keep `MULTI_RESULTS` enabled for such calls. A `SELECT ... INTO` stores values locally and emits no result set. The embedded API still returns only the final statement result.

A failed `CALL` can still leave changes. With autocommit on, successful writes before the failing statement stay committed. In an explicit transaction, use `ROLLBACK` to undo those writes. An unhandled error stops the rest of the SQL batch and leaves output variables unchanged. A streaming client can receive earlier result sets before the error.

For prepared calls, use session variables such as `CALL reserve_units(?, @leftover)` followed by `SELECT @leftover` on the same connection. A binary client that negotiates `CLIENT_PS_MULTI_RESULTS` can also receive bound `OUT` and `INOUT` parameters as an extra result row. In our MySQL 8.4 test, enabling this flag manually in mysql2 caused the connection to close after reading the row.

Procedure parameters, function parameters and returns, and local variables support `TINYINT`, `SMALLINT`, `MEDIUMINT`, `INT`, `INTEGER` and `BIGINT`, with optional `UNSIGNED`. In strict mode, values outside the declared range raise error 1264. For example, assigning 256 to a `TINYINT UNSIGNED` output fails and leaves the caller’s variable unchanged.

`DECIMAL(p,s)` supports up to 65 digits and 30 fractional places. Each assignment rounds independently. Passing `1.2345` through a `DECIMAL(6,3)` input and then a `DECIMAL(4,2)` output produces `1.235` and then `1.24`. Each rounding step produces a note with code 1265. Use strings for exact values that would lose precision as JavaScript numbers.

Temporal declarations include `DATE`, `TIME`, `DATETIME`, `TIMESTAMP` and `YEAR`. Use 0 to 6 fractional digits for time values. For example, `DATETIME(3)` rounds `2024-02-29 23:59:59.9995` to `2024-03-01 00:00:00.000`. With `TIME_TRUNCATE_FRACTIONAL` the same value becomes `2024-02-29 23:59:59.999`. Use numeric time zone offsets to test `TIMESTAMP` conversions. A timestamp copied to a session output variable retains the displayed string when the time zone changes.

`VARCHAR(n)` counts characters and `TEXT` allows up to 65,535 encoded bytes. Input conversion follows the caller’s SQL mode. Assignments and returns use the mode stored when the routine was created. For example, a strict caller passing four characters to a `VARCHAR(3)` input gets error 1406. Assigning three characters to a `VARCHAR(2)` local inside a strict procedure raises 1265. A procedure created with an empty SQL mode truncates that assignment and issues a warning. Inspect `information_schema.ROUTINES.SQL_MODE` to see the stored setting.

Use parameter and local names that differ from SQL keywords and unqualified column names. Declare locals at the start of the procedure. Each invocation starts with fresh local values. The following example reads five units, reserves two and returns the remaining quantity.

```js
import { MyLiteDB } from 'mylitedb';
const db = new MyLiteDB();
try {
  db.exec(`
    CREATE TABLE stock (id INT PRIMARY KEY, qty INT);
    INSERT INTO stock VALUES (1, 5);
    CREATE PROCEDURE reserve_units(IN requested INT, OUT remaining INT)
    BEGIN
      DECLARE available INT;
      SELECT qty INTO available FROM stock WHERE id = 1;
      IF requested > 0 AND requested <= available THEN
        UPDATE stock SET qty = qty - requested WHERE id = 1;
        SET remaining = available - requested;
      ELSE
        SET remaining = available;
      END IF;
    END;
    CALL reserve_units(2, @leftover);
  `);
  console.log(db.query('SELECT @leftover AS qty').rows); // [{ qty: 3 }]
} finally {
  db.close();
}
```

Use `INOUT` for a session variable that supplies an input and receives a new value. OUT and INOUT values become visible after successful completion. The engine limits each procedure call to 100,000 execution steps, including branches and assignments. This protects synchronous callers from unbounded loops. Exceeding the limit raises error 1317.

Triggers use their definer’s current grants and default roles. A server administrator can set an explicit account with `CREATE DEFINER='owner'@'localhost' TRIGGER ...`. The definer needs TRIGGER on the source table, SELECT to read OLD or NEW, UPDATE to assign NEW, and appropriate grants on the destination. A locked account can serve as a definer. A missing account causes error 1449 when a write invokes the trigger. The catalog shows triggers to users with TRIGGER on the source table.

With binary logging enabled, non-admins need `log_bin_trust_function_creators=ON` and TRIGGER to create a trigger under their own account. This setting affects trigger creation only in MyLiteDB. Trigger definers can read OLD and NEW fields with individual SELECT grants and assign NEW fields with individual UPDATE grants. Writes to other tables still require table privileges.

A BEFORE INSERT or UPDATE trigger can assign multiple columns with successive `SET NEW.column` statements. Both BEFORE and AFTER triggers support nested `IF`, `ELSEIF`, `ELSE` and `SIGNAL SQLSTATE` with a literal message. A BEFORE DELETE trigger can check OLD values and signal an error. AFTER triggers can run a sequence of INSERT, UPDATE and DELETE statements. Declare integer locals at the beginning of the block with `DECLARE n INT DEFAULT 0`. Defaults can reference earlier locals and available OLD or NEW columns. Each row gets a fresh set of locals. A missing privilege on a destination table raises an error only if execution reaches that write. Trigger locals also support `VARCHAR(n)` and `TEXT`.

Procedures and triggers can declare local variables at the start of nested `BEGIN ... END` blocks. A local is initialized each time the block runs. Its default can read an outer variable with the same name. After the block, that name refers to the outer variable again. Use `LEAVE` to exit a labeled block. Only loops accept `ITERATE`.

Use `DECLARE name CONDITION FOR SQLSTATE '45001'` to name an application error in a procedure or trigger. A procedure or trigger handler can catch multiple names, numbers or SQLSTATE values. A condition declared for a numeric error works in a handler. Only a condition declared for a SQLSTATE can be raised with `SIGNAL`.

```sql
CREATE PROCEDURE check_quantity(IN qty INT, OUT accepted INT)
BEGIN
  DECLARE invalid_qty CONDITION FOR SQLSTATE '45001';
  DECLARE missing_qty CONDITION FOR SQLSTATE '45002';
  DECLARE EXIT HANDLER FOR invalid_qty, missing_qty SET accepted=0;
  IF qty IS NULL THEN SIGNAL missing_qty;
  ELSEIF qty<0 THEN SIGNAL invalid_qty SET MYSQL_ERRNO=30001, MESSAGE_TEXT='Negative quantity';
  END IF;
  SET accepted=1;
END
```

In procedures, declare variables and conditions first, then cursors, then handlers. A nested block can open a cursor with the same name as an outer cursor. Leaving that block closes its cursor without disturbing the outer one.

When an error occurs, MyLiteDB checks the nearest block with a matching handler. Within that block, an error number takes priority over SQLSTATE, followed by a class such as `NOT FOUND` or `SQLEXCEPTION`. A `CONTINUE` handler resumes after the failed statement. An `EXIT` handler leaves the declaring block. For example, this procedure returns zero for an empty stock table and the first quantity otherwise.

```sql
CREATE PROCEDURE first_quantity(OUT amount INT)
BEGIN
  BEGIN
    DECLARE items CURSOR FOR SELECT qty FROM stock ORDER BY id;
    DECLARE EXIT HANDLER FOR NOT FOUND SET amount=0;
    OPEN items;
    FETCH items INTO amount;
    CLOSE items;
  END;
END
```

Use `SIGNAL SQLSTATE '01000'` for a warning that allows execution to continue. A procedure can catch it with `DECLARE CONTINUE HANDLER FOR SQLWARNING SET flagged=1`. An unhandled warning from the last executed statement appears in `SHOW WARNINGS` after `CALL`. A later statement in the body can clear it. Argument conversion warnings remain visible to the caller even when the procedure has a warning handler. Warnings signaled in a trigger stay local to that trigger.

Each trigger row gets its own handlers. A `CONTINUE` handler resumes after the statement that raised the condition. An `EXIT` handler leaves the block that declared it. This trigger sets a negative quantity to zero and then continues processing the row.

```sql
CREATE TRIGGER guard_quantity BEFORE INSERT ON stock FOR EACH ROW
BEGIN
  DECLARE CONTINUE HANDLER FOR SQLSTATE '45001' SET NEW.qty=0;
  IF NEW.qty<0 THEN SIGNAL SQLSTATE '45001'; END IF;
END;
```

In a trigger, use local variables for `GET STACKED DIAGNOSTICS` targets and variable indexes. If an AFTER trigger handles a duplicate key partway through a plain multi-row `INSERT ... VALUES`, the preceding rows remain visible. An error that escapes the trigger rolls back the firing statement and its trigger writes.

A procedure handler can run a compound block. Use `GET STACKED DIAGNOSTICS` to retrieve the original error number even after other statements execute in the handler. For example, this procedure records the error number for a missing quantity and then resumes after the signal.

```sql
CREATE PROCEDURE inspect_quantity(IN qty INT, OUT code INT)
BEGIN
  DECLARE CONTINUE HANDLER FOR SQLSTATE '45001'
  BEGIN
    DECLARE original_code INT;
    GET STACKED DIAGNOSTICS CONDITION 1 original_code = MYSQL_ERRNO;
    SET code=original_code;
  END;
  SET code=0;
  IF qty IS NULL THEN SIGNAL SQLSTATE '45001' SET MYSQL_ERRNO=30001; END IF;
END
```

A handler can catch errors with its own nested handlers. Otherwise errors raised inside it pass to an enclosing block. Handlers in its declaring block cannot catch those errors. Trigger bodies do not support cursor or handler declarations.

Use `GET CURRENT DIAGNOSTICS` or `GET DIAGNOSTICS` to read the latest statement's conditions. A handler starts with a copy of the triggering conditions. An assignment or another statement can replace that copy. Use `STACKED` to keep reading the original conditions. `ROW_COUNT` reflects the latest row count even with `STACKED`.

The following statements use previously declared local variables to inspect the last condition after a statement known to have generated at least one warning. A condition index starts at 1. An invalid index leaves the targets unchanged and adds error 1758 to the diagnostics.

```sql
GET DIAGNOSTICS count_found=NUMBER, changed=ROW_COUNT;
GET DIAGNOSTICS CONDITION count_found
    code=MYSQL_ERRNO, state_code=RETURNED_SQLSTATE, detail=MESSAGE_TEXT;
```

Outside a procedure, use session variables as targets. Run these statements on the same connection immediately after a failed write. Each successful read preserves the conditions for the next read.

```sql
GET DIAGNOSTICS @count_found=NUMBER, @changed=ROW_COUNT;
GET CURRENT DIAGNOSTICS CONDITION @count_found
    @code=MYSQL_ERRNO, @state_code=RETURNED_SQLSTATE, @detail=MESSAGE_TEXT;
SELECT @changed, @code, @state_code, @detail;
```

A procedure can mix local and session variables in one read. Use the text protocol for these statements. Preparing a standalone diagnostic read returns error 1295.

A literal `SIGNAL` can identify the object that caused a condition. For example, a stock check can attach the table, column, and constraint to a warning.

```sql
SIGNAL SQLSTATE '01001'
    SET MESSAGE_TEXT='Low stock', TABLE_NAME='stock',
        COLUMN_NAME='units', CONSTRAINT_NAME='minimum_stock';
GET DIAGNOSTICS CONDITION 1
    @tbl=TABLE_NAME, @col=COLUMN_NAME, @rule=CONSTRAINT_NAME;
SELECT @tbl, @col, @rule;
```

A bare `RESIGNAL` preserves the fields for an enclosing procedure handler. Unspecified names and origins on a user-defined signal are empty strings. In strict mode the limit is 128 characters for `MESSAGE_TEXT` and 64 characters for each name or origin.

Inside a procedure or trigger block, use `WHILE ... DO` to test before the first iteration or `REPEAT ... UNTIL` to run the body at least once. Label a loop to jump back to the start with `ITERATE` or exit with `LEAVE`. Each trigger invocation has a 100,000-step limit. Exceeding it returns error 1317 and rolls back the firing statement.

```sql
CREATE TRIGGER normalize_units BEFORE INSERT ON stock FOR EACH ROW
BEGIN
  units: LOOP
    IF NEW.qty IS NULL OR NEW.qty >= 0 THEN LEAVE units; END IF;
    SET NEW.qty=NEW.qty+12;
  END LOOP units;
END
```

Send each definition as one query. The client-side DELIMITER command is unnecessary.

```sql
CREATE TRIGGER validate_qty BEFORE INSERT ON stock FOR EACH ROW
BEGIN
  IF NEW.qty < 0 THEN
    SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='Negative stock';
  ELSEIF NEW.qty IS NULL THEN
    SET NEW.qty=0;
  END IF;
END
```

An error in a trigger rolls back the invoking statement and its trigger writes. Earlier successful statements in the same transaction remain pending. Triggers with the same table, event and timing run in creation order for each row. Use `FOLLOWS name` or `PRECEDES name` after `FOR EACH ROW` to change that order. Inspect `information_schema.TRIGGERS.ACTION_ORDER` for the current position and `SQL_MODE` for the trigger’s creation mode. The engine stages all base row changes before running AFTER triggers, so a trigger reading other rows can observe different values from MySQL.

### Scheduled event definitions

The native server starts with the event scheduler off. Use `SET GLOBAL event_scheduler=ON` to run enabled events in the background on a standalone server or a primary without an upstream source. Turning it on also runs overdue one-time events. Each invocation uses a fresh session with the definer's current privileges. The embedded WASM engine supports event definitions and metadata only.

```sql
CREATE EVENT cleanup
  ON SCHEDULE EVERY 2 HOUR STARTS '2036-01-01 02:03:04'
  ON COMPLETION PRESERVE DISABLE
  COMMENT 'Remove expired rows'
  DO DELETE FROM jobs WHERE expired=1;
SHOW EVENTS LIKE 'clean%';
SHOW CREATE EVENT cleanup;
ALTER EVENT cleanup RENAME TO cleanup_jobs ENABLE;
SELECT EVENT_NAME, EVENT_TYPE, STATUS, EVENT_DEFINITION
  FROM information_schema.EVENTS
  WHERE EVENT_SCHEMA=DATABASE();
DROP EVENT IF EXISTS cleanup_jobs;
```

Use `ON SCHEDULE AT '2036-01-01 02:03:04'` for a one-time event. Use `EVERY '1:30' HOUR_MINUTE` for 90 minutes or `EVERY '1-2' YEAR_MONTH` for 14 calendar months. Recurring schedules accept single units from SECOND through YEAR and compound units ending in whole seconds or larger fields. Numeric fractional hours round to the nearest hour, while recurring seconds discard the fractional part. The resulting period must be positive and at most one billion units. MySQL counts weeks in days, quarters in months, and compound periods in the smallest field. For example, `EVERY '600000:00' HOUR_MINUTE` counts as 36 million minutes. For `AT`, `STARTS` and `ENDS`, use a date or datetime literal, `NOW()`, `CURRENT_TIMESTAMP`, `CURRENT_DATE` or `CURDATE()`. You can add or subtract intervals, chain offsets, or nest `DATE_ADD` and `DATE_SUB`. Compound offsets such as `INTERVAL '2:30' HOUR_MINUTE` are also supported. The server resolves expressions when defining the schedule and stores the resulting timestamps to whole seconds. For example, `AT '2036-01-31' + INTERVAL 1 MONTH + INTERVAL 1 HOUR` resolves to `2036-02-29 01:00:00`. The body can be a single SELECT, INSERT, UPDATE, DELETE or CALL, or a compound block with local variables, loops, handlers and SQL statements. Use `SHOW CREATE EVENT` to recover SQL with its original literal quoting.

For example, run this in an isolated server with global variable administration privileges.

```sql
CREATE TABLE job_runs(id INT);
SET GLOBAL event_scheduler=ON;
CREATE EVENT record_run
  ON SCHEDULE AT CURRENT_TIMESTAMP + INTERVAL 1 SECOND
  ON COMPLETION PRESERVE
  DO INSERT INTO job_runs VALUES(1);
```

For an explicit schedule whose `AT` or `ENDS` is in the past, `ON COMPLETION PRESERVE` keeps the event disabled. MyLiteDB reports note 1544 unless you explicitly request `DISABLE`. With `ON COMPLETION NOT PRESERVE`, creation drops the expired event immediately with note 1588. Rescheduling an existing event instead returns error 1589 and keeps the previous definition.

A missing definer or missing `EVENT` privilege prevents the scheduled write. The scheduler still records the attempt. A recurring event can run again after you restore the exact account, grant `EVENT` on the schema and grant the privileges its statements need. An account lock prevents login and does not by itself stop a scheduled event.

Poll `SELECT * FROM job_runs` until the row appears. A preserved one-time event changes to `DISABLED` after its attempt. Check `LAST_EXECUTED` in `information_schema.EVENTS` for the attempt time. A failed write also sets that timestamp. Use `DROP EVENT record_run` to remove the definition and `SET GLOBAL event_scheduler=OFF` to stop scheduling on that server.

Use a compound body to perform several operations in one invocation. For example, with the `job_runs` table above, this event inserts three rows.

```sql
CREATE EVENT record_batch
  ON SCHEDULE AT NOW() + INTERVAL 1 SECOND
  DO BEGIN
    DECLARE n INT DEFAULT 10;
    WHILE n < 13 DO
      INSERT INTO job_runs VALUES(n);
      SET n=n+1;
    END WHILE;
  END;
```

Each successful write commits separately. If a later statement fails, earlier commits remain visible. Use a `CONTINUE` or `EXIT` handler to respond to a condition inside the event. Each statement runs with the event definer's privileges. Compound bodies currently exclude explicit transaction control, DDL and nested CALL statements.

The `EVENT` privilege on a schema controls event creation, changes, removal and visibility. Dropping the schema removes its events. Event DDL commits pending work.

## Limits

Use trusted inputs. This prototype implements a subset of MySQL behavior. Text columns use approximate case and accent folding by default. Table names and aliases are case sensitive. Mixed-type coercion is partial. Use matching types for joins. BOOLEAN values are stored as integers. BIGINT results outside the JavaScript safe range are returned as strings. Avoid unsafe JavaScript integer parameters. Failed inserts roll back allocated IDs, which can differ from InnoDB.

Use `SET time_zone='+05:30'` to change the session offset. The supported range is `-13:59` through `+14:00`. `SYSTEM` uses UTC in MyLiteDB. An explicit displacement such as `'2024-02-29 23:30:00-03:00'` converts to session time on insertion. A subsequent zone change shifts the displayed TIMESTAMP and leaves DATETIME unchanged.

`SET GLOBAL time_zone='+05:30'` sets the default for new and reset connections. Existing sessions keep their current zone until they issue `SET time_zone=DEFAULT` or choose another offset. `SET GLOBAL time_zone=DEFAULT` restores `SYSTEM`. The session and global settings are visible through `@@session.time_zone`, `@@global.time_zone`, SHOW VARIABLES and Performance Schema.

`SET PERSIST time_zone` applies and records a normalized offset. `SET PERSIST_ONLY time_zone` records the supplied text without applying it and requires both SYSTEM_VARIABLES_ADMIN and PERSIST_RO_VARIABLES_ADMIN. A native node applies the stored value at `restart()`. An unknown staged zone stays visible in the records and leaves the runtime zone at `SYSTEM`. `RESET PERSIST time_zone` removes the record and leaves the active setting unchanged.

Use `TIME_FORMAT(duration, '%T.%f')` to display elapsed hours and six fractional digits. For example, `TIME_FORMAT('-25:03:04.567', '%T.%f')` returns `-25:03:04.567000`. Use `%r` for a 12-hour clock. In both `DATE_FORMAT` and `TIME_FORMAT`, `%%` produces a percent sign and an empty format returns SQL NULL.

Use `TIMEDIFF(end, start)` for elapsed time between two clock values or two datetimes. Use `ADDTIME` and `SUBTIME` to shift a duration or datetime. For example, `ADDTIME('23:59:59','00:00:02')` returns `24:00:01`, while `ADDTIME('2024-02-28 23:59:59','00:00:01')` returns `2024-02-29 00:00:00`. For consistent date arithmetic across versions, use a typed date column or a full datetime literal. The 8.4 profile treats date-only strings in these calls as truncated times.

Use `MAKETIME(hours, minutes, seconds)` for signed durations. A negative hour applies to the whole duration, so `MAKETIME(-25, 59, 59.123)` returns `-25:59:59.123`. `SEC_TO_TIME` retains up to six decimal places. `TIME_TO_SEC` returns whole seconds and accepts a day prefix such as `'1 02:03:04'`.

Use `PERIOD_ADD(period, months)` and `PERIOD_DIFF(first, second)` for month arithmetic on `YYYYMM` or `YYMM` values. For example, `PERIOD_ADD(202312, 1)` returns `202401`, and `PERIOD_DIFF(202312, 202401)` returns `-1`. Month numbers outside 1 through 12 raise error 1210. Two-digit years 00 through 69 refer to 2000 through 2069, and 70 through 99 refer to 1970 through 1999.

`MAKEDATE(year, day)` counts from January 1 as day one. A positive day can carry into the next year. For example, `MAKEDATE(2021, 366)` returns `2022-01-01`.

Use `TO_DAYS(date)` for a MySQL day number and `FROM_DAYS(number)` to convert it back. For example, `FROM_DAYS(730544)` returns `2000-02-29`. `TO_SECONDS(datetime)` multiplies the day number by 86,400 and adds whole seconds since midnight. These functions use calendar dates. Use `UNIX_TIMESTAMP` for seconds since the Unix epoch.

The 8.4 profile returns a zero date for `FROM_DAYS(365)`. The newer profiles return `0000-12-31`. Use the mysql2 option `dateStrings: true` to read early dates without JavaScript date conversion.

Use `WEEK(date, mode)` and `YEARWEEK(date, mode)` with modes 0 through 7. For ISO weeks, `WEEKOFYEAR(date)` is equivalent to `WEEK(date, 3)`. For example, January 1, 2021 belongs to week 53 of 2020, so `YEARWEEK('2021-01-01', 3)` returns `202053`. Pair `%x` with `%v` in `DATE_FORMAT` for the ISO week year and week number.

`SET SESSION default_week_format=3` changes the mode for `WEEK(date)`. The one-argument `YEARWEEK(date)` always uses mode 0. New sessions inherit the global setting, and `SET SESSION default_week_format=DEFAULT` picks up the current global value.

`UNIX_TIMESTAMP(value)`, `FROM_UNIXTIME(seconds[, format])` and `CONVERT_TZ(value, from_zone, to_zone)` support named zones, numeric offsets and fractional seconds. Conversion functions can handle dates beyond 2038. TIMESTAMP columns retain their narrower range.

Native and embedded builds include 598 names from IANA tzdata 2026c. For example, `SET time_zone='America/New_York'` applies seasonal offsets. During a repeated hour, an ambiguous local time resolves to the earlier instant. Include an explicit displacement to select the second occurrence. During a skipped hour, conversion functions use the transition boundary and preserve fractional seconds. Strict TIMESTAMP inserts reject the missing time with error 1292.

The embedded data follows the 32-bit transition block used by MySQL's zone import tool. Beyond the last recorded change, the last offset continues. MyLiteDB does not read host zone files at runtime. MySQL installations with empty zone tables, a different release of tzdata or custom transition tables can return different results.

For character set discovery, use `SHOW CHARACTER SET` (or `SHOW CHARSET`) and `SHOW COLLATION` with optional `LIKE` or `WHERE` filters. The `information_schema` tables `CHARACTER_SETS`, `COLLATIONS` and `COLLATION_CHARACTER_SET_APPLICABILITY` expose the same inventory for joins. The 41 character sets and 286 collations describe MySQL metadata. MyLiteDB still requires utf8mb4 for `SET NAMES` and implements a subset of its comparison rules.

Use `CONVERT(expr USING charset)` to transcode text or interpret binary data in a specified character set. For example, `HEX(CONVERT('€' USING latin1))` returns `80` and `CONVERT(X'C3A9' USING utf8mb4)` returns `é`. Use `USING binary` to retrieve the source bytes. A character that cannot be represented in Latin-1 becomes `?`. Malformed UTF-8 binary input returns `NULL` with warning 1300.

A literal introducer tells MyLiteDB how to read the bytes in that literal. For example, `_latin1 X'80'` returns `€`, while `HEX(_latin1 X'80')` returns `80`. Use `CHAR_LENGTH` to count characters and `LENGTH` to count bytes. Quoted and hexadecimal literals support `_utf8mb4`, `_utf8mb3`, `_latin1`, `_ascii`, `_ucs2`, `_utf16`, `_utf16le` and `_utf32`.

Use `CHARSET(expr)`, `COLLATION(expr)` and `COERCIBILITY(expr)` to inspect string literals and declared columns in SELECT lists and WHERE clauses. For example, `SELECT COLLATION('a' COLLATE utf8mb4_bin), COERCIBILITY('a' COLLATE utf8mb4_bin)` returns `utf8mb4_bin` and 0. An explicit collation takes precedence over the column's collation in direct equality and LIKE comparisons. Derived expressions have partial support, especially when combining multiple character sets.

Unsupported native features include full temporal semantics, full collation rules, general spatial queries, arbitrary correlations and window frames, full SQL expression grammar and InnoDB crash recovery. Some MySQL table and index options may be ignored. Queries can materialize intermediate rows in memory.

## Optional real MySQL backend

The earlier Node-only server module remains available for legacy tests. The native engine and the standalone comparison suite run independently of this module. It starts a disposable local Docker container with tmpfs storage, networking disabled and a Unix socket. It requires a locally available image such as mysql:26.10, a host that supports binding Unix sockets into Docker, and mysql2 (tested with 3.27.0). The default embedded engine never starts Docker. The two backends have separate state.

```sh
npm install --no-save --package-lock=false mysql2@3.27.0
```

```js
import { openServer } from './server.mjs';

const server = await openServer({version: '26.10'});
try {
  await server.exec('CREATE TABLE t(id INT PRIMARY KEY); INSERT INTO t VALUES(1)');
  const { rows } = await server.query('SELECT * FROM t WHERE id=?', [1]);
  console.log(rows);
  const second = await server.session(); // independent mysql2 connection
  await second.end();
} finally {
  await server.close();
}
```

The server adapter uses asynchronous queries, a dedicated session and disposable root access. Keep scripts trusted. It does not implement fork(). The embedded engine remains synchronous and works in browsers.

## Server administration for tests

- `SET SESSION max_execution_time = 20000` stores a per-session value in milliseconds. The engine accepts the setting for compatibility and does not enforce a deadline.
- `SET PERSIST max_connections = 500` updates the global value and records it in `performance_schema.persisted_variables`. `SET PERSIST_ONLY` records a value without applying it. `RESET PERSIST [IF EXISTS] name` removes one record and `RESET PERSIST` clears them all. Neither reset changes the running value. The native server reapplies supported records at `restart()` and discards ordinary `SET GLOBAL` overrides. By default each node keeps its own records in memory until process exit. Standalone servers can [save settings to disk](#persisted-settings-across-processes). The legacy `innodb_log_file_size` record has no runtime effect.
- Query `VARIABLE_NAME` and `VARIABLE_SOURCE` in `performance_schema.variables_info` to distinguish compiled defaults, dynamic changes and settings loaded on restart. Other columns are unavailable.
- On TCP servers an account can use `KILL id` or `KILL CONNECTION id` to disconnect its own sessions on the same node. Killing another account's session requires `CONNECTION_ADMIN`. A protected target also requires `SYSTEM_USER`. Unknown IDs return error 1094 and insufficient privileges return error 1095. `KILL QUERY id` interrupts pending lock and GTID waits with error 1317 while leaving the session open. A CPU-bound statement already executing on the single engine thread cannot be interrupted.
- `LOCK TABLES` and `UNLOCK TABLES` track read/write locks on the current session and validate table access. Conflicting sessions receive error 1205 immediately; lock waits are not simulated. `ANALYZE TABLE` validates access and returns a MySQL-shaped `status / OK` result without collecting statistics.

## Verification and builds

Run the [standalone four-version comparisons](COMPATIBILITY.md#reproduce-without-docker) to test the Rust engine against real MySQL. See [phases 37–42](COMPATIBILITY.md#phases-3742) for tested behavior and remaining differences. Use strings for unsigned BIGINT parameters outside the JavaScript safe range and for JSON document input. JSON values are decoded on output. Temporal values use strings. The default clock uses UTC. SET time_zone supports fixed offsets.

For an optional differential test against MySQL 9.7 via mysql-wasm, use Node 24+ in this directory.

```sh
npm install --no-save --package-lock=false mysql-wasm@0.4.0
node test.mjs --compare
node relational.test.mjs --compare
node transactions.test.mjs --compare
```

The three suites compare returned fields for 62 statements. Local checks also cover constraint failures and branch isolation. Native Rust tests compare indexed and scanned reads across repeated writes and verify rollback on overflow.

```sh
cargo test --release --locked
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.100 --locked
sh build.sh
```

The benchmark reports medians across 11 warm batches of 500 forks and first inserts. It includes JavaScript binding costs and excludes initialization and cleanup.
