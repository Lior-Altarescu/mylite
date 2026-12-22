![mylitedb — two tests share a starting inventory of five pens. One sells two and the other still has five.](docs/assets/overview.svg)

[![npm](https://img.shields.io/npm/v/mylitedb/next?label=npm%20next)](https://www.npmjs.com/package/mylitedb)
[![Rust](https://img.shields.io/badge/engine-Rust-b45309)](Cargo.toml)
[![MySQL comparisons](https://img.shields.io/badge/MySQL-8.4%20%7C%209.7%20%7C%2026.7%20%7C%2026.10-087e77)](COMPATIBILITY.md#server-and-cluster-comparisons)
[![License](https://img.shields.io/badge/license-MIT-854dcb)](LICENSE)

# mylitedb

Load a MySQL test fixture once. Give every test an independent copy with `fork()`, or open two sessions against the same data to test transaction visibility and row locks.

mylitedb is a Rust database for automated tests. The same engine runs inside Node.js and browsers through WebAssembly, or as a local server for MySQL clients. No Docker, MySQL installation or runtime npm dependencies are required for the embedded API.

[Quick start](#quick-start) · [Run a SQL file](#run-a-sql-file) · [TCP and replication](#tcp-and-replication) · [How it works](#how-it-works) · [Performance](#performance) · [Compatibility](#compatibility) · [User guide](GUIDE.md) · [Releases](https://github.com/Lior-Altarescu/mylitedb/releases)

> **Published release candidate 0.1.0-rc.8.** mylitedb implements a subset of MySQL. Keep real MySQL in your integration suite for version-specific behavior, migrations and concurrency.

**Breaking change in rc.6** · Update Node.js imports and constructor calls to `MyLiteDB`. In browsers, use `initMyLiteDB`. The previous export names have been removed.

## Quick start

Install [`mylitedb` from npm](https://www.npmjs.com/package/mylitedb) in your Node.js project. The package includes TypeScript declarations and WebAssembly builds for Node and browsers. It has no runtime dependencies or install scripts.

```sh
npm install -D mylitedb
```

The default install follows `latest`. Use `mylitedb@next` for the preview channel. To keep test runs on rc.8 as the tags move, pin the exact version.

```sh
npm install --save-dev --save-exact mylitedb@0.1.0-rc.8
```

The package name is `mylitedb` in both environments. Use `mylitedb/browser` for browser imports.

## Run a SQL file

Save [`stock.sql`](examples/stock.sql) and [`run-file.mjs`](examples/run-file.mjs) in the same directory. The script reads the SQL file as UTF-8, runs both statements in memory, then sells two pens and reads back the inventory.

```sql
CREATE TABLE stock (
  sku VARCHAR(16) PRIMARY KEY,
  qty INT NOT NULL
);
INSERT INTO stock (sku, qty) VALUES ('pen', 5), ('pad', 8);
```

```js
import { readFile } from 'node:fs/promises';
import { MyLiteDB } from 'mylitedb';

const file = process.argv[2] ?? new URL('./stock.sql', import.meta.url);
const sql = await readFile(file, 'utf8');
const db = new MyLiteDB();
try {
  db.exec(sql);
  db.query('UPDATE stock SET qty = qty - ? WHERE sku = ?', [2, 'pen']);
  const { rows } = db.query('SELECT sku, qty FROM stock ORDER BY sku');
  console.log(JSON.stringify(rows));
} finally {
  db.close();
}
```

```sh
node run-file.mjs
```

Expected output

```json
[{"qty":8,"sku":"pad"},{"qty":3,"sku":"pen"}]
```

To use another fixture with the same table and columns, run `node run-file.mjs ./fixtures/stock.sql`. For a different schema, change the two queries to match. The SQL file stays unchanged. Closing the database discards the in-memory data.

- `db.exec(sql)` runs a script and returns one result per statement. Only run scripts you trust. If a statement fails, earlier writes may already have committed.
- `db.query(sql, args)` runs one statement. Bind input values with `?` placeholders.
### Load SQL in a browser

Serve `stock.sql` alongside your page. In a browser project that resolves npm imports, fetch the script from the same origin and check the response before executing it.

```js
import { initMyLiteDB } from 'mylitedb/browser';

const MyLiteDB = await initMyLiteDB();
const response = await fetch('./stock.sql');
if (!response.ok) throw new Error(`HTTP ${response.status}`);
const db = new MyLiteDB();
try {
  db.exec(await response.text());
  console.log(db.query('SELECT qty FROM stock WHERE sku = ?', ['pen']).rows);
  // [{ qty: 5 }]
} finally {
  db.close();
}
```

For a local file selected through an `<input type="file">`, skip the fetch and use `db.exec(await file.text())` with the selected `File` object. The embedded API accepts SQL text, so your application controls file and network access.

## Test with a reusable fixture

Save the following as `stock.test.mjs` and run `node --test stock.test.mjs`.

```js
import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { MyLiteDB } from 'mylitedb';

const seed = new MyLiteDB({ version: '26.10' });
seed.exec(`
  CREATE TABLE stock (sku VARCHAR(16) PRIMARY KEY, qty INT NOT NULL);
  INSERT INTO stock VALUES ('pen', 5);
`);
after(() => seed.close());

const quantity = db =>
  db.query('SELECT qty FROM stock WHERE sku = ?', ['pen']).rows[0].qty;

test('selling two pens changes only the first fork', t => {
  const a = seed.fork();
  const b = seed.fork();
  t.after(() => { a.close(); b.close(); });

  a.query('UPDATE stock SET qty = qty - ? WHERE sku = ?', [2, 'pen']);
  assert.deepEqual([quantity(a), quantity(b), quantity(seed)], [3, 5, 5]);
});
```

## When should I use a fork?

| Test goal | API | What happens to a committed sale? |
| --- | --- | --- |
| Reuse a fixture across independent tests | `seed.fork()` | The sale stays in that copy. The next fork still starts with five pens. |
| Test two clients using the same inventory | `writer.session()` | The second client can read the sale after commit in a fresh transaction. |
| Undo a step within one transaction | `SAVEPOINT` and `ROLLBACK TO` | Only changes retained at commit reach other clients. |

A fork shares unchanged data with the seed. You can create a fork for each test, then open two sessions inside that fork to test concurrency without changing the next test’s starting inventory.

## What can another session see?

Append this test to the same file. Both connections share committed state. With autocommit disabled, the writer sees its own update while the reader still sees five pens.

```js
test('a rolled-back sale never becomes visible to another session', t => {
  const writer = seed.fork();
  const reader = writer.session();
  t.after(() => { reader.close(); writer.close(); });

  writer.query('SET autocommit = 0');
  writer.query("UPDATE stock SET qty = qty - 2 WHERE sku = 'pen'");
  assert.deepEqual([quantity(writer), quantity(reader)], [3, 5]);

  writer.query('ROLLBACK');
  assert.deepEqual([quantity(writer), quantity(reader)], [5, 5]);
});
```

## How it works

| Engineering decision | What it buys | Trade-off |
| --- | --- | --- |
| [Persistent row and index trees](src/table.rs) | A fork shares existing nodes. A write copies the paths it changes. | Long-lived forks retain older nodes. |
| [Statement execution on a draft](src/lib.rs) | A failed multi-row insert leaves the previous rows and indexes intact. | Cross-table constraint checks can add work to a write. |
| [Transaction snapshots and savepoints](src/transaction.rs) | Rollback restores earlier tree roots. Disjoint writes can merge at commit. | Snapshot timing and conflict handling differ from InnoDB. |
| [Compiled procedure steps](src/program/procedure.rs) | Each call gets fresh local values. Conditional branches and loops reuse parsed expressions. | Integer parameters and a 100,000-step limit bound the current implementation. |
| [One engine owner for socket clients](wire/src/main.rs) | Separate client connections can contend for row locks. The server detects two-writer deadlocks. | SQL execution is serialized. This design targets deterministic tests. |

### A bug the comparison tests caught

A procedure selected a row into a local variable, then assigned its value to an output parameter. The first implementation returned the correct output but reported zero affected rows. All three reference servers reported one. Local assignments now preserve the preceding statement’s row count. The [phase 41 regression](changes-live.mjs) checks both the count and the output. [Try a procedure with an output parameter](GUIDE.md#calling-an-integer-procedure).


## Choose an entry point

| Environment | How to start |
| --- | --- |
| Node.js | Import `MyLiteDB` from `mylitedb`. The embedded API is synchronous. |
| Browser | Import `initMyLiteDB` from `mylitedb/browser`, then call `const MyLiteDB = await initMyLiteDB()`. Serve the WASM file with the application/wasm MIME type. |
| Rust | Use the [source crate](Cargo.toml) as a path dependency. Start with `Database::new()` and `execute(sql, &[])`. |
| mysql2 or an ORM | Start a loopback listener with `MyLiteDBServer.start()` or [use a private Unix socket](GUIDE.md#connect-a-mysql-driver). |
| Replication tests | Use `MyLiteDBCluster` for independent nodes, source changes and promotion. |

MySQL **8.4** is the minimum. The available profiles are `8.4`, `9.7`, `26.7` and `26.10`. The embedded API defaults to 26.10. The TCP and cluster helpers default to 8.4.

## TCP and replication

Starting with rc.8, the npm package includes native test servers for Linux and macOS on x64 and arm64, plus Windows x64. Install `mysql2` alongside the package for the Node server helpers. The embedded and browser APIs still work without a driver.

```sh
npm install --save-dev mylitedb@0.1.0-rc.8 mysql2
```

Start a server on an available loopback port. Supply the returned connection options to the same client your application uses.

```js
import mysql from "mysql2/promise";
import { withServer } from "mylitedb/testing";

await withServer(async (server) => {
  const client = await mysql.createConnection(server.connectionOptions);
  try {
    await client.query("CREATE TABLE items (id INT PRIMARY KEY)");
    await client.execute("INSERT INTO items VALUES (?)", [7]);
    const [rows] = await client.query("SELECT * FROM items");
    console.log(rows); // [{ id: 7 }]
  } finally {
    await client.end();
  }
}, { version: "8.4", database: "shop" });
```

### Load a fixture and connect an application

For a test suite that expects a MySQL host and port, use the Node test helper. It starts a native process on loopback. The following example loads a UTF-8 SQL file before any client can query the database.

```sql
-- fixture.sql
CREATE TABLE items (id INT PRIMARY KEY, units INT);
INSERT INTO items VALUES (7, 12);
```

```js
import { MyLiteDBContainer } from "mylitedb/testing";

const server = await new MyLiteDBContainer("8.4")
  .withDatabase("shop")
  .withInitScript(new URL("./fixture.sql", import.meta.url))
  .start();
try {
  const pool = await server.createPool({ connectionLimit: 4 });
  const [rows] = await pool.execute("SELECT units FROM items WHERE id = ?", [7]);
  console.log(rows[0].units); // 12
} finally {
  await server.stop(); // closes managed pools too
}
```

Pass `server.getConnectionUri()` to a client that accepts a MySQL URI, or use `server.getHost()` and `server.getMappedPort(3306)`. Keep the URI private because it includes the generated password. The helper implements selected MySQL container methods. Suites that create Docker networks or coordinate other services still need an adapter.

### Wait for replication

Pause a replica, write on the primary and verify the replica catches up before promotion.

```js
import assert from "node:assert/strict";
import { withCluster } from "mylitedb/testing";

await withCluster(async (cluster) => {
  const { primary, replicas: [replica] } = cluster;
  await primary.query("CREATE TABLE items (id INT PRIMARY KEY)");
  await replica.stopReplication();
  await primary.query("INSERT INTO items VALUES (7)");
  assert.deepEqual(await replica.query("SELECT * FROM items"), []);
  await replica.startReplication();
  await cluster.waitForReplication();
  assert.deepEqual(await replica.query("SELECT * FROM items"), [{ id: 7 }]);
  await cluster.promote(0);
  assert.equal(cluster.primary, replica);
}, { version: "8.4", replicas: 2 });
```

### Identify replication nodes by name

**Local rc.9 build.** Install the test archive with `npm install -D ./mylitedb-0.1.0-rc.9.tgz mysql2`. The published rc.8 package predates named nodes.

```js
import { withCluster } from "mylitedb/testing";

await withCluster(async (cluster) => {
  const [master, coMaster, replica] = cluster.nodes;
  console.log(cluster.nodes.map(n => n.getContainerName()));
  // ["mysql-master", "mysql-co-master", "mysql-replica"]

  const [status] = await replica.query("SHOW REPLICA STATUS");
  const source = cluster.resolveSource(status.Source_Host, status.Source_Port);
  console.log(source === master); // true
  console.log(await coMaster.query("SELECT @@hostname AS host"));
}, { replicas: 2, coPrimary: true });
```

The co-primary occupies the first replica slot. Additional replicas are named `mysql-replica-2`, `mysql-replica-3` and so on. Each name stays with the same node after promotion. Use the returned node's `connectionOptions` for TCP clients. See [custom aliases and manual configuration](GUIDE.md#named-clusters).

### Test a primary failure

Keep a replica behind, verify that promotion fails, then recover and switch writers. You can run this in a Jest or Vitest test with the imports from the previous example.

```js
await withCluster(async (cluster) => {
  const oldPrimary = cluster.primary;
  const [standby] = cluster.replicas;
  await standby.partition();
  await oldPrimary.query("CREATE TABLE inventory (id INT PRIMARY KEY)");
  await assert.rejects(cluster.promote(0));
  await standby.heal();
  await cluster.waitForReplication();

  await oldPrimary.crash();
  await cluster.promote(0);
  await cluster.primary.query("INSERT INTO inventory VALUES (1)");
  await oldPrimary.restart();
  await cluster.waitForReplication();
  assert.deepEqual(await oldPrimary.query("SELECT * FROM inventory"), [{ id: 1 }]);
});
```

`partition()` interrupts replication traffic while leaving SQL connections available for assertions. `crash()` closes the node's client connections and discards open transactions. Both nodes live in one process, which retains committed data for restart.

The helpers stop the native process even when the callback throws. For suite hooks, use the [server and cluster API](GUIDE.md#tcp-test-servers). Replication uses an in-memory log of committed snapshots. Real MySQL remains necessary for binary log interoperability, crash recovery and network partitions.

### Reset a fixture or connect independent servers

The local rc.9 [cluster testkit](GUIDE.md#reuse-a-cluster-across-tests) provides `mysql-master`, `mysql-co-master` and `mysql-replica`. Call `resetReplications()` to restore links or `reset()` to discard writes and restore your fixture on the same ports.

You can also [connect independently started servers](GUIDE.md#connect-independent-rust-servers) with `CHANGE REPLICATION SOURCE TO`. The same Node launcher registers both Rust processes. They exchange committed snapshots over loopback. Use synthetic data on a trusted machine.

## Performance

How much does it cost to branch a populated database and write one row?

| Rows in the original table | Create a fork | First insert into a fork |
| ---: | ---: | ---: |
| 0 | 0.921 µs | 38.272 µs |
| 1,000 | 0.593 µs | 32.275 µs |
| 100,000 | 0.532 µs | 30.657 µs |

Run `node bench.mjs` from the checkout. The [benchmark](bench.mjs) measures 11 batches of 500 operations per table size, including the JavaScript binding. It excludes initialization, seeding and cleanup. The table shows the median of three run medians for rc.5 on Node.js 26.3.1, Linux x86-64. Smaller tables run first, so warmup affects the comparison.

The [raw timings](docs/benchmarks.md) include the previous release on the same host. Host load varied. These measurements describe fixture isolation and the first write only.

### Local rc.8 server measurements

Prepared primary-key reads per second on Linux x64 using mysql2. The pool column measures four concurrent TCP clients. The other throughput columns use one client each. Compare the Unix columns for the same transport.

| Profile | Server ready | Pair ready | Server RSS | TCP | TCP pool | Unix | MySQL Unix | MySQL RSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 8.4 | 9.08 ms | 20.66 ms | 7.5 MiB | 2,299 | 7,764 | 5,838 | 10,352 | 491.2 MiB |
| 9.7 | 8.86 ms | 22.72 ms | 9.4 MiB | 2,355 | 7,028 | 5,257 | 9,384 | 495.7 MiB |
| 26.7 | 9.30 ms | 19.85 ms | 9.2 MiB | 2,300 | 8,187 | 6,314 | 12,169 | 497.6 MiB |
| 26.10 | 8.45 ms | 21.26 ms | 9.4 MiB | 2,571 | 7,942 | 6,302 | 11,619 | 495.3 MiB |

Readiness includes launch, connection and a successful query on every node. RSS covers the server process after the workload. MySQL used the standalone test configuration with a 48 MiB InnoDB buffer pool and other tests had already run on it. The sample measures test environments with different storage and durability behavior. See [method and raw results](docs/server-performance.md).

## Compatibility

[Phases 91–96](COMPATIBILITY.md#phases-9196) cover recursive queries and moving windows, stored programs, JSON paths, fractional time, cascading migrations and replication recovery. The [Rust window benchmark](examples/window_bench.rs) verifies every output row.

[Phases 85–90](COMPATIBILITY.md#phases-8590) add local tests for mysql2 connection reuse, transaction isolation, migrations, replication recovery and permissions. Run `npm run test:workload:local` with mysql2 installed. Run `npm run test:orm:local` with the integration dependencies installed. The live comparison table below records the earlier standalone run.

The [differential suite](standalone.sh) runs statements against mylitedb and fresh standalone MySQL installations over private Unix sockets. It checks rows, affected counts, selected error numbers and SQLSTATE values. The same cases run on each server.

| Local comparison | MySQL 8.4.10 | MySQL 9.7.4 | MySQL 26.7.0 | MySQL 26.10.0 |
| --- | ---: | ---: | ---: | ---: |
| DDL and SQL comparisons | 399/399 | 399/399 | 399/399 | 399/399 |
| Account, global and catalog checks | 100/100 | 100/100 | 100/100 | 100/100 |
| [Prepared GTID and application checks](workload-live.mjs) | 952/952 | 952/952 | 952/952 | 952/952 |
| Concurrent reads, writes and lock waits | 12/12 | 12/12 | 12/12 | 12/12 |
| mysql2 protocol and session checks | 51/51 | 51/51 | 51/51 | 51/51 |
| Scalar values | 10,894/10,894 | 10,894/10,894 | 10,894/10,894 | 10,894/10,894 |

The [replication comparison](cluster-live.mjs) also ran against a source and replica on each version. It compared committed rows and server state during rollback, pause, catch-up and savepoint recovery. It also checked GTID wait timeouts and successful execution after restart.

The [client suite](integration/orm.mjs) runs CRUD through four ORMs. It applies a Prisma migration twice and checks that the second pass preserves data and leaves exactly one history record. It also covers TypeORM synchronization and migration reversal, two Drizzle migrations, Sequelize associations and schema changes, and rollback through Prisma and Sequelize.

The suite covers a finite set of behaviors. Multi-schema catalogs, gap locks, advanced stored programs, collations, named time zones and migration tools still have gaps. See [coverage and limitations](COMPATIBILITY.md#server-and-cluster-comparisons), [supported SQL](GUIDE.md#supported-sql) and [live output](live-results.txt).

## Development

The checkout includes compiled WebAssembly builds. Run these commands from the repository root.

```sh
node demo.mjs
node verify.mjs
npm install --no-save mysql2
npm run test:server
cargo test --release --locked
node bench.mjs
```

[Rebuild the engine](GUIDE.md#verification-and-builds) · [Run the four-server comparison](COMPATIBILITY.md#reproduce-the-release-checks) · [Test sql-ddl-kit](KIT.md)

## Security and distribution

Use trusted SQL and synthetic data. TCP binds to 127.0.0.1 with a generated password by default. Use synthetic credentials because the test server has no TLS. The optional Unix socket accepts passwordless connections and relies on private directory permissions. Keep it accessible only to the test user. The embedded API starts no listener.

Install the embedded API from [npm](https://www.npmjs.com/package/mylitedb). [GitHub Releases](https://github.com/Lior-Altarescu/mylitedb/releases) provide versioned archives and SHA256SUMS. Download the checksums alongside either archive and run `sha256sum -c SHA256SUMS --ignore-missing`. Release checks cover credentials, personal email addresses, certificates and local paths in source files and compiled assets.

[MIT license](LICENSE) · [Third-party notices](THIRD-PARTY-NOTICES.txt) · [sql-ddl-kit license](SQL-DDL-KIT-LICENSE.txt) · [Build and verify](GUIDE.md#verification-and-builds)
