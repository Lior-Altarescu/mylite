# MyLite v0.1.0-rc.5

Install the embedded engine with `npm install --save-dev --save-exact @ilikelegoz/mylite@0.1.0-rc.5`. It includes TypeScript declarations, Node and browser WebAssembly builds and no runtime dependencies.

This release adds schema-specific stored objects, shared and advisory locks, cursor parameters, error diagnostics and prepared temporal result metadata. The ORM suite covers Prisma migration deployment and replay, TypeORM synchronization, Drizzle histories and Sequelize associations.

On each of MySQL 9.7.4, 26.7.0 and 26.10.0, 75 new SQL cases, 51 mysql2 checks and 2,632 generated statements matched. A 100,000-row fork took 0.532 µs on the benchmark host. The first insert took 30.657 µs.

Use this prerelease for trusted tests. InnoDB locking, stored programs, collations, time zones, metadata and migration coverage remain incomplete.

## Downloads

- `mylite-0.1.0-rc.5.tgz` contains the Node and browser package. Install the downloaded file with `npm install ./mylite-0.1.0-rc.5.tgz`.
- `mylite-0.1.0-rc.5.tar.gz` includes the source, tests, WebAssembly builds and Linux x86-64 executable. Keep the passwordless socket private.
- `SHA256SUMS` covers both archives. Run `sha256sum -c SHA256SUMS --ignore-missing` in the download directory.

[Quick start](https://github.com/Lior-Altarescu/mylite/blob/v0.1.0-rc.5/README.md) · [How it works](https://github.com/Lior-Altarescu/mylite/blob/v0.1.0-rc.5/README.md#how-it-works) · [Coverage and limits](https://github.com/Lior-Altarescu/mylite/blob/v0.1.0-rc.5/COMPATIBILITY.md)
