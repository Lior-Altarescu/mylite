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

Use only with trusted local tests. The Unix directory permissions control access. The server accepts passwordless connections and does not verify usernames. There is no TCP listener, TLS or grant management. Keep the socket private. Each connection has its own prepared statements and transaction. The server handles individual requests up to 8 MiB. Multi-packet messages, streaming parameters, complete type metadata, multiple result sets and general ORM compatibility are unverified or unsupported.

## Compatibility profiles

Use `new MyLiteDB({ version: '9.7' })`, `new MyLiteDB({ version: '26.7' })` or `new MyLiteDB({ version: '26.10' })`. The default is 26.10. Forks retain this selection. The profile controls version reporting and the availability of VERSION_WITH_UPDATE(). The supported DDL subset is shared.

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
| Stored objects | Simple writable views, integer procedure parameters, declarations, SELECT INTO, IF and WHILE, integer functions in projections, BEFORE assignments and AFTER row triggers |
| Temporal | DATE, DATETIME, TIME, TIMESTAMP, fractional seconds, TIMESTAMPADD, TIMESTAMPDIFF, TIME_TO_SEC, SEC_TO_TIME, MONTHNAME, DAYNAME, UTC defaults, DATE_ADD, DATE_SUB, DATEDIFF and selected calendar functions |
| JSON | JSON columns and constructors, extraction with paths or arrows, validation, containment, selected mutations and inspection functions |
| Query composition | Nonrecursive and simple recursive CTEs, derived tables, UNION and UNION ALL, scalar, EXISTS and IN subqueries with selected qualified correlations, HAVING, ROW_NUMBER, RANK and DENSE_RANK |
| Scalar expressions | Selected CAST conversions, IF, IFNULL, CONCAT, SUBSTRING, LENGTH, CHAR_LENGTH, MOD, CEIL, FLOOR and other numeric and string functions |
| Reads | DISTINCT, LIMIT, OFFSET, named columns, wildcards, aliases, WHERE, chained INNER and LEFT JOIN with an equality between columns, GROUP BY columns and ORDER BY projected fields or aliases |
| Aggregates | DISTINCT on single input fields, COUNT(*), COUNT(column), MIN, MAX, SUM and AVG. NULL inputs are skipped. Integer and fixed-point SUM and AVG return decimal strings. AVG uses four extra fractional digits within the supported precision |

Indexes use persistent ordered maps from keys to sets of internal row IDs. Simple single-column equality filters and right-side equijoins can probe indexes. For joins without an index the engine builds a temporary lookup. Composite indexes enforce uniqueness where requested. Compound predicates and range queries currently scan. Each write updates a draft root that is published only after the entire statement succeeds. Forking shares the existing persistent trees and each branch maintains independent counters.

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

The Rust API uses `Database::session()`. Open shared sessions outside transactions without temporary tables. Use SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED or REPEATABLE READ before BEGIN. Repeatable reads take a snapshot at BEGIN. Disjoint updates can merge on commit. Single-table locking reads support FOR UPDATE, NOWAIT and SKIP LOCKED. Embedded conflicting writes return 1205 immediately. NOWAIT returns 3572. The socket server retries blocked writes for up to five seconds and can detect cycles and abort a victim with 1213. Roll back failed transactions before retrying. Commit, full rollback, reset and close release locks. A new BEGIN and ordinary non-temporary table DDL commit pending shared writes. Locking reads support LIMIT with simple column ordering. Shared handles do not support temporary tables.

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

BEFORE INSERT and UPDATE triggers accept one SET NEW.column assignment. AFTER triggers accept a single write. Writes through views require a simple SELECT * from one table and can include a filter. Use explicit columns in read-only views for stable results across schema changes.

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

Run the [standalone three-version comparisons](COMPATIBILITY.md#reproduce-without-docker) to test the Rust engine against real MySQL. See [phases 37–42](COMPATIBILITY.md#phases-3742) for tested behavior and remaining differences. Use strings for unsigned BIGINT parameters outside the JavaScript safe range and for JSON document input. JSON values are decoded on output. Temporal values use strings. The default clock uses UTC. SET time_zone supports fixed offsets.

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
