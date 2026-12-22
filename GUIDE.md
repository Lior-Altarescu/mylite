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

Use only with trusted local tests. The Unix directory permissions control access. The server accepts passwordless connections and does not verify usernames. TCP uses the separate authenticated mode below. Neither transport provides TLS. Keep the socket private. Each connection has its own prepared statements and transaction. The server handles individual requests up to 8 MiB. Prepared statements accept UTF-8 text through COM_STMT_SEND_LONG_DATA. A connection can buffer up to 8 MiB across its statements. The server joins chunks before UTF-8 decoding and clears them after execution, statement reset, close or connection reset. Arbitrary binary streams, multi-packet messages, complete type metadata and general ORM compatibility remain open.

For direct columns, text and prepared results use declared wire types for signed and unsigned integers from TINYINT through BIGINT, plus FLOAT, DOUBLE, DECIMAL, DATE, DATETIME and TIMESTAMP. The server follows direct columns through joins, views, derived tables and nonrecursive CTEs. Aliases and wildcards preserve those type codes even for empty and all-NULL results. The field descriptions include the unsigned flag and the display length and scale of DECIMAL columns. For example, a signed DECIMAL(20,6) has a display length of 22 including the sign and decimal point, and a scale of 6.

For exact BIGINT values in mysql2, set both `supportBigNumbers` and `bigNumberStrings` to true. Pass large inputs as decimal strings so JavaScript preserves every digit. A client that decodes large integers as JavaScript numbers can lose precision outside the safe integer range. Use `dateStrings` to keep dates as strings. Computed expressions can still use type inference from returned values.

Plain FLOAT and FLOAT(p) up to 24 bits round to single precision when assigned. For example, storing 16777217 produces 16777216. FLOAT(25) through FLOAT(53) use the DOUBLE path. The text protocol sends a decimal representation. Binary FLOAT fields use four bytes, so the client can expose extra fractional digits for values such as 0.1. The engine uses decimal storage internally and does not cover the full IEEE exponent range.

## TCP test servers

Run `npm install -D mylitedb@0.1.0-rc.8 mysql2` for this release. Use `mylitedb@latest` or `mylitedb@next` to follow an npm channel. These entry points run in Node. Native builds are included for Linux and macOS on x64 and arm64, plus Windows x64. The integration suite ran on Linux x64, native Windows x64, and Linux ARM64 under QEMU. Both macOS binaries were cross-compiled and still need a macOS runtime check. To build locally, run `cargo build --release --locked --manifest-path wire/Cargo.toml` and pass the output path as `executable`.

```js
import { MyLiteDBServer } from "mylitedb/server";

let server;
beforeAll(async () => {
  server = await MyLiteDBServer.start({ version: "8.4", port: 0, database: "app" });
  await server.query("CREATE TABLE t(id INT PRIMARY KEY)");
});
afterAll(async () => { await server?.stop(); });
```

