# MyLite

**Load your MySQL test data once. Give each test an isolated copy.**

MyLite is an in-memory database written in Rust. It runs inside Node.js or a browser through WebAssembly. Applications that use a MySQL driver can connect to a local Rust process over a Unix socket. All three entry points use the same SQL engine. No Docker or MySQL installation is required to run it.

[Download v0.1.0-rc.2](https://github.com/Lior-Altarescu/mylite/releases/tag/v0.1.0-rc.2) · [User guide](GUIDE.md) · [Supported SQL](GUIDE.md#supported-sql) · [Compatibility results](COMPATIBILITY.md)

> **Release candidate for automated tests.** MyLite implements a subset of MySQL. Keep real MySQL in your test suite for migrations, locking, and version-specific behavior your application depends on.

## Run your first test

Download the JavaScript package and SHA256SUMS from the [release page](https://github.com/Lior-Altarescu/mylite/releases/tag/v0.1.0-rc.2), or use the commands below on Linux. Installing the local file works with npm configurations that block remote tarballs. The package includes the compiled engine and has no runtime npm dependencies.

```sh
release=https://github.com/Lior-Altarescu/mylite/releases/download/v0.1.0-rc.2
curl -fsSLO "$release/mylite-0.1.0-rc.2.tgz"
curl -fsSLO "$release/SHA256SUMS"
sha256sum -c SHA256SUMS --ignore-missing && npm install ./mylite-0.1.0-rc.2.tgz
```

Save this as `stock.test.mjs` and run `node --test stock.test.mjs`.

```js
import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { MyLite } from 'mylite';

const seed = new MyLite({ version: '26.10' });
seed.exec(`
  CREATE TABLE stock (sku VARCHAR(16) PRIMARY KEY, qty INT NOT NULL);
  INSERT INTO stock VALUES ('pen', 5);
`);
after(() => seed.close());

test('selling two pens leaves three in stock', (t) => {
  const db = seed.fork();
  t.after(() => db.close());

  db.query('UPDATE stock SET qty = qty - ? WHERE sku = ?', [2, 'pen']);
  const read = 'SELECT qty FROM stock WHERE sku = ?';
  assert.equal(db.query(read, ['pen']).rows[0].qty, 3);
  assert.equal(seed.query(read, ['pen']).rows[0].qty, 5);
});
```

Use `fork()` for independent fixtures. Use `session()` when two connections should see each other’s committed changes. A transaction belongs to one session. Close each handle when its test ends.

## Choose an entry point

| Environment | How to start |
| --- | --- |
| Node.js | Import `MyLite` from `mylite`. The embedded API is synchronous. |
| Browser | Import `initMyLite` from `mylite/browser`, then call `const MyLite = await initMyLite()`. Serve the WASM file with the application/wasm MIME type. |
| Rust | Use the [source crate](Cargo.toml) as a path dependency. Start with `Database::new()` and `execute(sql, &[])`. |
| mysql2 or an ORM | Download the complete archive and [start the Unix socket server](GUIDE.md#connect-a-mysql-driver). The included executable targets Linux x86-64. |

The default profile is `26.10`. You can also select `26.7` or `9.7`. The profiles share a SQL implementation and differ in selected version-specific behavior.

## What changed in rc.2

The engine now handles copying query results into tables, ignoring duplicates, replacing rows and updating on key conflicts. For example, this statement adds two units to an existing product or creates a new product with two units.

```js
seed.query(`
  INSERT INTO stock (sku, qty) VALUES (?, ?) AS incoming
  ON DUPLICATE KEY UPDATE qty = qty + incoming.qty
`, ['pen', 2]);
```

The release also adds [error and warning inspection](GUIDE.md#writing-rows-and-handling-conflicts), connection collation settings, explicit LIKE escapes, and index and column metadata used by Sequelize migrations.

## Performance

A fork shares the original database’s persistent trees. Writes copy the parts that change. On one Linux x86-64 host running Node.js 26.3.1, the rc.2 WebAssembly build measured the following times per operation.

| Rows in the original table | Create a fork | First insert into a fork |
| ---: | ---: | ---: |
| 0 | 0.686 µs | 29.160 µs |
| 1,000 | 0.479 µs | 25.387 µs |
| 100,000 | 0.400 µs | 22.712 µs |

Run `node bench.mjs` in the checkout to reproduce the [benchmark](bench.mjs). Each value is the median of 11 batch averages of 500 operations. Timing includes JavaScript binding overhead and excludes seeding and cleanup. Smaller tables ran first, so warmup can affect the results. These measurements cover branching and the first write only.

## How much MySQL behavior is covered?

We compared rc.2 with standalone MySQL **9.7.4, 26.7.0 and 26.10.0**. All 92 new SQL comparisons and 26 mysql2 protocol checks passed on each version. Drizzle, TypeORM, Sequelize and Prisma completed basic CRUD. Sequelize also migrated a populated table, inspected its indexes and columns, and reversed the changes.

[Read the full results and remaining gaps](COMPATIBILITY.md#phases-3136). Coverage is incomplete for stored programs, multi-schema queries, collations, time zones, concurrent locking and ORM migrations. Data lives in memory and disappears when the database is discarded.

## Security and distribution

Use trusted SQL and synthetic data. The optional socket accepts passwordless connections and relies on private directory permissions. Keep it accessible only to the test user. The embedded API starts no listener.

The [release](https://github.com/Lior-Altarescu/mylite/releases/tag/v0.1.0-rc.2) includes a JavaScript package, a complete archive and SHA256SUMS. Download the checksums alongside either archive and run `sha256sum -c SHA256SUMS --ignore-missing`. Release checks cover credentials, personal email addresses, certificates and local paths in source files and compiled assets.

[MIT license](LICENSE) · [Third-party notices](THIRD-PARTY-NOTICES.txt) · [sql-ddl-kit license](SQL-DDL-KIT-LICENSE.txt) · [Build and verify](GUIDE.md#verification-and-builds)
