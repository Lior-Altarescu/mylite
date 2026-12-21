# MyLite v0.1.0-rc.2

This release candidate adds INSERT SELECT, INSERT IGNORE, REPLACE and ON DUPLICATE KEY UPDATE to the Rust engine. It also adds selected SQL modes, warning and error inspection, connection collations, LIKE escapes, SHOW INDEX and SHOW FULL COLUMNS.

On each of MySQL 9.7.4, 26.7.0 and 26.10.0, 92 new SQL comparisons and 26 mysql2 checks passed. Drizzle, TypeORM, Sequelize and Prisma passed basic CRUD. The Sequelize migration test also passed.

MyLite implements a subset of MySQL for trusted tests. Use real MySQL to verify application-specific migrations and concurrency. Triggered upserts, full collations, multi-schema catalogs and stored program control flow remain incomplete.

## Downloads

- `mylite-0.1.0-rc.2.tgz` contains JavaScript and WebAssembly builds for Node and browsers. Install it with `npm install ./mylite-0.1.0-rc.2.tgz`.
- `mylite-0.1.0-rc.2.tar.gz` includes source, tests, both WebAssembly builds and the Linux x86-64 executable. Keep its passwordless Unix socket private.
- `SHA256SUMS` covers both archives. Run `sha256sum -c SHA256SUMS --ignore-missing` in the download directory.

[Quick start and benchmarks](https://github.com/Lior-Altarescu/mylite/blob/v0.1.0-rc.2/README.md) · [Test coverage and gaps](https://github.com/Lior-Altarescu/mylite/blob/v0.1.0-rc.2/COMPATIBILITY.md)
