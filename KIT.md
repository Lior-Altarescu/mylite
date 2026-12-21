# Running sql-ddl-kit with embedded databases

I tested the public [sql-ddl-kit revision 4006ff6](https://github.com/Lior-Altarescu/sql-ddl-kit/tree/4006ff6) and the separate live-client check present in the local working tree. Neither contained the original mysql-wasm attempt. These are reproducible integration failures, and the original failure may have had another cause.

## Current native comparison

Use [the standalone test instructions](COMPATIBILITY.md#reproduce-without-docker) to replay the kit constraint generator, strict expressions, commerce batches, partition errors and table changes against three local reference installations. The embedded Rust engine handles the stock view, audit trigger, replenishment procedure and two-session NOWAIT scenario directly. The mysql-wasm notes below describe the earlier integration investigation.

## What failed

With Node 26 and mysql-wasm 0.4.0 (MySQL 9.7.4), the reproduction command was `node work/check/reproduce.mjs` from the development workspace. The portable regression is in mysql-wasm-kit.test.mjs.

| Probe | Observed result | Resolution |
| --- | --- | --- |
| Pass the entire core mysql.sql fixture to db.query | MySQL error 1064. SELECT 1 followed by SELECT 2 in one string also fails | Use db.exec for a script. All six statements passed |
| Read SELECT 1 AS x, NULL AS x through exec | Object output only retained x = null | A single query with rowMode array preserved [1, null]. mylitedb supports array mode on whole scripts too |
| Reuse a session with CREATE TEMPORARY TABLE kit_probe | Error 1050 on the second call | Reset each fixture session, including after SQL errors |
| Send RESET CONNECTION as SQL to mysql-wasm | Error 1064 | The local mysql2 adapter uses a driver reset operation. mysql-wasm 0.4.0 lacks that public API |
| Query performance_schema.threads | Error 1049, unknown database | Exclude these probes from the embedded suite |

The published server runner starts Docker and the local live client can also connect through mysql2 over a Unix socket. An in-process JS database needs an adapter. The default mysql-wasm database is test, whereas the kit expects ddl_test. A catalog callback must return an array of rows and use the actual server version. mysql-wasm returns an object with a rows property, so mysql2's tuple destructuring does not work.

## Native mylitedb fixture client

Use `import { connect } from './sql-ddl-kit.mjs'` for trusted fixtures within mylitedb's SQL subset. Each call to sql() accepts a script, returns tab-separated cells and newline-separated rows, then rolls back open transactions and drops temporary tables. Committed tables survive. Errors carry isSqlError and stderr. The adapter does not emulate server error numbers. Unsupported syntax can also produce an error, so do not use it to certify invalid SQL against MySQL.

```js
const client = await connect();
try {
  console.log(await client.sql("CREATE TEMPORARY TABLE t (n INT); INSERT INTO t VALUES (2); SELECT n FROM t"));
} finally {
  await client.close();
}
```

Run `node kit.test.mjs` locally. For the additional integration check I copied the local packages/core/test/live-client-check.js unchanged into a scratch directory, with its sibling live-client.js re-exporting connect from sql-ddl-kit.mjs. Running `KIT_SOCKET_DIR=/unused node live-client-check.js embedded mysql:9.7` passed including the connection ID assertion. No actual socket is used.

## Native schema introspection

The Rust engine now runs the published MySQL fixture directly. To capture a schema before the fixture drops its tables, run its CREATE and ALTER statements first. The following example uses a smaller schema.

```js
import { MyLiteDB } from './index.mjs';
import { catalogQuery } from './sql-ddl-kit.mjs';
import { introspectSchema } from 'sql-ddl-kit-diff';

const target = { dialect: 'mysql', version: '26.10' };
const db = new MyLiteDB(target);
try {
  db.exec('CREATE TABLE items (id INT PRIMARY KEY); ALTER TABLE items ADD label VARCHAR(80)');
  const snapshot = await introspectSchema(catalogQuery(db), target, 'ddl_test');
  console.log(snapshot.sql);
} finally {
  db.close();
}
```

The JavaScript adapter translates the kit's schema inventory query into a read from the embedded information_schema.TABLES subset. SHOW CREATE TABLE reads the current native definition. The adapter supports ddl_test base tables only. See [compatibility measurements](COMPATIBILITY.md).

## Optional MySQL WASM backend

For comparisons against real MySQL 9.7 use the independent mysql-wasm-kit.mjs adapter. It does not share data or fork state with mylitedb.

```js
import { MySQL } from 'mysql-wasm';
import { openKitMySQL } from './mysql-wasm-kit.mjs';
import { introspectSchema } from 'sql-ddl-kit-diff';

const kit = await openKitMySQL(MySQL);
try {
  await kit.exec('CREATE TABLE items (id INT PRIMARY KEY); ALTER TABLE items ADD label VARCHAR(80)');
  const snapshot = await introspectSchema(kit.query, kit.target, kit.schema);
  console.log(snapshot.sql);
} finally {
  await kit.close();
}
```

To repeat the test, build the sql-ddl-kit checkout with npm ci and npm run build:kit. From mylitedb on Node 24 or later run the following.

```sh
npm install --no-save --package-lock=false mysql-wasm@0.4.0
node mysql-wasm-kit.test.mjs /path/to/sql-ddl-kit
```

The optional adapter keeps one session open until close(). Use separate instances for isolated test runs. The test verifies the six-statement fixture, then separately creates and alters a table and checks its catalog snapshot. This covers MySQL 9.7 only. Keep the real multi-version server matrix for compatibility testing.
