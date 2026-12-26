# MyLiteDB — In-memory MySQL for tests

[![npm latest](https://img.shields.io/npm/v/mylitedb/latest?label=npm%20latest)](https://www.npmjs.com/package/mylitedb?activeTab=versions)
[![npm downloads](https://img.shields.io/npm/dm/mylitedb)](https://www.npmjs.com/package/mylitedb)
[![MySQL comparisons](https://github.com/Lior-Altarescu/mylitedb/actions/workflows/differential.yml/badge.svg)](https://github.com/Lior-Altarescu/mylitedb/actions/workflows/differential.yml)
[![TypeScript](https://img.shields.io/badge/TypeScript-types_included-3178c6)](https://github.com/Lior-Altarescu/mylitedb/blob/main/index.d.mts)
[![License](https://img.shields.io/badge/license-MIT-168565)](https://github.com/Lior-Altarescu/mylitedb/blob/main/LICENSE)

Start a temporary database from Node.js, connect your application with `mysql2`, and stop the server when the test ends. MyLiteDB picks a free local port and includes the server binary in the npm package. You don't need Docker or a MySQL installation.

If you only need SQL, run the same Rust engine inside Node.js or a browser with WebAssembly. Load your fixtures once and call `fork()` to give each test an independent copy.

> **[mylitedb 0.1.0-rc.10](https://github.com/Lior-Altarescu/mylitedb/tree/v0.1.0-rc.10)** · npm `latest`
>
> MyLiteDB implements a subset of MySQL 8.4 and newer. Keep real MySQL tests for [behaviors your application depends on](#compatibility).

## See it in action

MyLiteDB is an embedded, MySQL-compatible database for Node.js and browsers. See how to run SQL in memory, connect with `mysql2`, isolate parallel tests, and promote a local replica.

[![MyLiteDB in 40 seconds. Animated code shows an embedded database, a TCP connection, independent test copies, and replica promotion.](https://raw.githubusercontent.com/Lior-Altarescu/mylitedb/main/docs/assets/mylitedb.gif)](https://raw.githubusercontent.com/Lior-Altarescu/mylitedb/main/examples/mylitedb.mp4)

[Download the 40-second video with sound (1080p MP4)](https://raw.githubusercontent.com/Lior-Altarescu/mylitedb/main/examples/mylitedb.mp4) · [Try the examples](#usage) · [View the isolation test](https://github.com/Lior-Altarescu/mylitedb/blob/main/examples/fork.mjs)

## Table of contents

- [Installation](#installation)
  - [Requirements](#requirements)
  - [Choose an entry point](#choose-an-entry-point)
- [Usage](#usage)
  - [Start a server](#start-a-server)
  - [Server options](#server-options)
  - [Load a fixture and connect an application](#load-a-fixture-and-connect-an-application)
  - [TCP and replication](#tcp-and-replication)
  - [Test with a reusable fixture](#test-with-a-reusable-fixture)
  - [Run a SQL file](#run-a-sql-file)
  - [Load SQL in a browser](#load-sql-in-a-browser)
- [Compatibility](#compatibility) · [Performance](#performance)
- [Documentation](#documentation) · [Contributing](#contributing) · [License](#license)

## Installation

For a local MySQL-compatible server, install MyLiteDB and its optional Node.js driver together.

```sh
npm install --save-dev mylitedb@0.1.0-rc.10 mysql2
```

For embedded tests or browser projects, install just MyLiteDB.

```sh
npm install --save-dev --save-exact mylitedb@0.1.0-rc.10
```

Use `mylitedb@next` to follow prereleases. The examples below use ES modules and top-level `await`. Save each example in its own `.mjs` file.

### Requirements

- **Node.js** — The release workflow tests Node.js 24. TypeScript declarations are included.
- **Native server** — Linux or macOS on x64 or ARM64, or Windows on x64. The server helpers use `mysql2`.
- **Embedded engine** — A WebAssembly-capable runtime. The embedded API has no runtime npm dependencies.

### Choose an entry point

| I want to… | Import | Start with |
| --- | --- | --- |
| Use my existing MySQL client or ORM | `mylitedb/server` | `await MyLiteDBServer.start()` |
| Start and clean up a server for one test | `mylitedb/testing` | `withServer()` |
| Test replication or failover | `mylitedb/testing` | `withCluster()` |
| Run SQL in Node.js without a socket | `mylitedb` | `new MyLiteDB()` |
| Run SQL in a browser | `mylitedb/browser` | `await initMyLiteDB()` |

## Usage

### Start a server

Pass `server.connectionOptions` to your existing client. For a library that accepts a MySQL URI, use `server.getConnectionUri()`. Keep the URI private because it contains the generated password.

```js
import mysql from 'mysql2/promise';
import { MyLiteDBServer } from 'mylitedb/server';

const server = await MyLiteDBServer.start({ database: 'shop' });
try {
  const client = await mysql.createConnection(server.connectionOptions);
  try {
    await client.query('CREATE TABLE items (id INT PRIMARY KEY, qty INT)');
    await client.execute('INSERT INTO items VALUES (?, ?)', [7, 12]);
    const [rows] = await client.execute('SELECT qty FROM items WHERE id = ?', [7]);
    console.log(rows); // [{ qty: 12 }]
  } finally {
    await client.end();
  }
} finally {
  await server.stop();
}
```

### Server options

| Option | What it controls |
| --- | --- |
| `version` | MySQL profile. Choose `8.4`, `9.7`, `26.7` or `26.10`. Servers default to `8.4` and embedded databases to `26.10`. |
| `database` | Database available when the first client connects. |
| `port` | TCP port. Omit it to let the OS choose an available port. |
| `initSql` or `initFile` | SQL text or a fixture file to load before the server is ready. |
| `dataDir` | Private directory for [standalone snapshots](https://github.com/Lior-Altarescu/mylitedb/blob/main/GUIDE.md#base-tables-across-processes). |
| `tls` | Certificate and key paths for [encrypted connections](https://github.com/Lior-Altarescu/mylitedb/blob/main/GUIDE.md#tls-for-local-tests). |
| `binlog` | Capture supported changes for [binary log replay](https://github.com/Lior-Altarescu/mylitedb/blob/main/GUIDE.md#exporting-committed-row-events). |

See [ServerOptions](https://github.com/Lior-Altarescu/mylitedb/blob/main/server.d.mts) and [ClusterOptions](https://github.com/Lior-Altarescu/mylitedb/blob/main/cluster.d.mts) for the complete option lists.

### Load a fixture and connect an application

Use `withServer` for automatic cleanup, including when an assertion fails. This example loads [stock.sql](https://github.com/Lior-Altarescu/mylitedb/blob/main/examples/stock.sql) from the same directory as the test and uses a managed pool.

```js
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { withServer } from 'mylitedb/testing';

test('the fixture contains five pens', async () => {
  await withServer(async server => {
    const pool = await server.createPool({ connectionLimit: 4 });
    const [rows] = await pool.execute('SELECT qty FROM stock WHERE sku = ?', ['pen']);
    assert.equal(rows[0].qty, 5);
  }, { initFile: new URL('./stock.sql', import.meta.url) });
});
```

For Jest or Vitest, use the test runner's own `test` import. If your setup already uses a container builder, see [MyLiteDBContainer](https://github.com/Lior-Altarescu/mylitedb/blob/main/docs/testing-patterns.md#connect-an-application-with-mylitedbcontainer).

### TCP and replication

Start a primary and two replicas. Pause one replica, insert a row on the primary, and check the replica before and after catch-up. Promote it only after replication finishes.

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

The local cluster runs in one process. You can [configure independent servers with SQL](https://github.com/Lior-Altarescu/mylitedb/blob/main/GUIDE.md#replication-between-test-servers), [follow a running MySQL source](https://github.com/Lior-Altarescu/mylitedb/blob/main/GUIDE.md#following-a-running-mysql-source) or [replay additive migrations](https://github.com/Lior-Altarescu/mylitedb/blob/main/GUIDE.md#replaying-additive-migrations).

### Test with a reusable fixture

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

Use `fork()` for independent tests. Use `session()` when two clients should share committed rows. See [transaction and session behavior](https://github.com/Lior-Altarescu/mylitedb/blob/main/GUIDE.md#transactions-and-scripts).

### Run a SQL file

Save [stock.sql](https://github.com/Lior-Altarescu/mylitedb/blob/main/examples/stock.sql) and [run-file.mjs](https://github.com/Lior-Altarescu/mylitedb/blob/main/examples/run-file.mjs) together. Run `node run-file.mjs` to load the fixture and sell two pens.

```json
[{"qty":8,"sku":"pad"},{"qty":3,"sku":"pen"}]
```

Use `db.exec(sql)` for a script and `db.query(sql, args)` for one statement with bound values.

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

## Compatibility

The following checks ran against disposable MySQL servers. Each count covers the tested cases on that release.

| Local comparison | MySQL 8.4.10 | MySQL 9.7.4 | MySQL 26.7.0 | MySQL 26.10.0 |
| --- | ---: | ---: | ---: | ---: |
| SQL and protocol scenarios | 1,449/1,449 | 1,449/1,449 | 1,449/1,449 | 1,449/1,449 |
| Account, global and catalog checks | 79/79 | 79/79 | 79/79 | 79/79 |
| [Prepared GTID and application checks](https://github.com/Lior-Altarescu/mylitedb/blob/main/workload-live.mjs) | 952/952 | 952/952 | 952/952 | 952/952 |
| Concurrent reads, writes and lock waits | 85/85 | 85/85 | 85/85 | 85/85 |
| Replica state, topology and rows | 58/58 | 58/58 | 58/58 | 58/58 |
| mysql2 protocol and session checks | 51/51 | 51/51 | 51/51 | 51/51 |
| Scalar values | 10,894/10,894 | 10,894/10,894 | 10,894/10,894 | 10,894/10,894 |

For production migrations, complex locking, collation rules and replication recovery, verify your workload against the MySQL release you deploy. See the [compatibility roadmap](https://github.com/Lior-Altarescu/mylitedb/blob/main/docs/mysql-roadmap.md) and [comparison results](https://github.com/Lior-Altarescu/mylitedb/blob/main/COMPATIBILITY.md).

### Security

Use trusted SQL and disposable credentials. The TCP server binds to loopback with a generated password by default. [TLS](https://github.com/Lior-Altarescu/mylitedb/blob/main/GUIDE.md#tls-for-local-tests) is optional. A private Unix socket relies on directory permissions. Enabling `binlogAccounts` exports password verifiers, so protect those logs as credentials.

## Performance

A fork shares unchanged data with its seed. Writes copy the affected tree paths. Long-lived forks can keep older data in memory. Run `node bench.mjs` to measure your workload, or see the [fork benchmarks](https://github.com/Lior-Altarescu/mylitedb/blob/main/docs/benchmarks.md) and [server measurements](https://github.com/Lior-Altarescu/mylitedb/blob/main/docs/server-performance.md).

## Documentation

- [Shared sessions, container setup and failover tests](https://github.com/Lior-Altarescu/mylitedb/blob/main/docs/testing-patterns.md)
- [User guide](https://github.com/Lior-Altarescu/mylitedb/blob/main/GUIDE.md) and [supported SQL](https://github.com/Lior-Altarescu/mylitedb/blob/main/GUIDE.md#supported-sql)
- [Replication and recovery](https://github.com/Lior-Altarescu/mylitedb/blob/main/GUIDE.md#replication-and-recovery)
- [SQL fixture and migration tooling](https://github.com/Lior-Altarescu/mylitedb/blob/main/KIT.md)
- [Release history](https://github.com/Lior-Altarescu/mylitedb/releases)

## Contributing

Include the smallest SQL example that reproduces the issue, the MySQL version, and the expected and actual results. Remove credentials and customer data before sharing.

Run the local suites from the repository root.

```sh
npm install --no-save mysql2
npm test
npm run test:server
cargo test --release --locked
```

See [build instructions](https://github.com/Lior-Altarescu/mylitedb/blob/main/GUIDE.md#verification-and-builds) and [live MySQL comparisons](https://github.com/Lior-Altarescu/mylitedb/blob/main/COMPATIBILITY.md#reproduce-the-release-checks).

## License

[MIT](https://github.com/Lior-Altarescu/mylitedb/blob/main/LICENSE) · [Third-party notices](https://github.com/Lior-Altarescu/mylitedb/blob/main/THIRD-PARTY-NOTICES.txt) · [sql-ddl-kit license](https://github.com/Lior-Altarescu/mylitedb/blob/main/SQL-DDL-KIT-LICENSE.txt)
