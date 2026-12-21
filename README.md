# MyLite

MyLite is a Rust in-memory database for testing applications that use MySQL. Load a schema once, fork the populated database for each test, and discard each fork when the test ends. Writes to one fork stay isolated. Use shared sessions when you need to test transactions across connections.

**v0.1.0-rc.1 is a prerelease.** MyLite implements a subset of MySQL. Use real MySQL to verify migrations, locking behavior and any feature outside the [tested coverage](COMPATIBILITY.md). The engine runs locally without Docker or a MySQL installation. It has no persistence. Use synthetic test data and trusted SQL.

- **Node and browsers** use the included WebAssembly builds of the Rust engine. No runtime npm dependencies are required.
- **Rust** applications can use the source crate as a path dependency.
- **MySQL clients** can connect to the optional Linux x86-64 executable over a private Unix socket. We tested basic CRUD with mysql2, Drizzle, TypeORM, Sequelize and Prisma. Schema synchronization, introspection and migration tools need separate verification.

## Install the prerelease

Download the [GitHub prerelease](https://github.com/Lior-Altarescu/mylite/releases/tag/v0.1.0-rc.1). The complete archive includes the source, tests, Node and browser builds and Linux executable. Check downloaded files against SHA256SUMS. The smaller JavaScript package is available as a local tarball.

```sh
npm install ./mylite-0.1.0-rc.1.tgz
```

```js
import { MyLite } from 'mylite';

const seed = new MyLite({ version: '26.10' });
seed.exec('CREATE TABLE item(id INT PRIMARY KEY, qty INT); INSERT INTO item VALUES(1, 5)');
const test = seed.fork();
try {
  test.query('UPDATE item SET qty = qty - ? WHERE id = ?', [2, 1]);
  console.log(test.query('SELECT qty FROM item').rows); // [{ qty: 3 }]
  console.log(seed.query('SELECT qty FROM item').rows); // [{ qty: 5 }]
} finally {
  test.close();
  seed.close();
}
```

For the browser entry point, import `initMyLite` from `mylite/browser` and serve the accompanying WebAssembly file. Examples below use relative imports from the full checkout.

## Performance

The Node.js 26.3.1 WebAssembly build produced these measurements on one Linux x86-64 host. Each cell shows the median of 11 batch averages from [bench.mjs](bench.mjs). Each batch creates 500 forks of a populated table and inserts one row into each fork.

| Seed rows | Fork | First insert per fork |
| ---: | ---: | ---: |
| 0 | 0.830 µs | 25.782 µs |
| 1,000 | 0.525 µs | 23.951 µs |
| 100,000 | 0.449 µs | 21.886 µs |

Forks share persistent tree nodes until a write changes them. The timing includes JavaScript binding overhead and excludes initialization, seeding and cleanup. The benchmark runs smaller tables first, so warmup can affect the results. It measures neither query throughput nor end-to-end ORM latency. Run `node bench.mjs` to measure your own environment.

## Security and release contents

The embedded database executes in the caller. The optional socket accepts passwordless clients without verifying usernames. Keep its private directory accessible only to the test user. Avoid production secrets and untrusted input. The server has no TLS, access grants or network listener.

The release contains no configured accounts, personal email addresses, private keys, certificate bundles or machine-specific workspace paths. The release check scans the source, generated bindings, binary strings and unpacked distribution files. The upstream MySQL servers, external regression files and installed ORM clients stay outside the distribution. The test tools connect to disposable local servers only when explicitly run.

MyLite uses the [MIT license](LICENSE). See [third-party notices](THIRD-PARTY-NOTICES.txt) and the [sql-ddl-kit license](SQL-DDL-KIT-LICENSE.txt) for dependencies and test materials.

## Quick start

Run from this directory. The included builds were tested with Node.js 26 and Chromium.

```sh
node demo.mjs
node verify.mjs
node bench.mjs
```

The demo applies an UPDATE and a DELETE to a branch and runs a grouped LEFT JOIN on both copies. The original keeps both of Ada's orders totaling 35 and Lin's order totaling 17. The branch shows Ada's new total of 40 and Lin with zero orders.

```js
import { MyLite } from './index.mjs';

const db = new MyLite();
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
import { initMyLite } from './browser.mjs';
import { scenario } from './scenario.mjs';
const MyLite = await initMyLite();
console.log(scenario(MyLite));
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

The optional Rust executable hosts a fresh in-memory database inside its own process. This process shares committed changes between socket connections. An embedded MyLite instance runs separately. The packaged executable targets Linux x86-64. Build from source on a compatible Unix host with the following command.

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

Use only with trusted local tests. The Unix directory permissions control access. The server accepts passwordless connections and does not verify usernames. There is no TCP listener, TLS or grant management. Keep the socket private. Each connection has its own prepared statements and transaction. The server handles individual requests up to 8 MiB. Multi-packet messages, streaming parameters, complete type metadata, multiple result sets and general ORM compatibility are unverified or unsupported.

## Compatibility profiles

Use `new MyLite({ version: '9.7' })`, `new MyLite({ version: '26.7' })` or `new MyLite({ version: '26.10' })`. The default is 26.10. Forks retain this selection. The profile controls version reporting and the availability of VERSION_WITH_UPDATE(). The supported DDL subset is shared.

See [the compatibility report](COMPATIBILITY.md) for measurements, commands and gaps.

## Supported SQL

| Area | Scope |
| --- | --- |
| DDL | CREATE TABLE LIKE, RENAME TABLE, TRUNCATE TABLE, SET and DROP DEFAULT, ALTER TABLE ADD, DROP, MODIFY, CHANGE and RENAME COLUMN, FIRST and AFTER, named constraint and index changes, selected online DDL controls, multi-table DROP TABLE, inline prefix indexes, basic expression indexes, invisible columns |
| Catalog | DESCRIBE, SHOW COLUMNS, selected system variables, KEY_COLUMN_USAGE, SHOW TABLES, SHOW CREATE TABLE, selected fields of information_schema.TABLES, COLUMNS, STATISTICS, PARTITIONS, TABLE_CONSTRAINTS, VIEWS, TRIGGERS, ROUTINES and SCHEMATA |
| Partitions | HASH, integer KEY, LINEAR, RANGE, LIST, COLUMNS, YEAR and HASH subpartition routing on supported keys, SELECT PARTITION and REMOVE PARTITIONING |
| Spatial | POINT columns, POINT(x,y), ST_X, ST_Y, ST_AsText, ST_Equals, ST_Distance, ST_SRID and ST_GeometryType for Cartesian points with SRID 0, spatial index declarations and validation, catalog visibility and DDL replay |
| Integrity | Column and table CHECK, generated expressions, foreign keys referencing unique keys, cascades and SET NULL |
| Additional types | DECIMAL up to 65 digits and scale 30, signed and unsigned integer widths through BIGINT, ENUM, and selected binary, BIT, SET, FLOAT and DOUBLE support |
| Tables | Arbitrary column counts, optional primary keys, INT, INTEGER, BIGINT, TINYINT, BOOL, BOOLEAN, VARCHAR(n), TEXT |
| Constraints | NULL, NOT NULL, constant and selected expression defaults, AUTO_INCREMENT, primary and unique keys including composite keys |
| Writes | Multi-row INSERT VALUES with optional column lists, single-table UPDATE and DELETE, multiple assignments evaluated left to right |
| Expressions | Positional parameters, integer addition, subtraction and multiplication, comparisons, AND, OR, IS NULL, IS NOT NULL, IN and selected CASE, ROUND, ABS, COALESCE, NULLIF, DIV, XOR and null-safe equality expressions |
| Indexes | Inline indexes, CREATE INDEX and CREATE UNIQUE INDEX on existing data. Primary, unique and secondary indexes are maintained on writes |
| Stored objects | Simple writable views, sequential procedure bodies with CALL, integer functions in projections, BEFORE assignments and AFTER row triggers |
| Temporal | DATE, DATETIME, TIME, TIMESTAMP, fractional seconds, UTC defaults, DATE_ADD, DATE_SUB, DATEDIFF and selected calendar functions |
| JSON | JSON columns and constructors, extraction with paths or arrows, validation, containment, selected mutations and inspection functions |
| Query composition | Nonrecursive and simple recursive CTEs, derived tables, UNION and UNION ALL, scalar, EXISTS and IN subqueries with selected qualified correlations, HAVING, ROW_NUMBER, RANK and DENSE_RANK |
| Scalar expressions | Selected CAST conversions, IF, IFNULL, CONCAT, SUBSTRING, LENGTH, CHAR_LENGTH, MOD, CEIL, FLOOR and other numeric and string functions |
| Reads | DISTINCT, LIMIT, OFFSET, named columns, wildcards, aliases, WHERE, chained INNER and LEFT JOIN with an equality between columns, GROUP BY columns and ORDER BY projected fields or aliases |
| Aggregates | DISTINCT on single input fields, COUNT(*), COUNT(column), MIN, MAX, SUM and AVG. NULL inputs are skipped. Integer and fixed-point SUM and AVG return decimal strings. AVG uses four extra fractional digits within the supported precision |

Indexes use persistent ordered maps from keys to sets of internal row IDs. Simple single-column equality filters and right-side equijoins can probe indexes. For joins without an index the engine builds a temporary lookup. Composite indexes enforce uniqueness where requested. Compound predicates and range queries currently scan. Each write updates a draft root that is published only after the entire statement succeeds. Forking shares the existing persistent trees and each branch maintains independent counters.

## Transactions and scripts

```js
const db = new MyLite();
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

Each handle has one transaction. The following rules apply to isolated handles. BEGIN and START TRANSACTION commit an existing transaction before starting another. COMMIT and ROLLBACK support AND CHAIN. Rollback to a savepoint keeps that point and discards later ones. Reusing a name replaces the previous marker. Savepoints require an active transaction. A failed DML statement leaves the transaction open. Generated IDs from successful inserts remain consumed after rollback. Non-temporary CREATE TABLE, CREATE INDEX, ALTER TABLE and permanent DROP TABLE implicitly commit preceding work. Temporary tables can be created outside transactions. Autocommit switching remains unsupported.

fork() captures the current visible rows, including uncommitted edits, in a separate branch with no inherited transaction or savepoints. reset() rolls back active work, discards temporary tables and restores the default database. USE information_schema supports session selection only.

Use query(sql, params, { rowMode: 'array' }) to retain duplicate labels. exec(sql, { rowMode: 'array' }) parses a whole script up front and executes it statement by statement, returning one result per statement. It stops on execution errors. Earlier successful statements remain effective unless explicitly rolled back. Use query for bound parameters.

See [sql-ddl-kit integration and reproduction notes](KIT.md) for the native client and the optional mysql-wasm catalog adapter.

## Shared sessions and stored objects

A session shares committed data with its parent. A fork has independent data. Both run in Rust, including in a browser.

```js
const store = new MyLite();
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

The Rust API uses `Database::session()`. Open shared sessions outside transactions without temporary tables. Use SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED or REPEATABLE READ before BEGIN. Repeatable reads take a snapshot at BEGIN. Disjoint updates can merge on commit. Single-table locking reads support FOR UPDATE, NOWAIT and SKIP LOCKED. Embedded conflicting writes return 1205 immediately. NOWAIT returns 3572. The socket server retries blocked writes for up to five seconds and can detect cycles and abort a victim with 1213. Roll back failed transactions before retrying. Commit, full rollback, reset and close release locks. Finish shared transactions before DDL or another BEGIN. Shared handles do not support temporary tables.

Use integer IN parameters and names distinct from SQL keywords and column names. Procedures accept sequential statements inside BEGIN and END and expose the final result. BEFORE INSERT and UPDATE triggers accept one SET NEW.column assignment. AFTER triggers accept a single write. Writes through views require a simple SELECT * from one table and can include a filter. Use explicit columns in read-only views for stable results across schema changes.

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

Run the [standalone three-version comparisons](COMPATIBILITY.md#reproduce-without-docker) to test the Rust engine against real MySQL. See [phases 25–30](COMPATIBILITY.md#phases-2530) for tested behavior and remaining differences. Use strings for unsigned BIGINT parameters outside the JavaScript safe range and for JSON document input. JSON values are decoded on output. Temporal values use strings. The default clock uses UTC. SET time_zone supports fixed offsets.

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
