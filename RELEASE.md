# MyLite v0.1.0-rc.1

This MIT-licensed prerelease provides a Rust in-memory test database, Node and browser WebAssembly builds and a Linux x86-64 Unix socket executable. Use it for isolated test fixtures, transaction tests and basic ORM CRUD. Keep the passwordless socket private.

The comparison suite passed on MySQL 9.7.4, 26.7.0 and 26.10.0. MyLite supports a subset of MySQL. Known gaps include complex stored programs, lock behavior, SQL modes and ORM migrations.

Download the complete archive for the code, examples and executable. Install the smaller JavaScript package with `npm install ./mylite-0.1.0-rc.1.tgz`. Verify downloaded assets with `sha256sum -c SHA256SUMS --ignore-missing`.

See the [README](https://github.com/Lior-Altarescu/mylite/blob/v0.1.0-rc.1/README.md) for examples and benchmark details and the [compatibility report](https://github.com/Lior-Altarescu/mylite/blob/v0.1.0-rc.1/COMPATIBILITY.md) for coverage and limitations.
