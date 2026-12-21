![MyLite — a five-pen fixture branches into independent tests with three and five pens](docs/assets/overview.svg)

[![Release candidate](https://img.shields.io/badge/release-0.1.0--rc.4-2563eb)](https://github.com/Lior-Altarescu/mylite/releases/tag/v0.1.0-rc.4)
[![Rust](https://img.shields.io/badge/engine-Rust-b45309)](Cargo.toml)
[![MySQL comparisons](https://img.shields.io/badge/MySQL-9.7%20%7C%2026.7%20%7C%2026.10-087e77)](COMPATIBILITY.md#phases-4348)
[![License](https://img.shields.io/badge/license-MIT-854dcb)](LICENSE)

# MyLite

Load a MySQL test fixture once. Give every test an independent copy with `fork()`, or open two sessions against the same data to test transaction visibility and row locks.

MyLite is a Rust database for automated tests. The same engine runs inside Node.js and browsers through WebAssembly, or behind a private Unix socket for MySQL clients. No Docker, MySQL installation or runtime npm dependencies are required for the embedded API.

[Quick start](#quick-start) · [How it works](#how-it-works) · [Performance](#performance) · [Compatibility](#compatibility) · [User guide](GUIDE.md) · [Releases](https://github.com/Lior-Altarescu/mylite/releases)

> **Release candidate.** MyLite implements a subset of MySQL. Keep real MySQL in your integration suite for version-specific behavior, migrations and concurrency.

**New in rc.4** · Join tables across databases, test range conflicts between sessions, and run integer procedures with cursors and error handlers. [See the six compatibility checks and limitations](COMPATIBILITY.md#phases-4348).

## Quick start

Download the JavaScript package and checksums from [GitHub Releases](https://github.com/Lior-Altarescu/mylite/releases/tag/v0.1.0-rc.4), or run these commands on Linux.

```sh
release=https://github.com/Lior-Altarescu/mylite/releases/download/v0.1.0-rc.4
curl -fsSLO "$release/mylite-0.1.0-rc.4.tgz"
curl -fsSLO "$release/SHA256SUMS"
sha256sum -c SHA256SUMS --ignore-missing && npm install ./mylite-0.1.0-rc.4.tgz
```

Save the following as `stock.test.mjs` and run `node --test stock.test.mjs`.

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
| Node.js | Import `MyLite` from `mylite`. The embedded API is synchronous. |
| Browser | Import `initMyLite` from `mylite/browser`, then call `const MyLite = await initMyLite()`. Serve the WASM file with the application/wasm MIME type. |
| Rust | Use the [source crate](Cargo.toml) as a path dependency. Start with `Database::new()` and `execute(sql, &[])`. |
| mysql2 or an ORM | Download the complete archive and [start the Unix socket server](GUIDE.md#connect-a-mysql-driver). The included executable targets Linux x86-64. |

The default profile is `26.10`. You can also select `26.7` or `9.7`. The profiles share a SQL implementation and differ in selected version-specific behavior.

## Performance

How much does it cost to branch a populated database and write one row?

| Rows in the original table | Create a fork | First insert into a fork |
| ---: | ---: | ---: |
| 0 | 0.950 µs | 36.803 µs |
| 1,000 | 0.621 µs | 34.589 µs |
| 100,000 | 0.532 µs | 30.353 µs |

Run `node bench.mjs` from the checkout. The [benchmark](bench.mjs) measures 11 batches of 500 operations per table size, including the JavaScript binding. It excludes initialization, seeding and cleanup. The table shows the median of three run medians for rc.4 on Node.js 26.3.1, Linux x86-64. Smaller tables run first, so warmup affects the comparison.

The [raw timings](docs/benchmarks.md) include the previous release on the same host. Host load varied. These measurements describe fixture isolation and the first write only.

## Compatibility

The [differential suite](standalone.sh) runs statements against MyLite and fresh standalone MySQL installations over private Unix sockets. It checks rows, affected counts, selected error numbers and SQLSTATE values. The same cases run on each server.

| Checks in rc.4 | MySQL 9.7.4 | MySQL 26.7.0 | MySQL 26.10.0 |
| --- | ---: | ---: | ---: |
| New SQL cases across phases 43–48 | 73/73 | 73/73 | 73/73 |
| mysql2 protocol and session checks | 49/49 | 49/49 | 49/49 |
| Generated statements across four seeds | 2,504/2,504 | 2,504/2,504 | 2,504/2,504 |
| Scalar values | 10,894/10,894 | 10,894/10,894 | 10,894/10,894 |

The [client suite](integration/orm.mjs) exercises CRUD with Drizzle, TypeORM, Sequelize and Prisma, transaction rollback with Prisma and Sequelize, a Sequelize migration on a populated table, TypeORM migration and reversal, Drizzle migration replay, and execution of DDL generated by Prisma migrate diff.

The suite covers a finite set of behaviors. Multi-schema catalogs, gap locks, advanced stored programs, collations, named time zones and migration tools still have gaps. See [coverage and limitations](COMPATIBILITY.md#phases-4348), [supported SQL](GUIDE.md#supported-sql) and [live output](live-results.txt).

## Development

The checkout includes compiled WebAssembly builds. Run these commands from the repository root.

```sh
node demo.mjs
node verify.mjs
cargo test --release --locked
node bench.mjs
```

[Rebuild the engine](GUIDE.md#verification-and-builds) · [Run the three-server comparison](COMPATIBILITY.md#reproduce-the-release-checks) · [Test sql-ddl-kit](KIT.md)

## Security and distribution

Use trusted SQL and synthetic data. The optional socket accepts passwordless connections and relies on private directory permissions. Keep it accessible only to the test user. The embedded API starts no listener.

The [release](https://github.com/Lior-Altarescu/mylite/releases/tag/v0.1.0-rc.4) includes a JavaScript package, a complete archive and SHA256SUMS. Download the checksums alongside either archive and run `sha256sum -c SHA256SUMS --ignore-missing`. Release checks cover credentials, personal email addresses, certificates and local paths in source files and compiled assets.

[MIT license](LICENSE) · [Third-party notices](THIRD-PARTY-NOTICES.txt) · [sql-ddl-kit license](SQL-DDL-KIT-LICENSE.txt) · [Build and verify](GUIDE.md#verification-and-builds)