- Pass `server.connectionOptions` to the application under test. The default administrative user is `root`. Override `user` and `password` at startup if needed. Keep options out of logs. The child reads configuration on standard input.
- `server.query(sql, params)` reuses one connection and returns rows or a result header. Use `await server.connect(options)` to open an independent mysql2 connection and call `end()` when finished.
- `MyLiteDBCluster.start({ replicas: 2 })` from `mylitedb/cluster` starts one primary and two replicas. Pass `coPrimary: true` for a writable first replica. The maximum replica count is 32. Stopping any node ends the shared process.
- `cluster.waitForReplication({ timeout: 5000 })` waits for every replica. `cluster.promote(i)` selects the current zero-based replica index, rejects stale histories and switches the old primary to read-only. Read `cluster.primary` again after promotion.
- For a single Jest or Vitest test, return the promise from `withServer` or `withCluster` in `mylitedb/testing`. See the [examples](README.md#tcp-and-replication).

### Fixtures and connections

Supply either `initFile` (a path or file URL) or `initSql` (SQL text) to the server or cluster. The script runs once in the selected database before the listener is ready. An SQL error or an open transaction rejects startup. Cluster nodes begin with independent copies of the same initialized state. Use SQL statements supported by the engine and omit mysql client commands such as SOURCE.

The [fixture example](README.md#load-a-fixture-and-connect-an-application) uses `MyLiteDBContainer`. Its builder also accepts `withUsername`, `withPassword` and `withInitSql`. The configured startup account is an administrator. Create additional SQL users for permission tests. `await server.createPool(options)` returns a mysql2 promise pool. Check out a single connection for an entire transaction and release it in a finally block. A node crash closes its managed pools. Create a fresh pool after restart.

### Reusing mysql2 connections

With mysql2 3.27.0, use `await server.createPool({ connectionLimit: 4, resetOnRelease: true })` to reset each session before another borrower uses it. On a dedicated connection, use `await connection.reset()`. The wire reset keeps the authenticated user, connection ID and current database. It rolls back unfinished writes, releases row and metadata locks, clears user variables and prepared handles, and reloads default roles and session settings. Prepare new handles after a reset. The embedded `Database::reset()` still restores the default database.

Use `rowsAsArray: true` for queries that return the same label more than once. This preserves column order and every value. Give columns distinct aliases when reading results as objects.

### Named clusters

The local rc.9 build assigns a unique name to each node. Read it with `getContainerName()` or `SELECT @@hostname`. Replication SQL uses that name and port 3306. `SHOW REPLICAS` and `SHOW REPLICA STATUS` report the same names. The names are local to one cluster. They do not register DNS records. Use `cluster.resolveSource(host, port)` to obtain the node and its TCP connection options.

For a testkit that creates the topology with SQL, start the nodes together and disable automatic replication. Set read-only restrictions for replicas as needed.

```js
import { withCluster } from "mylitedb/testing";

await withCluster(async (cluster) => {
  const [primary, replica] = cluster.nodes;
  await replica.query(
    "CHANGE REPLICATION SOURCE TO SOURCE_HOST=?, SOURCE_PORT=3306, SOURCE_AUTO_POSITION=1",
    [primary.getContainerName()],
  );
  await replica.startReplication();
  await cluster.waitForReplication();
}, { autoConfigure: false, aliases: ["orders-primary", "orders-replica"] });
```

The aliases array follows node order and requires one unique hostname per node. `pause()` and `resume()` suspend and restore replication links. They keep client SQL available.

### Reuse a cluster across tests

The local rc.9 testkit starts three nodes by default. Each slot keeps its original name and port after a reset. Use `MyLiteDBClusterTestkit.start(options)` and `await kit.stop()` in suite hooks, or scope the lifetime to a callback.

```js
import { withClusterTestkit } from 'mylitedb/testing';
import assert from 'node:assert/strict';

await withClusterTestkit(async kit => {
  const { masterTestkit: primary, replicaTestkit: replica } = kit;
  const pool = await primary.createPool({ multipleStatements: true });
  await replica.pause();
  await pool.query('SET SESSION max_execution_time=20000; INSERT INTO t VALUES (7)');
  assert.deepEqual(await replica.query('SELECT * FROM t'), []);

  await kit.resetReplications();
  assert.deepEqual(await replica.query('SELECT * FROM t'), [{ id: 7 }]);
  await kit.reset();
  assert.deepEqual(await replica.query('SELECT * FROM t'), []);
}, { initSql: 'CREATE TABLE t(id INT PRIMARY KEY)' });
```

`resetReplications()` restores the initial replication links. It refuses offline nodes and conflicting histories. `reset()` discards test writes and connections, restores the startup fixture and closes managed pools. Create fresh pools afterward. `masterTestkit`, `coMasterTestkit` and `replicaTestkit` identify fixed slots, even after promotion. The legacy getter `slaveTestkit` refers to `replicaTestkit`. Set `coPrimary: false` for two nodes.

### Connect independent Rust servers

Two standalone servers launched by the same Node module can discover each other. The following example waits until the replica has applied the source transaction before reading it.

```js
import { withServer } from 'mylitedb/testing';

await withServer(async source => {
  await withServer(async replica => {
    await replica.query(
      'CHANGE REPLICATION SOURCE TO SOURCE_HOST=?, SOURCE_PORT=3306, SOURCE_AUTO_POSITION=1',
      [source.getContainerName()],
    );
    await replica.startReplication();
    await source.query('CREATE TABLE inventory(id INT PRIMARY KEY)');
    await source.query('INSERT INTO inventory VALUES (7)');
    const [{ g }] = await source.query('SELECT @@global.gtid_executed AS g');
    const [{ timedOut }] = await replica.query(
      'SELECT WAIT_FOR_EXECUTED_GTID_SET(?, 5) AS timedOut', [g],
    );
    if (timedOut !== 0) throw Error('Replica did not catch up');
    console.log(await replica.query('SELECT * FROM inventory'));
  }, { name: 'mysql-replica' });
}, { name: 'mysql-master' });
```

Aliases are local to the launcher. SQL clients connect using `connectionOptions`. For a numeric source, supply `127.0.0.1` and the actual `source.port`. The Rust processes authenticate each other using a launcher-provided key and exchange committed snapshots on loopback. Use trusted local fixtures only. The channel has no TLS. It can combine multiple commits into one image, has a 64 MiB image limit and stops on divergent writes. For co-primary tests use the cluster testkit. External MySQL binlog streaming and discovery across unrelated Node applications remain unsupported.

### Recovering a stopped replica

Run `STOP REPLICA` before `RESET REPLICA`. The latter clears queued snapshots and receiver progress while preserving the configured source, committed rows and executed GTIDs. Run `START REPLICA` to retrieve outstanding changes. To remove the source configuration as well, use `RESET REPLICA ALL` while stopped. Neither command resolves divergent committed histories.

Resetting a nonempty binary log changes its history even if the new log later reaches the old position. The Rust cluster rejects promotion across that boundary. To replace a stale cluster replica, take it offline with `await replica.crash()`, call `await cluster.reseed(index)`, then restart it and wait for replication. Reseeding replaces that replica’s data. For independent processes, start a fresh replica and configure it to follow the source. A snapshot is sent once the new source log contains a commit.

### Administrative batches in the local rc.9 build

Use `await server.connect({ multipleStatements: true })` for trusted setup scripts, then call `connection.query(sql)`. The result array contains an entry per statement. An error stops the remaining statements. Earlier statements run in order even if a later statement contains an unterminated quote. Their changes follow the usual transaction and autocommit rules. Close the connection with `end()`. Avoid concatenating untrusted SQL.

The server supports SET PERSIST, SET PERSIST_ONLY and RESET PERSIST for supported global settings. The in-memory configuration survives node restart within the same process. For persistence across fresh standalone processes, pass the same `settingsFile` path each time. Use a dedicated file per server in an existing directory. Only persisted settings survive process exit. Tables and user accounts remain in memory. Inspect performance_schema.persisted_variables. Use RESET BINARY LOGS AND GTIDS on a disconnected source before configuring replication. All four reference versions rejected RESET MASTER.

KILL CONNECTION closes a client session. KILL QUERY interrupts lock and GTID waits, standalone SLEEP calls and running queries at cooperative execution checkpoints. SET SESSION max_execution_time sets a millisecond budget for supported SELECT paths. Cancellation can take longer inside operations without a checkpoint. A transaction retains metadata locks on accessed tables until commit or rollback. Inspect blocked DDL through performance_schema.metadata_locks and set lock_wait_timeout to bound the wait. LOCK TABLES supports simple READ and WRITE lists. UNLOCK TABLES releases them. ANALYZE TABLE reports table availability using maintained local indexes.

### Replication and recovery

| Operation | Behavior |
| --- | --- |
| `await replica.setReplicationLag(500)` | Delay application until each commit is at least 500 ms old. Pass zero to remove the delay. |
| `await node.partition()` and `await node.heal()` | Interrupt and restore replication links in both directions. Client SQL is still available. |
| `await node.crash()` | Close client connections and stop accepting work on this node. The other nodes continue. |
| `await node.restart()` | Drop any remaining sessions and resume on the original port using the last committed data. Reconnect external clients. |
| `await cluster.reseed(i)` | **Replace** an offline replica's data and accounts from the current primary. This discards divergent local changes. Restart it afterwards. |

Replica indices refer to the current `cluster.replicas` array. Use a saved node reference across promotions. A disconnected, stale or divergent target cannot be promoted. After a divergence, inspect each branch before choosing which data to retain. Reseeding is explicit and requires calling `crash()` on the target first.

`STOP REPLICA SQL_THREAD` pauses application while the receiver continues receiving transactions. `STOP REPLICA IO_THREAD` pauses reception. Use the matching START commands to resume. Inspect `@@global.gtid_executed`, `@@server_uuid`, `SHOW REPLICA STATUS` and `SHOW BINARY LOG STATUS`. Scalar `GTID_SUBSET` and `GTID_SUBTRACT` accept UUID interval sets with optional tags. On a native replica, use a scalar `SELECT WAIT_FOR_EXECUTED_GTID_SET(?, 5) AS result` with the primary's executed set. A result of 0 means the set was applied. A result of 1 means the timeout expired. The receiver can be ahead of the applier, so compare Retrieved_Gtid_Set with Executed_Gtid_Set. Each cluster uses its own local transaction identifiers. Delay and failover are test controls inside one Rust process.

### SQL administration

The engine supports individual CREATE, ALTER and DROP USER statements, account locking, GRANT, REVOKE, SHOW GRANTS and FLUSH PRIVILEGES. Use quoted accounts such as `'reader'@'%'`. TCP verifies the caching_sha2_password fast authentication response and checks supported privileges during execution. Embedded sessions are trusted administrators. User and grant changes apply immediately. Use CREATE ROLE, GRANT, SET DEFAULT ROLE and SET ROLE to assign and activate nested roles. The session keeps inherited database grants until it refreshes active roles or reconnects. Inspect CURRENT_ROLE(), information_schema.enabled_roles, mysql.role_edges and mysql.default_roles. A scoped WITH GRANT OPTION can delegate privileges the grantor holds in that scope. REPLICATION CLIENT allows status inspection.

`SET GLOBAL` supports [these settings](src/admin/settings.rs), including max_connections, max_user_connections and innodb_lock_wait_timeout. Some settings only store configuration, including durability, logging and network parameters. No data is flushed to disk. Read selected counters and active sessions with SHOW GLOBAL STATUS, mysql.user, information_schema.PROCESSLIST, information_schema.INNODB_TRX and performance_schema.threads. Compare SHOW SESSION STATUS with SHOW GLOBAL STATUS for per-connection and aggregate command counts. Selected variables and status rows are available through performance_schema.session_variables, session_status, global_variables and global_status.

Inspect schema and table grants through information_schema.SCHEMA_PRIVILEGES and TABLE_PRIVILEGES. performance_schema.data_lock_waits reports waiting and blocking thread IDs.

Use STOP REPLICA before CHANGE REPLICATION SOURCE TO. Supply SOURCE_HOST as localhost or 127.0.0.1 and SOURCE_PORT as another node in this cluster. SOURCE_AUTO_POSITION=1 and paired SOURCE_USER and SOURCE_PASSWORD are accepted. Supplied credentials are checked at configuration time. START REPLICA resumes application. Inspect SHOW REPLICAS, SHOW REPLICA STATUS, SHOW BINARY LOG STATUS or performance_schema.replication_connection_status.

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
| Writes | INSERT VALUES, INSERT SELECT, INSERT SET, INSERT IGNORE, REPLACE, ON DUPLICATE KEY UPDATE, single-table UPDATE and DELETE with ORDER BY and LIMIT, joined writes to one or more base tables, multiple assignments evaluated left to right |
| Expressions | Positional parameters, integer addition, subtraction and multiplication, comparisons, AND, OR, IS NULL, IS TRUE, IS FALSE, IS UNKNOWN and negated forms, IN, tuple comparisons and multi-column IN, simple and searched CASE, ROUND, ABS, COALESCE, NULLIF, DIV, XOR and null-safe equality expressions |
| Indexes | Inline indexes, CREATE INDEX and CREATE UNIQUE INDEX on existing data. Primary, unique and secondary indexes are maintained on writes |
| Stored objects | Simple writable views, integer procedure parameters, declarations, SELECT INTO, IF, labeled WHILE, LOOP and REPEAT, cursors, named conditions and single-action handlers, integer functions in projections, BEFORE assignments and AFTER row triggers |
| Temporal | DATE, DATETIME, TIME, TIMESTAMP, fractional seconds, TIMESTAMPADD, TIMESTAMPDIFF, TIME_TO_SEC, SEC_TO_TIME, MONTHNAME, DAYNAME, UTC defaults, DATE_ADD, DATE_SUB, DATEDIFF and selected calendar functions |
| JSON | JSON columns and constructors, extraction with paths or arrows, validation, containment, JSON_CONTAINS_PATH, JSON_OVERLAPS, selected mutations and inspection functions |
| Query composition | Nonrecursive and simple recursive CTEs, derived tables, UNION, INTERSECT and EXCEPT with DISTINCT or ALL, scalar, EXISTS and IN subqueries with qualified and unqualified correlations and bound parameters, HAVING, named windows, bounded ROWS and numeric or temporal RANGE frames, ROW_NUMBER, RANK, DENSE_RANK, PERCENT_RANK, CUME_DIST, NTILE, FIRST_VALUE, LAST_VALUE, NTH_VALUE, LAG and LEAD |
| Scalar expressions | Selected CAST conversions, IF, IFNULL, CONCAT, SUBSTRING, LENGTH, CHAR_LENGTH, MOD, CEIL, FLOOR and other numeric and string functions |
| Reads | DISTINCT, LIMIT, OFFSET, named columns, wildcards, aliases, WHERE, chained INNER, CROSS, LEFT and RIGHT JOIN, compound ON conditions, USING, NATURAL JOIN and lateral derived tables, GROUP BY columns, selected expressions, aliases or positions and ORDER BY fields, aliases, expressions or positions |
| Aggregates | COUNT(*), COUNT(expression), COUNT(DISTINCT expr, ...), GROUP_CONCAT, JSON_ARRAYAGG, JSON_OBJECTAGG, MIN, MAX, SUM, AVG, STD, STDDEV, STDDEV_POP, STDDEV_SAMP, VARIANCE, VAR_POP, VAR_SAMP, expressions around aggregates, WITH ROLLUP and GROUPING. Integer and fixed-point SUM and AVG return decimal strings. AVG uses four extra fractional digits within the supported precision |

Indexes use persistent ordered maps from keys to sets of internal row IDs. Simple single-column equality filters and right-side equijoins can probe indexes. For simple equijoins without an index the engine builds a temporary lookup when the key representations match. Mixed representations use scalar comparisons and can require a full scan for each left row. Other join conditions can require scanning the right side for each left row. Composite indexes enforce uniqueness where requested. Compound predicates and range queries currently scan. Each write updates a draft root that is published only after the entire statement succeeds. Forking shares the existing persistent trees and each branch maintains independent counters.

## Shared join columns

With `SELECT * FROM a LEFT JOIN b USING(id)`, the shared id appears once, followed by the other columns of a and b. To inspect both keys, select `a.id` and `b.id` explicitly. If a left row has no match, `b.id` is NULL. RIGHT JOIN preserves the right key instead. Two NULL keys do not match on ordinary equality.

NATURAL JOIN uses the names that the sources have in common. Adding columns can change the matches, so use an explicit USING list when the join keys should remain stable. For a lateral source, use CROSS JOIN or INNER or LEFT JOIN with ON.

## Selecting the latest row per group

Use a lateral derived table when a FROM item needs columns from the tables to its left. The inner ORDER BY and LIMIT apply separately to each team.

```sql
CREATE TABLE teams(id INT PRIMARY KEY);
CREATE TABLE events(seq INT PRIMARY KEY, team_id INT, INDEX by_team(team_id));
INSERT INTO teams VALUES (1),(2),(3);
INSERT INTO events VALUES (1,1),(2,1),(3,1),(4,2);
SELECT t.id, r.seq
FROM teams t LEFT JOIN LATERAL (
    SELECT seq FROM events e
    WHERE e.team_id=t.id
    ORDER BY seq DESC LIMIT 1
) AS r ON TRUE
ORDER BY t.id;
```

The result is (1, 3), (2, 4) and (3, NULL). INNER JOIN LATERAL drops the third team. A LEFT JOIN also keeps the team when its inner rows all fail the ON condition. A WHERE condition applies to the joined rows afterward.

When the left input is empty, the server still returns column labels for lateral wildcards. It can follow views, nested derived tables and common table expressions (CTEs) without evaluating their SELECT expressions. It checks column references in projections, WHERE and ordinary JOIN conditions against local and outer names. A recursive CTE takes its labels from its initial SELECT or its explicit column list. Names within one WITH list must be unique. An inner WITH can reuse an outer name. An explicit column list can distinguish duplicate source labels, as in `WITH c(x,y) AS (SELECT 1 AS n, 2 AS n) SELECT * FROM c`.

A prepared query binds parameters in their written order across SELECT, FROM, the lateral query, ON and WHERE. The same inner bindings apply to each team. Use explicit aliases for calculated columns, especially when the left side can be empty. Empty-input wildcard expansion currently covers simple table sources. The engine can materialize large intermediate results for cross joins and compound predicates.

## Correlated queries and writes

An unqualified column resolves in the nearest query containing that name. Adding a column to an inner table can change which column a prepared query reads. Qualify columns explicitly when the reference must continue to point to the outer table.

```sql
CREATE TABLE orders(id INT PRIMARY KEY, total INT);
CREATE TABLE line_items(order_id INT, amount INT);
INSERT INTO orders VALUES (1,0),(2,0);
INSERT INTO line_items VALUES (1,3),(1,5);
UPDATE orders AS o
SET total = (SELECT SUM(amount) FROM line_items WHERE order_id=o.id)
WHERE EXISTS (SELECT 1 FROM line_items WHERE order_id=o.id);
SELECT id, total FROM orders ORDER BY id;
```

Order 1 has a total of 8. Order 2 keeps its original value of 0. A scalar subquery returning several rows raises error 1242 and rolls back the whole statement. An UPDATE or DELETE reading another table requires SELECT on that table. Direct references to the write target in a subquery raise error 1093. The engine also rejects target reads through derived tables in these statements, including some materialized forms MySQL accepts.

## Assignment syntax and defaults

```sql
CREATE TABLE preferences(id INT PRIMARY KEY, score INT DEFAULT 7, label VARCHAR(30));
INSERT INTO preferences SET id=3, score=id+1, label='first';
INSERT INTO preferences SET id=3, score=9
ON DUPLICATE KEY UPDATE score=DEFAULT, label='repeated';
SELECT score, label FROM preferences;
```

The first insert uses the earlier assignment to id and stores a score of 4. The duplicate sets the score to its declared default of 7 and the label to 'repeated'. UPDATE also accepts DEFAULT. REPLACE INTO ... SET creates a replacement row, so columns omitted from the new row take their defaults. Earlier field references in an insert use input values before column conversion, automatic id generation and generated column evaluation.

## Joined updates and deletes

```sql
CREATE TABLE stock(id INT PRIMARY KEY, qty INT);
CREATE TABLE changes(id INT, delta INT);
INSERT INTO stock VALUES (1,10),(2,20),(3,30);
INSERT INTO changes VALUES (1,2),(1,3),(3,-1);
UPDATE stock s JOIN (SELECT id, SUM(delta) AS total FROM changes GROUP BY id) c
ON c.id=s.id SET s.qty=s.qty+c.total;
DELETE s FROM stock s LEFT JOIN changes c ON c.id=s.id WHERE c.id IS NULL;
SELECT id, qty FROM stock ORDER BY id;
```

The update adds 5 to item 1 and subtracts 1 from item 3. The delete removes item 2 because it has no matching change. Each target row changes at most once. Aggregate repeated changes before joining when all values should contribute. The engine reads joined rows from the statement's starting snapshot.

To change multiple tables, qualify each assignment with the target alias. To delete from multiple tables, list the target aliases before FROM. These statements use the tables created above.

```sql
START TRANSACTION;
UPDATE stock s JOIN changes c ON c.id=s.id
SET s.qty=0, c.delta=0 WHERE s.id=1;
DELETE s,c FROM stock s JOIN changes c ON c.id=s.id WHERE s.id=3;
ROLLBACK;
```

The update matches one stock row and two change rows. The delete removes one row from each table. Rollback restores both tables. A failed write on any target rolls back the entire statement. Read-only sources require SELECT. Each target needs its own write permission. The engine reads values from other targets as they were at the start of the statement. Avoid depending on assignment order across tables.

A joined delete can also use `DELETE FROM c USING stock s JOIN changes c ON c.id=s.id` to remove matching rows from changes only. Use distinct base tables as write targets, and omit ORDER BY and LIMIT in joined writes. For self-joins, write through one alias only.

## Ordered write batches

Use a unique final sort key to make batch selection deterministic. The engine evaluates the sort keys before changing any rows. A row that already has the requested value still counts toward the limit.

```sql
CREATE TABLE tasks(id INT PRIMARY KEY, priority INT, done INT);
INSERT INTO tasks VALUES (1,5,0),(2,5,0),(3,8,0);
UPDATE tasks SET done=1 WHERE done=0 ORDER BY priority DESC, id LIMIT 2;
DELETE FROM tasks WHERE done=1 ORDER BY id LIMIT 1;
SELECT id, done FROM tasks ORDER BY id;
```

The update selects tasks 3 and 1. The delete removes task 1, leaving (2, 0) and (3, 1). Bind a nonnegative integer for a prepared LIMIT. Zero selects no rows. Write limits take a count only. The current implementation materializes matching row ids and sort keys, so a small limit can still scan a large table.

## Quantified subqueries

`x > ANY (SELECT score FROM scores)` is true if x exceeds at least one score. SOME is a synonym for ANY. ALL requires every comparison to be true. All six scalar operators work with these quantifiers.

For an empty subquery, ANY returns 0 and ALL returns 1, even when x is NULL. For a nonempty subquery, one true comparison settles ANY, and one false comparison settles ALL. If no comparison decides the result and one or more comparisons are unknown, the result is NULL.

```sql
CREATE TABLE scores(score INT);
INSERT INTO scores VALUES (2),(NULL),(4);
SELECT 3 > ANY (SELECT score FROM scores) AS some_lower,
       3 > ALL (SELECT score FROM scores) AS all_lower,
       5 > ALL (SELECT score FROM scores) AS unknown_result;
```

The result is 1, 0 and NULL. An aggregate such as MAX without GROUP BY returns one NULL row over empty input, which affects these comparisons. Use IN for multi-column membership. The engine rejects a direct LIMIT inside an IN, ANY, SOME or ALL subquery.

## Row comparisons and pagination

A row comparison can resume a sorted query after the last pair of values seen. Use a unique, non-NULL final key and the same ordering for both the comparison and the result.

```sql
CREATE TABLE events(id INT PRIMARY KEY, category INT NOT NULL);
INSERT INTO events VALUES (1,10),(2,10),(3,20),(4,30);
SELECT id FROM events WHERE (category,id) > (10,1)
ORDER BY category,id LIMIT 2;
```

The result contains ids 2 and 3. For a prepared query, replace the pair on the right with `(?,?)`. Use `(category,id) IN (SELECT category,id FROM chosen)` to match a set of pairs.

Equality tests all components until a mismatch settles the result. For example, `(NULL,1)=(NULL,2)` returns 0 and `(NULL,1)=(NULL,1)` returns NULL. Use `<=>` for NULL-safe equality. Ordering stops at the first unequal or unknown component, so `(1,NULL)<(2,NULL)` returns 1.

Rows may contain other rows. For instance, `(1,(2,NULL)) <=> ROW(1,ROW(2,NULL))` returns 1. Corresponding components must have matching shapes. Comparing `((1,2),3)` to `(1,(2,3))` produces error 1241 even though each contains three scalar values.

In the local engine, a subquery inside a row can supply a nested pair. For example, `ROW(1,(SELECT 2,3)) = (1,(2,3))` returns 1. A single-column subquery supplies a scalar. An empty two-column subquery supplies a pair of NULLs. These cases have synthetic tests and still need live comparison.

A comparison may also have a subquery on each side. Both can refer to the outer row, and each must return at most one row. An empty result supplies NULL values. Returning multiple rows raises error 1242. Use IN when matching a set of rows.

```sql
SELECT e.id,
       (SELECT e.category, e.id) =
       (SELECT c.category, c.id FROM chosen AS c WHERE c.id = e.id) AS same_pair
FROM events AS e
ORDER BY e.id
```

## Subtotals and grand totals

```sql
CREATE TABLE sales(region INT, shop INT, amount INT);
INSERT INTO sales VALUES (1,NULL,5),(1,2,3),(1,2,7),(2,2,9);
SELECT region, shop, GROUPING(region,shop) AS mask,
       COUNT(*) AS n, ROUND(AVG(amount),1) AS mean_amount
FROM sales
GROUP BY region,shop WITH ROLLUP
HAVING SUM(amount) IS NOT NULL
ORDER BY mask,region,shop;
```

The mask is 0 for each shop, 1 for each regional subtotal and 3 for the grand total. The rightmost argument supplies the low bit. The row with a missing shop number has mask 0. Its regional subtotal also has a NULL shop number and has mask 1. The grand total averages all four amounts and returns 6.0.

Use `HAVING GROUPING(shop)=1` to keep only the subtotals and grand total. When the table is empty, a rollup produces no groups. A plain aggregate query without GROUP BY still returns one row. MyLiteDB stores the input rows and revisits them for each subtotal level, including for DISTINCT calculations.

## Grouped collections

```sql
CREATE TABLE colors(id INT PRIMARY KEY, label VARCHAR(16), score INT);
INSERT INTO colors VALUES (1,'red',3),(2,'blue',4),(3,'red',3),(4,'green',NULL);
SELECT COUNT(DISTINCT label, score) AS pairs,
       GROUP_CONCAT(DISTINCT label ORDER BY label DESC SEPARATOR '|') AS labels,
       JSON_OBJECTAGG(label, score) AS scores
FROM colors;
```

The query counts two distinct non-NULL pairs. The labels are `red|green|blue` because the concatenation uses only the label. The scores object contains red, blue and green, with a JSON null for green. JSON_OBJECTAGG rejects a NULL key. Duplicate keys keep the last value encountered. JSON_ARRAYAGG keeps NULL elements. Input order is unspecified, so avoid depending on a particular JSON array order or duplicate key winner.

GROUP_CONCAT skips a row if any of its arguments is NULL. Use ORDER BY inside the function to control the sequence. The session variable `group_concat_max_len` defaults to 1024 bytes. When a result exceeds the limit, MyLiteDB cuts it at a UTF-8 boundary and reports the first truncation through SHOW WARNINGS. On empty input these collection functions return NULL and COUNT returns zero.

## Comparison and set semantics

A number compared to text can use the leading numeric part of the text, including a complete exponent. For example, `125 IN ('1.25e2units')` returns 1. Two text operands retain their collation. In a simple CASE, `WHEN NULL` never matches a NULL operand. Use `CASE WHEN value IS NULL THEN ...` for that test. The predicates `IS TRUE`, `IS FALSE` and `IS UNKNOWN` always return 0 or 1.

For UNION, INTERSECT and EXCEPT the engine chooses a common comparison type for each column before counting duplicates, sorting and applying LIMIT. The engine considers declared columns and supported literals from both branches, including empty and all-NULL inputs. A NULL literal contributes no type of its own. For example, `SELECT 7 AS n EXCEPT SELECT 1.000 WHERE FALSE` returns `"7.000"`. An empty text branch can make the result sort as text. Parameters and expressions with unknown types still use runtime values. Conflicting collations can differ from MySQL. For example, `SELECT 1 AS n INTERSECT SELECT 1.00` yields one decimal value represented as the string `"1.00"`.

## Recursive sequences and moving windows

The recursive `LIMIT` includes the seed. The following query returns five rows. Each rolling total covers at most three rows. The first two totals are 1 and 3, and the final total is 12.

```sql
WITH RECURSIVE seq(n) AS (
  SELECT 1 UNION ALL SELECT n+1 FROM seq LIMIT 5
)
SELECT n, SUM(n) OVER recent AS rolling,
       LAG(n, 2, -1) OVER recent AS two_back
FROM seq
WINDOW recent AS (ORDER BY n ROWS BETWEEN 2 PRECEDING AND CURRENT ROW)
ORDER BY n
```

The recursive branch must read the CTE directly. The engine caps expansion at 1,000 recursive steps. Recursive ORDER BY and OFFSET remain unsupported.

### Grouped analytics

Windows run on the groups that survive HAVING. In this example the rank and total exclude teams with fewer than two sales. The final LIMIT changes how many teams are displayed and leaves the reported total unchanged.

```sql
SELECT team, SUM(x) AS total, STDDEV_POP(x) AS deviation,
       RANK() OVER (ORDER BY SUM(x) DESC) AS team_rank,
       SUM(COUNT(*)) OVER () AS sales_count
FROM sales
GROUP BY team
HAVING COUNT(*) >= 2
ORDER BY total DESC, team
LIMIT 10
```

Grouping on a primary key or a non-null unique key allows other fields of that single table in the result. A WHERE equality can fix one part of a composite key. For example, with a primary key on `(team, id)`, this query can select `x` because the filter fixes `team` and the group fixes `id`.

```sql
SELECT id, x, COUNT(*) AS n
FROM scores
WHERE team = ?
GROUP BY id
ORDER BY x
```

A nullable unique key needs a filter that excludes NULL, such as `WHERE code IS NOT NULL`. Conjunctions can also fix a field across the whole query, as in `SELECT team, SUM(x) FROM scores WHERE team = 1`. The engine does not infer dependencies through OR branches, rollups, functional indexes or prefix indexes.

### Grouping a joined report

If `teams.team` is a primary key, the following query can display the team name for each group. The left join also keeps visits with no matching team.

```sql
SELECT v.team, t.name, SUM(v.score) AS total
FROM visits AS v LEFT JOIN teams AS t ON v.team = t.team
GROUP BY v.team
ORDER BY v.team
```

Grouping by `t.team` instead can combine several unmatched visits under one NULL key. MyLiteDB rejects selecting `v.team` in that case. Additional conditions in ON can also affect whether a match exists. For example, adding `AND v.score > 3` can give different team names or NULLs within one group.

With an inner join, equality between compatible fields can establish a dependency in either direction. MyLiteDB follows these equalities through complete unique keys across multiple base tables. Keep matching key types consistent. Two distinct text keys such as `'1'` and `'01'` may both match the number 1.

A named window can inherit a partition and add an order. A further window can add a frame. For example, use `WINDOW by_team AS (PARTITION BY team), by_id AS (by_team ORDER BY id)` with `NTH_VALUE(x,2) OVER (by_id ROWS BETWEEN 2 PRECEDING AND CURRENT ROW)`. LAG and LEAD use partition positions, including rows outside the frame. Their offsets and defaults can be constants or bound parameters.

Named windows share bound parameters in their partition keys, ordering expressions and frame bounds. A window function can appear in a scalar expression or directly in ORDER BY. Window results become available after HAVING. Use a derived table if you need to filter by rank.

The following query reports each change from the previous reading and collects the two latest readings within each team. The first change is NULL because there is no earlier reading.

```sql
SELECT id, n - LAG(n) OVER seq AS change_n,
       JSON_ARRAYAGG(n) OVER recent AS readings,
       JSON_OBJECTAGG(label, n) OVER recent AS last_by_label
FROM ticks
WINDOW seq AS (PARTITION BY team ORDER BY id),
       recent AS (seq ROWS BETWEEN 1 PRECEDING AND CURRENT ROW)
ORDER BY team, id
```

Both JSON aggregates return SQL NULL for an empty frame. A frame containing one NULL reading produces `[null]` in JSON_ARRAYAGG. An object key cannot be NULL. When labels repeat, the last row in the ordered frame supplies the value. Include a unique ordering field to break ties. Keep frames small when returning JSON for every row because the results can grow quadratically.

### Choosing a window frame

`ROWS` counts positions. `RANGE` compares ordering values and includes ties at both boundaries. An offset requires one ordering expression. Numeric offsets accept decimal values. Date and time offsets accept nonnegative intervals, including compound units.

```sql
SELECT id, price,
       COUNT(*) OVER (ORDER BY price RANGE 0.20 PRECEDING) AS nearby_prices,
       SUM(price) OVER (ORDER BY d RANGE BETWEEN INTERVAL 1 MONTH PRECEDING
                                      AND CURRENT ROW) AS month_total
FROM samples
ORDER BY id
```

For a price of 0.30, the first frame includes every price from 0.10 through 0.30. With descending order, PRECEDING reaches higher prices. For March 31, 2024, the second frame begins on February 29. Use `INTERVAL ? DAY` to bind a day count. Use MICROSECOND for subsecond bounds. SECOND accepts fractions up to six digits. A compound interval groups adjacent fields. For example, `INTERVAL '1 02:30' DAY_MINUTE` spans one day, two hours and thirty minutes. Short values fill the smallest fields first, so `INTERVAL '2:03' DAY_SECOND` spans two minutes and three seconds.

```sql
SELECT DATE_ADD('2024-01-31', INTERVAL '0-1' YEAR_MONTH);
SELECT id, COUNT(*) OVER (ORDER BY d RANGE BETWEEN
  INTERVAL '1:00' HOUR_MINUTE PRECEDING AND
  INTERVAL '0.000001' SECOND_MICROSECOND FOLLOWING) AS n
FROM events;
```

The first query returns February 29, 2024. The second includes rows from one hour before each timestamp through one microsecond after it. Bind compound values as strings to preserve leading and trailing zeros.

NTILE assigns extra rows to earlier buckets. Sample statistics return NULL for fewer than two non-null inputs. Population statistics return zero for one input and NULL for no inputs.

### Renaming referenced keys

Within a schema, `RENAME TABLE` and `ALTER TABLE ... RENAME COLUMN` update foreign-key references in ordinary table definitions, including qualified references from another schema. Check `SHOW CREATE TABLE` on dependent tables before replaying a migration. Moving tables across schemas, rewriting views or stored programs, and ALTER on extended definitions remain outside this support.

## Writing rows and handling conflicts

An INSERT SELECT reads a snapshot of its source before writing to the destination. This also applies when the source and destination are the same table. Large copies can require substantial memory.

| Write | Behavior |
| --- | --- |
| INSERT IGNORE | Skips duplicate rows and records warnings. Selected out-of-range integers are clipped and oversized character values are truncated. |
| REPLACE | Removes rows that conflict with a unique key and inserts the replacement. The affected count includes removed rows. |
| ON DUPLICATE KEY UPDATE | Updates the existing row. A new row counts as one, a changed row counts as two and an unchanged row counts as zero. A socket client using FOUND_ROWS receives one for an unchanged row. |

Use a row alias such as `AS incoming` for the proposed values. The older `VALUES(column)` form raises a deprecation warning. Use `SHOW WARNINGS` immediately after the write. A subsequent SELECT clears the diagnostic list. Numeric SQL errors can be inspected with `SHOW ERRORS`. The supported forms include `LIMIT offset, count` and `SHOW COUNT(*) WARNINGS`.

The session accepts an empty SQL mode, DEFAULT, or combinations of STRICT_TRANS_TABLES, STRICT_ALL_TABLES, NO_AUTO_VALUE_ON_ZERO and NO_ENGINE_SUBSTITUTION. Strict mode rejects selected out-of-range writes. NO_AUTO_VALUE_ON_ZERO preserves an explicit zero in an AUTO_INCREMENT column.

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

Use `FOR SHARE` for a shared row lock. Within a transaction, another reader can acquire the same shared lock. A competing `FOR UPDATE NOWAIT` fails until the other reader releases it. Named locks acquired with `GET_LOCK(name, 0)` belong to the connection. Repeated acquisitions require matching releases. Commit and rollback preserve them. Reset or close releases them. The native wire server retries a busy GET_LOCK while the timeout is pending. A timeout of zero returns immediately. Use zero for synchronous embedded calls. RELEASE_ALL_LOCKS() releases acquisitions owned by the current connection, including repeated acquisitions.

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

The Rust API uses `Database::session()`. Open shared sessions outside transactions without temporary tables. Use `SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED` or `REPEATABLE READ` before `BEGIN`. Omit `SESSION` to change only the next transaction. A chained transaction inherits the active isolation level. A regular commit or rollback ends the override. A shared REPEATABLE READ transaction establishes its snapshot on its first consistent read. Locking reads and writes use current committed rows. Disjoint updates can merge on commit. Single-table locking reads support FOR UPDATE, NOWAIT and SKIP LOCKED. Embedded conflicting writes return 1205 immediately. NOWAIT returns 3572. The server uses the session innodb_lock_wait_timeout value for blocked writes, defaulting to 50 seconds. It can detect cycles and abort a victim with 1213. Roll back failed transactions before retrying. Commit, full rollback, reset and close release locks. A new BEGIN and ordinary non-temporary table DDL commit pending shared writes. Locking reads support LIMIT with simple column ordering. Shared handles do not support temporary tables.

### Reading statement results
Use the same connection for the write and the following query.

```sql
CREATE TABLE tickets(id INT AUTO_INCREMENT PRIMARY KEY, team INT);
INSERT INTO tickets(team) VALUES (4), (4), (7);
SELECT LAST_INSERT_ID() AS first_id, ROW_COUNT() AS inserted;
SELECT team AS team_id, COUNT(1) AS tickets
FROM tickets GROUP BY team_id ORDER BY 2 DESC;
```

The first query reports 1 and 3. A further ROW_COUNT() after a result set returns -1. An explicit id leaves the remembered generated id unchanged. A manual rollback preserves the session value. Reset clears it. The setter form saves a value for the connection when its expression is evaluated.

```sql
CREATE TABLE metrics(id INT AUTO_INCREMENT PRIMARY KEY, label VARCHAR(16) UNIQUE, n INT);
INSERT INTO metrics VALUES (12,'existing',3);
INSERT INTO metrics(label,n) VALUES ('existing',3)
ON DUPLICATE KEY UPDATE id=LAST_INSERT_ID(id), n=3;
SELECT LAST_INSERT_ID() AS existing_id;
UPDATE metrics SET n=LAST_INSERT_ID(n+1) WHERE id=12;
SELECT LAST_INSERT_ID() AS new_count;
```

The upsert returns id 12 even though the row is unchanged. The counter update returns 4. Clients can read either value from the write result's insertId or query LAST_INSERT_ID() on the same connection. A trigger's setter does not replace the caller's value. Avoid mixing the getter and setter within one statement or relying on the value after an error.

### Calling an integer procedure

Use parameter and local names that differ from SQL keywords and unqualified column names. Declare integer locals at the start of the procedure. Each invocation starts with fresh local values. The following example reads five units, reserves two and returns the remaining quantity.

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

Use `INOUT` for an integer session variable that supplies an input and receives a new value. OUT and INOUT values become visible after successful completion. The engine limits each procedure call to 100,000 execution steps, including branches and assignments. This protects synchronous callers from unbounded loops. Exceeding the limit raises error 1317.

A labeled loop can use `ITERATE label` to start its next iteration and `LEAVE label` to exit. Declare integer variables first, cursors second, and handlers last. Use a `CONTINUE HANDLER FOR NOT FOUND` to detect exhaustion. The cursor supports `FETCH c INTO v`, `FETCH FROM c INTO v`, and `FETCH NEXT FROM c INTO v`. See the [cursor tests](tests/phases96.rs) for a complete example.

BEFORE INSERT and UPDATE triggers accept comma-separated assignments in a single SET statement. Each assignment sees the preceding changes to NEW, while OLD retains the original row. AFTER triggers accept a single write. Writes through views require a simple SELECT * from one table and can include a filter. Use explicit columns in read-only views for stable results across schema changes.

## Limits

Use trusted inputs. This prototype implements a subset of MySQL behavior. Text columns use approximate case and accent folding by default. Table names and aliases are case sensitive. Mixed-type coercion is partial. Use matching types for joins. BOOLEAN values are stored as integers. BIGINT results outside the JavaScript safe range are returned as strings. Avoid unsafe JavaScript integer parameters. Failed inserts roll back allocated IDs, which can differ from InnoDB.

Unsupported native features include full temporal semantics, full collation rules, general spatial queries, arbitrary correlations and window frames, full SQL expression grammar and persistence. Some MySQL table and index options may be ignored. Queries can materialize intermediate rows in memory.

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
