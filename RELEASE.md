# MyLite v0.1.0-rc.3

MyLite is an in-memory Rust database for testing MySQL applications. This release candidate adds session autocommit, ordered locking reads with LIMIT, integer procedure locals and output parameters, IF and WHILE, and more timestamp arithmetic.

All 85 new SQL cases and 47 mysql2 checks passed on each of MySQL 9.7.4, 26.7.0 and 26.10.0. The ORM suite now checks rollback through Prisma and Sequelize.

This is a partial MySQL implementation for trusted tests. Procedures have a 100,000-step limit. Multi-schema catalogs, lock scheduling, stored program error handling, collations and temporal conversions still have gaps.

## Downloads

- `mylite-0.1.0-rc.3.tgz` contains the Node and browser package. Install the downloaded file with `npm install ./mylite-0.1.0-rc.3.tgz`.
- `mylite-0.1.0-rc.3.tar.gz` includes the source, tests, WebAssembly builds and Linux x86-64 executable. Keep the passwordless socket private.
- `SHA256SUMS` covers both archives. Run `sha256sum -c SHA256SUMS --ignore-missing` in the download directory.

[Quick start](https://github.com/Lior-Altarescu/mylite/blob/v0.1.0-rc.3/README.md) · [How it works](https://github.com/Lior-Altarescu/mylite/blob/v0.1.0-rc.3/README.md#how-it-works) · [Coverage and limits](https://github.com/Lior-Altarescu/mylite/blob/v0.1.0-rc.3/COMPATIBILITY.md)
