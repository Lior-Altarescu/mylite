# mylitedb compatibility report

MySQL 8.4 is the minimum supported version. The available profiles are 8.4, 9.7, 26.7 and 26.10. The engine implements a subset of MySQL. Earlier release reports below retain their original scope.

See the [MySQL compatibility roadmap and live test runner](docs/mysql-roadmap.md) for current work beyond rc.8.

## rc.8 feedback follow-up

The rebuilt Linux x64 server matched MySQL Community Server 8.4.10 on 79 server checks, 952 prepared GTID and application checks, seven concurrency checks and the two-server replication scenario. This run used the 8.4.10 cases from `server-live.mjs`, `workload-live.mjs`, `concurrency-live.mjs` and `cluster-live.mjs`. The other three profiles were exercised locally with native and WASM tests. This run did not repeat the live comparisons for those versions.

Run `npm run test:server` against the rebuilt native server and `npm test` against the rebuilt WASM package. Run `cargo test --release --locked` for the Rust regressions. The original downstream 33-test validation job and its `repro.mjs` were unavailable. The tests here reproduce individual reported patterns.

| Report items | Coverage and limits |
| --- | --- |
| A1 | Opt-in mysql2 text batches return ordered results and stop on error. Prepared statements remain single-statement. |
| E1–E5, E8–E9 | Composite and filtered joins, left-side preservation, USING, comma joins, schema aliases, automatic timestamps, TRIGGER grants and catalog metadata. COMPRESSED is a reported row format without physical compression. |
| E6–E7 | An explicitly empty password works on loopback. The requested 8.0 profile is outside the supported range. |
| B1–B4, A5 | [Local replication](GUIDE.md#replication-between-test-servers) with aliases, chains, failover, co-primary pairs and log resets. The co-primary consumes one replica slot. |
| A2–A4, A6 | Persisted settings live in memory. KILL QUERY interrupts pending waits. Session max_execution_time is stored without enforcement. Conflicting table locks fail immediately. ANALYZE returns status without collecting statistics. |
| C1–C2 | [Reference probes](docs/compatibility-probes.md) cover read-only error precedence and legacy client authentication. MySQL 8.4.10 returned 1142 when writable and 1290 when read-only. Both servers returned 1251 (08004) to mysql@2.18.1. Use mysql2 for SHA-2 authentication. |

## Server and cluster comparisons

The [local results](live-results.txt) cover 8.4.10, 9.7.4, 26.7.0 and 26.10.0. The SQL fixtures use [sql-ddl-kit revision 4006ff6](https://github.com/Lior-Altarescu/sql-ddl-kit/tree/4006ff6). Each version passed 79 [server comparisons](server-live.mjs), 952 [prepared GTID and application comparisons](workload-live.mjs), seven [concurrency comparisons](concurrency-live.mjs) and a [two-server replication scenario](cluster-live.mjs). The server checks use a reconstruction of the reported SQL categories. The original 33 statements were unavailable. These are independent checks. No downstream private application test suite was available here.

Run [the standalone suite](#reproduce-without-docker) and, with mysql2 installed, run these additional checks on a non-root Linux test host.

```sh
npm run test:server
node cluster-live.mjs /path/to/mysql-installations
```

The replication comparison starts fresh MySQL pairs on loopback. It checks visible rows, the connected replica count and replica thread status across a pause, rollback, savepoint and restart. The separate [native tests](server-integration.test.mjs) cover account rotation, prepared access after revocation, promotion, divergence and cleanup.

The Rust cluster serializes writes in one process and applies committed snapshots in order. Positions and transaction identifiers describe this local log. Once all nodes share a committed prefix, the server frees its snapshot history and retains transaction counters. Stopped, delayed and divergent nodes can still accumulate history until they catch up or are reseeded. A divergent prefix stops replication to protect local writes. The current source also supports [live and finite binary log exports](GUIDE.md#exporting-committed-row-events) for selected row types including decimal, temporal, binary, JSON and point values. A replica can create tables from the captured DDL. Tables created before capture must match on both sides. A MySQL replica can follow the stream by GTID or file position. Captured views, triggers and routines require matching definer accounts on the receiving server. Synthetic users, roles and grants can be exported with `binlogAccounts: true`. The resulting files contain password verifiers. The Node API can [poll a MySQL source](GUIDE.md#following-a-running-mysql-source) for supported numeric, temporal, text, binary and JSON row changes using a file or GTID cursor, including tagged intervals. Named cursors survive simulated restarts. [GTID relay](GUIDE.md#relaying-source-gtids) can preserve the UUID, optional tag and sequence of imported transactions. Opt-in [schema replay](GUIDE.md#replaying-additive-migrations) supports simple database, table and index creation and adding a column. TCP sessions can tag local commits with `SET GTID_NEXT='AUTOMATIC:tag'`. TCP sessions also accept explicit local and foreign GTIDs for supported DML, DDL, account changes and procedure writes. Text queries, SQL-level prepared statements and binary prepared statements can seed snapshot history with `SET GLOBAL gtid_purged`. Reusing a successful prepared assignment can commit pending changes before checking the new set. Native external SQL channels, disk recovery and automatic election remain open. Performance and information schema views expose selected columns. Use this for trusted local tests with synthetic data.

## Phases 73–78

| Phase | Implementation and checks |
| --- | --- |
| 73 | Added fixture initialization from a file or SQL text, connection getters, and tests for invalid startup and cluster state. |
| 74 | Added role creation, nested grants, admin option, default and active roles, cycle checks and role metadata. |
| 75 | Compared global and session variables, per-connection counters and privilege views. |
| 76 | Compared tagged GTID arithmetic, separate received and applied positions, and GTID waits during pause and catch-up. |
| 77 | Buffered native packet reads, reused a reply channel per connection and exercised managed mysql2 pools across rollback, shutdown and restart. |
| 78 | Replayed a deterministic workload on all four profiles and checked packaged builds. |

The 952 comparisons per profile include 512 prepared GTID operations, five malformed sets and 435 application checks. A restricted user runs 64 transactions with savepoints and prepared reads. Checks include setup, role activation, permission failures and reads before and after refreshing revoked permissions. The counts describe a fixed corpus. They do not measure the percentage of MySQL features supported.

Role support covers selected account statements and database and table grants. Mandatory roles, complete system catalogs, arbitrary authentication plugins and full privilege equivalence remain outside this coverage. The native GTID wait tests cover scalar queries. Tagged set arithmetic does not implement a MySQL replication transport. The Node helper exposes a small subset of the MySQL container lifecycle and cannot supply Docker networks or unrelated services.

## Phases 67–72

| Phase | Validation and scope |
| --- | --- |
| 67 | Extended the live comparison to cross-schema reads, DDL, catalog inventory, user rotation, privilege metadata and variables. The comparison disables the reference event scheduler to exclude its daemon from Threads_running. |
| 68 | Separated receiver and applier positions, added per-instance UUIDs, GTID set operations and delayed replication, and reclaimed acknowledged log images. |
| 69 | Compared repeatable reads with current locking reads, a blocked update, statement timeout and subsequent commit on two real connections. |
| 70 | Added scoped grant delegation, replication monitoring, privilege views, lock wait metadata and session lock timeouts. |
| 71 | Tested client disconnects, rollback of open transactions, replication partitions, promotion, restart and explicit recovery of a divergent branch. |
| 72 | Tested packaged Linux x64 and Windows x64 builds and the Linux ARM64 binary under QEMU. The macOS x64 and arm64 builds are unverified at runtime. Added a server benchmark and checked large result packets, including TINYTEXT, MEDIUMTEXT and LONGTEXT. |

The cluster tests use the same Rust implementation across profiles. Real MySQL pairs validate common SQL outcomes. The failure controls, time delays, reseeding and promotion policy are local testing features. Full GTID protocol support, general privilege parity, multi-source channels and durable recovery remain open.

## Phases 49–54

[SQL comparisons](next-live.mjs) ran on three fresh standalone MySQL installations. Each version used its own private Unix socket. The same Rust engine runs in the embedded package and the [optional server](wire). See [live output](live-results.txt) and [reproduction steps](#reproduce-the-release-checks).

| Phase | 9.7.4 | 26.7.0 | 26.10.0 |
| --- | ---: | ---: | ---: |
| 49 · Same-name views, triggers, procedures and cross-schema calls | 28/28 | 28/28 | 28/28 |
| 50 · Shared locking reads and upgrades | 5/5 | 5/5 | 5/5 |
| 51 · Cursor parameters and GET DIAGNOSTICS CONDITION 1 | 13/13 | 13/13 | 13/13 |
| 52 · Unsigned subtraction, SQL modes and 48-digit DECIMAL columns | 12/12 | 12/12 | 12/12 |
| 53 · Table and view comments in the catalog | 6/6 | 6/6 | 6/6 |
| 54 · Advisory lock lifetime, system variables and catalog joins | 11/11 | 11/11 | 11/11 |
| **New SQL cases** | **75/75** | **75/75** | **75/75** |
| [mysql2 checks](wire-live.mjs) | 51/51 | 51/51 | 51/51 |
| [Generated statements](release-live.mjs) | 2,632/2,632 | 2,632/2,632 | 2,632/2,632 |
| Upstream math statements | 37/37 | 37/37 | 37/37 |

The generator compares a LEFT JOIN after each transaction. Seeds 0x25730, 1, 42 and 4294967295 yielded 661, 655, 659 and 657 statements. The pinned math selection now extends through line 173. The runner checks large integer strings exactly. The embedded catalog test compares UTF-8 bytes for BINARY identifiers. The wire test checks Buffer results directly.

The [ORM suite](integration/orm.mjs) uses disposable databases. It runs Prisma migrate deploy twice with one migration, TypeORM synchronization on a new table, Drizzle replay with two history entries and Sequelize association access in both directions. Other checks cover 36 native Rust tests, Node, Chromium and sql-ddl-kit. [Benchmark results](docs/benchmarks.md) include the earlier candidate on the same host.

### Remaining gaps in rc.5

- The default application schema is reserved. Shared temporary tables, stored object dependencies and permission checks remain incomplete.
- FOR SHARE supports single-table reads. Predicate locks approximate InnoDB range boundaries. Contended GET_LOCK returns immediately even for a positive timeout. Embedded calls run synchronously.
- Cursor results are materialized at OPEN. Local values and output variables are integer-oriented. Nested handlers, additional diagnostics fields, multiple result sets and error recovery remain incomplete.
- Named time zones, full Unicode collation weights, numeric coercion and SQL modes still have gaps. Unsigned subtraction support covers unsigned casts and large unsigned values.
- The wire implementation infers some types from values. Prepared metadata for expressions, wildcard queries and temporal columns in joins is incomplete. Migration coverage excludes shadow databases, arbitrary migration histories and the full upstream suite.

## Phases 43–48

The rc.4 run used fresh standalone Linux servers with networking disabled. The [SQL runner](next-live.mjs) compares result rows, affected counts and selected errors by number and SQLSTATE. The [recorded results](live-results.txt) include previous suites. The older sections below describe their respective release candidates.

| Phase | 9.7.4 | 26.7.0 | 26.10.0 |
| --- | ---: | ---: | ---: |
| 43 · CREATE, USE, DROP, joins, metadata and foreign keys across databases | 23/23 | 23/23 | 23/23 |
| 44 · Transaction and locking reads | 7/7 | 7/7 | 7/7 |
| 45 · Cursor loop, NOT FOUND, duplicate key handler, SIGNAL and RESIGNAL | 12/12 | 12/12 | 12/12 |
| 46 · Unicode keys, TIME_TRUNCATE_FRACTIONAL and offset conversions | 15/15 | 15/15 | 15/15 |
| 47 · SERIAL, charset syntax, defaults and ALTER | 7/7 | 7/7 | 7/7 |
| 48 · Qualified projections, same-name joins and rejected parent drops | 9/9 | 9/9 | 9/9 |
| **New SQL cases** | **73/73** | **73/73** | **73/73** |
| [mysql2 checks](wire-live.mjs) including two range conflicts | 49/49 | 49/49 | 49/49 |
| [Generated statements](release-live.mjs) across four seeds | 2,504/2,504 | 2,504/2,504 | 2,504/2,504 |
| Selected upstream math statements | 33/33 | 33/33 | 33/33 |

The generator now copies rows into a second table using INSERT SELECT, mutates both tables, then checks both after commit or rollback. The four seeds in phase 29 generated 629, 623, 627 and 625 statements respectively. The pinned upstream math input now covers single-line SELECT statements in the first 166 lines excluding FROM and RAND. See [reproduction instructions](#reproduce-the-release-checks). The [performance comparison](docs/benchmarks.md) records the cost of branching and writing. The release also passed 33 Rust tests, Node, Chromium and sql-ddl-kit checks.

### Remaining gaps in rc.4

- The default schema is reserved. Schema-specific permissions, temporary tables, stored objects and metadata are incomplete. Test migrations that depend on these features against MySQL.
- Under repeatable read, an unlimited single-table FOR UPDATE protects matching writes using a predicate. InnoDB also depends on index order, gaps between entries and query plans. LIMIT scans only track selected rows and offsets. The wire check observes a pending insert for 150 ms before rollback. Long scheduling delays can affect that check.
- Cursors materialize SELECT results at OPEN. FETCH targets integer variables. A handler body can assign a local variable or rethrow the error. Nested handlers, cursor queries with local bindings, multiple result sets and general error recovery remain incomplete.
- Unicode folding approximates selected collations. Named time zones, complete SQL modes, numeric coercion and warning behavior remain open.
- The [client suite](integration/orm.mjs) checks CRUD through four clients, Sequelize schema changes, TypeORM migration replay and reversal, Drizzle migration replay and Prisma-generated DDL through Prisma Client. Prisma migrate deploy, shadow databases, arbitrary migration histories and the full upstream test suite remain unverified.

## Phases 37–42

[mylitedb v0.1.0-rc.3](https://github.com/Lior-Altarescu/mylitedb/releases/tag/v0.1.0-rc.3) runs the same Rust implementation in Node, the browser and the local socket server. Fresh standalone reference servers ran in disposable directories with networking disabled. See [live output](live-results.txt), the [comparison runner](changes-live.mjs) and [native regression tests](tests/session_program.rs).

| Phase and behavior | 9.7.4 | 26.7.0 | 26.10.0 |
| --- | ---: | ---: | ---: |
| 37 · Session autocommit, DDL boundaries, savepoints and rollback | 26/26 | 26/26 | 26/26 |
| 38 · Ordered locking reads, limits, offsets, NOWAIT and SKIP LOCKED | 6/6 | 6/6 | 6/6 |
| 39 · Local integers, assignment, SELECT INTO and cardinality errors | 14/14 | 14/14 | 14/14 |
| 40 · IF, ELSEIF, ELSE, nested branches and WHILE loops | 11/11 | 11/11 | 11/11 |
| 41 · OUT, INOUT, session variables, affected counts and invalid arguments | 14/14 | 14/14 | 14/14 |
| 42 · Compact dates, timestamp arithmetic, formatting and signed durations | 14/14 | 14/14 | 14/14 |
| **New SQL cases** | **85/85** | **85/85** | **85/85** |
| [mysql2 protocol and session checks](wire-live.mjs) | 47/47 | 47/47 | 47/47 |

The same cases run once per server. Counts include setup and cleanup. For each SQL statement the runner compares ordered rows, affected counts, or the error number and SQLSTATE. It does not compare every warning, protocol field or query plan. The protocol suite includes two sessions competing for locks and a two-writer deadlock. The [ORM tests](integration/orm.mjs) verify basic CRUD, rollback through Sequelize and Prisma, and a Sequelize migration.

All earlier comparison groups ran again, including the 92 SQL cases from rc.2, 10,894 scalar results and 2,116 generated statements per version. Four deterministic seeds cover the generated workload. Release checks also included 30 Rust integration tests, Node, sql-ddl-kit and Chromium. See [reproduction instructions](#reproduce-the-release-checks).

### Boundaries of the new behavior

- A single-table locking read sorts by ordinary columns before applying LIMIT. The engine tracks matched row IDs. InnoDB can lock additional index ranges, gaps and rows visited by an execution plan. Repeatable reads take a snapshot at transaction start. A concurrent change may cause a stale-snapshot error.
- Procedures accept integer, decimal, text and temporal parameters and locals. Use session variables for outputs or negotiate CLIENT_PS_MULTI_RESULTS for binary output bindings. The wire protocol returns successive SELECT results. A failing CALL preserves earlier successful writes, which remain subject to rollback inside an explicit transaction. Control flow is bounded to 100,000 execution steps. Cursor handling, handlers, nested declarations and error recovery remain incomplete. See the [routine guide](GUIDE.md#calling-an-integer-procedure).
- Calendar arithmetic counts complete months, years and quarters. Named time zones, permissive invalid dates, fractional time conversions and many format directives remain incomplete.
- The previous [write, metadata and protocol limitations](#remaining-differences) still apply. In rc.3 mylitedb supported a single application schema and a subset of server behavior. A passing suite establishes agreement on the exercised cases only.

## Phases 31–36

[mylitedb v0.1.0-rc.2](https://github.com/Lior-Altarescu/mylitedb/releases/tag/v0.1.0-rc.2) passed these checks against fresh standalone MySQL servers. The engine and socket server run in Rust. Node drives the comparisons. The test run used no Docker. [View the live results](live-results.txt).

| [SQL comparisons](changes-live.mjs) | 9.7.4 | 26.7.0 | 26.10.0 |
| --- | ---: | ---: | ---: |
| 31 · INSERT SELECT, self-copy, source parameters, failed batch atomicity and rollback | 14/14 | 14/14 | 14/14 |
| 32 · INSERT IGNORE, REPLACE, NULL keys, multiple unique conflicts and warnings | 15/15 | 15/15 | 15/15 |
| 33 · ON DUPLICATE KEY UPDATE, incoming aliases, VALUES warnings and changed counts | 14/14 | 14/14 | 14/14 |
| 34 · NO_AUTO_VALUE_ON_ZERO, strict integer bounds, clipping, SHOW WARNINGS and SHOW ERRORS | 19/19 | 19/19 | 19/19 |
| 35 · Connection collations, accented comparisons, unique keys, LIKE and ESCAPE | 18/18 | 18/18 | 18/18 |
| 36 · SHOW INDEX, SHOW FULL COLUMNS and migration steps | 12/12 | 12/12 | 12/12 |
| **New SQL comparisons** | **92/92** | **92/92** | **92/92** |

The [wire checks](wire-live.mjs) passed 26 comparisons on each profile, including prepared upserts and the connection collation. The [client suite](integration/orm.mjs) ran basic CRUD with Drizzle, TypeORM, Sequelize and Prisma. It also used Sequelize’s query interface to create and populate a table, add a column and unique index, inspect the schema, update data, remove the index and column, rename the table, confirm surviving rows and drop the table.

The earlier 399, 84 and 106 comparison groups, 49 diagnostics, profile, DDL and math cases, 10,894 scalar values and 2,116 generated statements passed per profile. Generated workloads use the four seeds listed below. The release checks also passed 25 Rust integration tests, Node regressions, sql-ddl-kit checks and Chromium smoke tests.

### How to interpret the results

The same scenarios run on all three versions. Counts include setup and teardown. The new SQL suite compares ordered rows, affected counts or the error number and SQLSTATE. It selects utf8mb4_0900_ai_ci explicitly because mysql2 can negotiate a different collation. It disables FOUND_ROWS for changed-row comparisons. The protocol suite separately exercises mysql2’s default FOUND_ROWS behavior. Follow the [release check instructions](#reproduce-the-release-checks) to rerun the suites.

### Remaining differences

- **Writes** — Triggered tables reject REPLACE and duplicate-key updates. Multi-index conflict order, foreign-key cascades during replacement, generated IDs and some IGNORE conversions can differ from InnoDB.
- **Diagnostics and text** — Only selected SQL modes and conversion warnings are implemented. Parser errors and stored program diagnostics are incomplete. Unicode comparisons use approximate weights, with partial support for connection and column collation combinations.
- **Migrations** — The tested Sequelize flow covers one schema and one ordinary table. Index cardinality uses local key counts. Server statistics, expression indexes, privileges, table options and other migration tools can differ.
- **Engine and protocol** — Multiple application schemas, stored program control flow, named time zones, lock scheduling, gap locks and complete packet and result metadata remain open. The socket accepts requests up to 8 MiB.

Keep application-specific integration tests on real MySQL for these areas. The remaining sections record earlier iterations.

## Phases 25–30

The release candidate passed the following comparisons against **each** of MySQL 9.7.4, 26.7.0 and 26.10.0. These groups were rerun for the second release candidate. These counts describe a finite suite. They do not establish a percentage of the MySQL specification.

| Phase | Evidence and scope |
| --- | --- |
| 25 | All four ORM clients completed insert, read, update, read back and delete on a two-column model. Tested with Drizzle 0.45.4, TypeORM 0.3.31, Sequelize 6.37.8 and Prisma 6.19.0. The earlier 19 mysql2 protocol checks also passed. |
| 26 | 17 diagnostics checks and 9 DDL statements passed. The seven earlier rejection probes now compare error number and SQLSTATE, including the duplicate referential action syntax error. Text truncation in relaxed mode reports warning 1265 and SHOW WARNINGS returns the row numbers. |
| 27 | 6 version and system variable queries passed. The standalone servers report an update suffix of .0 for 9.7 and 26.10. Older image fixtures recorded .1. The 26.7 profile rejects both forms of the update version query. Reported platform variables describe the reference Linux builds. |
| 28 | 17 deterministic SELECT statements passed from the first 41 lines of the pinned MySQL func_math.test. The harness excludes RAND, EXPLAIN and test directives. Numeric values use absolute tolerance 1e-10. Formatted strings and NULL are compared exactly. The full upstream suite remains open. |
| 29 | 2,116 generated statements passed across seeds 0x25730, 1, 42 and 4294967295. Cases cover writes, NULL, duplicate keys, savepoints, rollbacks, commits and sorted reads. The harness compares rows, affected counts or error number and SQLSTATE. |
| 30 | Integer conversion now avoids allocating arbitrary precision numbers for in-range integers. Simple reads borrow the table and writes without matching triggers skip the old table snapshot. See [performance measurements](README.md#performance). |

The earlier 399, 84 and 106 comparison groups and 10,894 scalar values per profile also passed. The release verification included 21 Rust integration tests, Node regressions, sql-ddl-kit introspection and Chromium smoke tests. Historical sections below describe the results at those phases.

**Remaining gaps** include multi-schema catalogs, SQL modes beyond the supported strict and relaxed subset, complete diagnostics, complex stored programs, collations, temporal coercion, InnoDB lock scheduling, full protocol metadata, ORM migrations and production server features. The socket reports the reference max_allowed_packet variable but enforces an 8 MiB request limit. Test these cases on real MySQL.

### Reproduce the release checks

Follow [the standalone setup](#reproduce-without-docker) first. In a clean checkout install the optional test clients and download the pinned external test in a temporary location. The harness validates its Git blob identifier. Use only disposable reference servers.

```sh
(cd integration && npm ci && ./node_modules/.bin/prisma generate)
scratch=$(mktemp -d)
curl -fsSL https://raw.githubusercontent.com/mysql/mysql-server/14f6f5119f993f74a8514352108d9337182d5be5/mysql-test/t/func_math.test -o "$scratch/func_math.test"
export MYLITE_MATH_TEST="$scratch/func_math.test"
export MYLITE_ORM_DIR="$PWD/integration"
bash standalone.sh /path/to/mysql-installations /path/to/sql-ddl-kit "$MYLITE_ORM_DIR/node_modules/mysql2/promise.js"
```

Set SEED to a different unsigned 32-bit integer to rerun the generator. Use a disposable ddl_test database. The client harness creates and drops application tables and migration history tables.

## Phases 19–24

The latest run used fresh standalone installations of all three releases over private Unix sockets. The SQL engine, statement cache, transaction handling and local protocol server are Rust. The JavaScript harness uses mysql2 to compare against the servers. No Docker runtime, server fallback or production MySQL data directory was used.

| MySQL server | Earlier database checks | New database checks | New mysql2 wire checks | Scalar results |
| --- | ---: | ---: | ---: | ---: |
| 9.7.4 | 483/483 | 106/106 | 19/19 | 10,894/10,894 |
| 26.7.0 | 483/483 | 106/106 | 19/19 | 10,894/10,894 |
| 26.10.0 | 483/483 | 106/106 | 19/19 | 10,894/10,894 |

The three profiles repeat the same cases. Most comparisons are individual scalar values from batched queries. Setup statements are included. These results cover the tested inputs only. The official command-line client from each distribution also connected, read the selected version, inserted two rows and returned a sum of 10. All 18 native Rust integration tests passed, along with the Node regression suite, Chromium checks and the 62 earlier mysql-wasm comparisons.

[database-live.mjs](database-live.mjs) compares rows, DML affected counts, selected errors and successful execution. It explicitly disables the mysql2 IGNORE_SPACE client flag to match a default session. [wire-live.mjs](wire-live.mjs) compares two mysql2 connections to the native executable against two connections to each reference server. It checks repeated prepared execution, nullable and Unicode values, rollback, NOWAIT and a two-writer deadlock. The deadlock test compares one successful statement and one 1213/40001 error, allowing the victim to differ. See the [setup instructions](GUIDE.md#connect-a-mysql-driver) and [native regressions](tests/database.rs).

| Phase | Added | Remaining differences |
| --- | --- | --- |
| 19 | CREATE TABLE LIKE, ALTER and standalone table rename, TRUNCATE, setting and dropping defaults | Single application schema, incomplete dependency rewrites and foreign-key restrictions, extended DDL and index combinations |
| 20 | Integer RETURN functions in projections, sequential BEGIN/END procedure statements, BEFORE INSERT and UPDATE assignments, simple writable views | Compound control flow, error handlers, output parameters, complete trigger order, view column mapping and CHECK OPTION. A failing multi-step procedure can roll back earlier steps differently |
| 21 | DESCRIBE, SHOW COLUMNS, selected variables, KEY_COLUMN_USAGE, column key and extra fields | Partial SHOW syntax, catalogs, privileges, default formatting, index and variable coverage |
| 22 | Snapshot rebasing for disjoint writes, shared allocation counters, READ COMMITTED, REPEATABLE READ, SKIP LOCKED, socket lock waits and deadlock victim rollback | Snapshot timing, current reads, competing unique-key inserts, gap locks, lock queues, metadata locks and other isolation modes differ from InnoDB |
| 23 | Per-session parsed statement handles, quoted placeholder handling, SQL PREPARE, EXECUTE USING and DEALLOCATE, browser and native APIs | Deferred validation, partial variable support, parameter and result metadata, automatic repreparation and cursor behavior |
| 24 | Private Unix socket transport, handshake, query, ping, connection reset and a subset of binary prepared execution | No TCP, TLS or account management. Column types are inferred from results. Prepare replies give parameter counts without result-column descriptions. Multi-packet transfers, full diagnostics and client-specific behavior remain open |

The new checks also revisit phases 13–18. They cover qualified correlations in subquery predicates, LAG, LEAD, running and partition aggregates, mixed numeric comparisons, decimal division, fixed UTC offsets, explicit COLLATE, wildcard JSON paths, simple JSON_TABLE, JSON_ARRAY_APPEND, JSON_MERGE_PATCH, BETWEEN, TRUNCATE and additional string and numeric functions. Complex expressions, full MySQL Unicode weights, named time zones and nested JSON_TABLE remain unsupported.

## Phases 13–18

All six iterations changed the Rust engine. The comparison tools use separate standalone servers on private Unix sockets. mylitedb and its tests in this run used no Docker. The native library, Node build and browser build share the SQL implementation. MySQL and mysql2 are reference-test dependencies only.

| Reference server | Earlier live checks | New SQL statements | Generated scalar values |
| --- | ---: | ---: | ---: |
| MySQL 9.7.4 | 399/399 | 84/84 | 10,894/10,894 |
| MySQL 26.7.0 | 399/399 | 84/84 | 10,894/10,894 |
| MySQL 26.10.0 | 399/399 | 84/84 | 10,894/10,894 |

These are focused results. They cannot predict the percentage of applications or arbitrary SQL that will behave identically. The same cases ran against each release. The version profiles still share most behavior.

- [phase-live.mjs](phase-live.mjs) compares successful SELECT rows with mysql2 including JS types, affected row counts for writes and DDL, and errno plus SQLSTATE for the rejected statements. The driver returns dates as strings and preserves large integers. The suite includes setup statements. It does not compare warnings, execution plans or protocol metadata.
- [scalar-matrix.mjs](scalar-matrix.mjs) compares individual returned values in 227 batched SELECT statements per release. It covers 4,896 calendar results, 3,870 integer arithmetic and equality results, 1,680 Unicode and string results and 448 JSON extraction and type results. The matrix exercises repeatable inputs. It is not a random fuzzer.
- [native-live.mjs](native-live.mjs) retains the 399 earlier checks described below. Seven of the 106 constraint probes per version still matched rejection through a parser or unsupported-feature error. Only the acceptance decision was scored on those probes.
- Twelve integration tests passed in the native release build, including six [phase regressions](tests/phases.rs). Node offline tests, the kit compatibility suite, a Chromium smoke test across all profiles and 62 separate mysql-wasm comparisons also passed.

### Implemented scope and known gaps

| Phase | Implemented and exercised | Still open |
| --- | --- | --- |
| 13 | CTEs including simple recursive UNIONs, derived tables, uncorrelated scalar, EXISTS and IN subqueries, UNION ALL and deduplication, aggregate HAVING, DISTINCT aggregates, ROW_NUMBER, RANK and DENSE_RANK | General correlations and lateral queries, arbitrary recursive plans, full set-operation coercion, window frames, additional analytic functions and complex grouping |
| 14 | Signed and unsigned integer widths through BIGINT, DECIMAL storage up to 65 digits with scale up to 30, selected casts, wide arithmetic and aggregates, range errors | General coercion, floating-point extremes, complete decimal expression precision and overflow rules, wide auto-increment sequences, warnings |
| 15 | DATE, TIME, DATETIME and TIMESTAMP validation, fractional precision, calendar arithmetic, formatting, UTC clock functions and timestamp defaults | Named time zones, permissive dates and SQL modes, ON UPDATE timestamps, full formatting and interval grammar. The shared clock has millisecond resolution |
| 16 | Case and accent folding, selected binary and legacy padding behavior, LIKE, unique keys, filters and grouping, collation metadata and foreign-key checks | MySQL weight tables, language-specific sorting, coercibility, full charset conversion, mixed collations and grapheme edge cases |
| 17 | JSON columns, validation, constructors, extraction, arrows, type, length, depth, keys, containment, set, insert, replace and remove operations | Recursive paths and nested JSON_TABLE, binary JSON ordering, exact numeric and formatting semantics, all mutation edge cases |
| 18 | Common conditional, numeric and string functions including NULL propagation, Unicode slicing, concatenation, padding, modulo and rounding | The full function catalog, implicit argument conversions, error and warning parity, regular expressions and locale-specific cases |

The combined regression run exposed duplicate COLLATE handling, incompatible foreign key collations, JSON columns on MEMORY tables and CEIL/FLOOR parsing. The final run includes the fixes. Use the [standalone instructions](#reproduce-without-docker) to rerun the comparison scripts.

## Cycles 7–12

The final run started three standalone MySQL installations in private temporary directories using Unix sockets with networking disabled. Each test used a fresh random schema. mylitedb ran locally as Rust compiled to WebAssembly. The reference servers and mysql2 were used only by the test harness. No Docker process or fallback database was involved.

| Reference release | Live checks passed | Mismatches |
| --- | ---: | ---: |
| MySQL 9.7.4 | 399/399 | 0 |
| MySQL 26.7.0 | 399/399 | 0 |
| MySQL 26.10.0 | 399/399 | 0 |

The 399 checks per release consist of 58 checks for the six cycles, eight table-change checks, 207 strict DDL cases, the constraint parent table and 106 constraint probes, two commerce batches and 17 negative partition or spatial cases. Setup statements count as checks when the harness compares successful execution. Each commerce batch compares all returned rows, including totals and precision and scale metadata. The strict DDL and constraint probes compare acceptance only. A rejection can match because mylitedb lacks syntax support. The negative partition and spatial checks compare both errno and SQLSTATE. mylitedb also rejected a duplicate audit key with 1062 and left both tables unchanged.

| Cycle | Rust changes | Scope of the live probes |
| --- | --- | --- |
| 7 | DISTINCT and pagination | Duplicate values, NULL, ordering, zero limit, offset and both bound forms |
| 8 | Read-only views | Nested reads, current values, DROP and selected catalog fields |
| 9 | Stored procedures | No arguments, integer inputs, CALL, updates and ROUTINES |
| 10 | AFTER triggers | INSERT, UPDATE, DELETE, OLD, NEW, rollback, a failed multi-row write and TRIGGERS |
| 11 | Cartesian point functions | Coordinates, text, type, SRID 0, equality, distance, filtering and NULL |
| 12 | Shared sessions | Uncommitted reads from another session, conflicting and disjoint locking reads, error 3572/HY000, rollback and commit visibility |

The Rust integration suite passed all six tests. Node regression tests, Chromium smoke tests and 62 earlier mysql-wasm comparison statements also passed. The 1,197 live checks repeat the same scenarios across releases. This measures agreement on the tested cases only.

### Reproduce without Docker

Use Linux as a non-root user with Rust, Node, GNU timeout and mysql2 installed. The script builds the wire binary with Cargo. Extract the standalone MySQL distributions into four directories named 8.4.10, 9.7.4, 26.7.0 and 26.10.0 under one root. Each directory must contain bin/mysql and bin/mysqld. Supply the sql-ddl-kit revision above and mysql2/promise.js. The third argument defaults to the kit checkout's node_modules/mysql2/promise.js. Keep TMPDIR short enough for Unix socket paths.

```sh
cargo test --release --locked
sh build.sh
node verify.mjs /path/to/sql-ddl-kit
bash standalone.sh /path/to/mysql-installations /path/to/sql-ddl-kit /path/to/mysql2/promise.js
```

The runner creates and removes its own temporary servers. For memory-backed reference files on Linux, set TMPDIR to /dev/shm if it has enough free space. See GUIDE.md for the build toolchain and session examples.

## Cycles 4–6

All four previously failing statements from [table-changes-live.js](https://github.com/Lior-Altarescu/sql-ddl-kit/blob/4006ff6/packages/core/test/table-changes-live.js) now execute in the embedded engine. mylitedb passed the focused comparisons below. They cover selected behaviors and do not establish complete server or SQL compatibility.

| Embedded engine check | MySQL 9.7.4 | MySQL 26.7.0 | MySQL 26.10.0 |
| --- | ---: | ---: | ---: |
| Original table-change sequence | 5/5 | 5/5 | 5/5 |
| Partition and spatial errors matching errno and SQLSTATE | 17/17 | 17/17 | 17/17 |
| Seeded strict DDL accept or reject | 207/207 | 207/207 | 207/207 |
| Decimal totals and precision/scale, original SQL | 32/32 | 32/32 | 32/32 |
| Decimal totals and precision/scale, regenerated SQL | 32/32 | 32/32 | 32/32 |
| Advanced migration, original and regenerated | Passed | Passed | Passed |
| Partition catalog, routing probes and SHOW CREATE replay | Passed | Passed | Passed |

The same inputs run on each release. The original and regenerated commerce cases cover the same 32 schemas. An acceptance match alone gives no assurance of matching expression values or error reasons. For the 17 invalid probes both the number and SQLSTATE were compared. Message text may differ.

### Cycle 4 — table changes

Implemented combined default character set, collation and MODIFY, hash partition changes, POINT declarations, spatial index validation and catalog entries, DROP INDEX, REMOVE PARTITIONING and online DDL modifiers. Tests verify retained data and old branch state after ALTER, failed conversions, partition selection, spatial SHOW CREATE replay, index type and column collation. The embedded engine parses supported ALGORITHM and LOCK modifiers while using its own atomic table rebuild.

### Cycle 5 — partitioning

Implemented integer hash and linear key routing, range and list bounds, multi-column list keys, dates, YEAR functions and hash subpartitions. The real servers produced the expected catalog rows and error codes in migration-reference.json. mylitedb routed the fixture rows and reproduced those catalog rows before and after schema replay. The engine filters persistent rows on reads. There are no separate physical partition files.

### Cycle 6 — migrations and data behavior

Added column position changes, index renames, composite index changes, constraint removal, TABLE_CONSTRAINTS metadata and integer LINEAR KEY hashing. Tests compare the server assignments of 13 signed INT values across 2, 5 and 8 buckets. The advanced migration compares column order, ledger index membership and remaining foreign-key/check names. Additional tests exercise generated expressions, defaults, decimal sums and averages. Commerce batches use ddl_test in place of the kit's two database names, with one fresh instance per batch.

The optional server.mjs backend was separately tested with real MySQL. The tests created and queried a view, trigger and procedure, checked visibility through a second connection, observed NOWAIT error 3572 on a locked row and rolled back. Those historical adapter runs were excluded from cycle 6 native counts. The new native suite independently covers this scenario.

## Earlier verification

| Real reference server | Constraint and storage outcomes | Generated definitions accepted by mylitedb | Core mysql.sql and extended data exercise | Kit catalog round trip |
| --- | ---: | ---: | --- | --- |
| MySQL 9.7.4 | 106/106 | 38/38 | Passed | Passed |
| MySQL 26.7.0 | 106/106 | 38/38 | Passed | Passed |
| MySQL 26.10.0 | 106/106 | 38/38 | Passed | Passed |

Each row covers the same suite on a different server. The 318 comparisons cover 106 distinct cases. The 38 replays are the accepted subset. For each version, 68 statements were expected to reject. Ten of those mylitedb rejections mention a parser error or unsupported feature. Matching rejection does not establish that the reason or error number agrees. These tests do not measure overall MySQL compatibility.

The reference runner launched isolated Docker containers with no external network and a temporary memory-backed data directory. It ran the original six-statement MySQL fixture, exercised decimal calculations and cascading deletion, then compared the actual table inventory after the constraint probes with the kit's expected inventory. The results are in reference.json. The native comparison uses those observations as test data. The engine has no runtime dependency on that file, Docker or mysql-wasm.

## First three implementation cycles

1. **DDL and integrity.** The core fixture passed with generated tax values and cascading deletion. Initial constraint agreement was 77/106 per version. Implemented ALTER ADD, RENAME and DROP COLUMN, ADD CONSTRAINT, DROP TABLE, fixed-point DECIMAL up to 28 digits, unsigned integer range checks within i64, ENUM, generated columns, CHECK and foreign keys. Parent mutations support restriction, cascading and SET NULL. DDL rebuilds validate existing rows before publication.
2. **Indexes and storage validation.** The 29 mismatches led to index prefix and expression support, invisible columns, index-width checks, row-format rules, reserved names, engine-specific checks and additional type declarations. This brought agreement to 106/106. Physical storage remains mylitedb's persistent in-memory trees. MyISAM, MEMORY and InnoDB settings influence selected checks only.
3. **Profiles and introspection.** VERSION() and @@version report the selected reference version. VERSION_WITH_UPDATE() reports 9.7.4.1 or 26.10.0.1 and is unavailable in the 26.7 profile, as observed on the servers. These are limited behavioral profiles. The kit's normalized DDL exposed a CHARSET spelling difference that now round-trips. Each profile passed empty-schema capture and two-table capture, re-import and recapture with one foreign key and the renamed column preserved. Each also accepted the kit's generated SQL for every accepted constraint case.

Native regression checks cover failed DDL, branching, unique indexes across ALTER, invisible columns, unique prefix collisions, cascade rollback and SET NULL. The existing three Rust integration tests, Node tests, local live-client check and Chromium smoke test passed. A separate 62-statement comparison used mysql-wasm 0.4.0 on MySQL 9.7 only.

## Reproduce

First build a separate checkout of sql-ddl-kit at revision 4006ff6 with npm ci and npm run build:kit. From this mylitedb directory run the following.

```sh
node ddl.test.mjs
node compatibility.mjs /path/to/sql-ddl-kit
```

The first command uses only the bundled files. The second also uses the kit's actual constraint cases, generator, parser and introspection code. To refresh reference.json using the three locally available Docker tags, run the following before the compatibility check. Each container is removed after its run.

```sh
node reference.mjs /path/to/sql-ddl-kit
```

## Running the new checks

Run from the mylitedb directory. The first command uses recorded observations without Docker. The second adds the built kit checkout. To refresh results, the remaining commands require the three local Docker tags. The server test also uses the optional mysql2 driver and Unix socket setup documented in README.md.

```sh
node verify.mjs
node verify.mjs /path/to/sql-ddl-kit
node migration-reference.mjs /path/to/sql-ddl-kit
node server.test.mjs /path/to/sql-ddl-kit
node verify.mjs /path/to/sql-ddl-kit
```

The migration runner uses the upstream live scripts for table changes, partitions, constraints, strict expressions and commerce. Two small test-only preload hooks record the actual CLI fixture inputs and responses for strict and commerce comparisons. The server test runs the kit's original and generated advanced migration and captures the catalog and bucket results. Source fixtures from sql-ddl-kit are covered by the included SQL-DDL-KIT-LICENSE.txt.

## Additional gaps in the embedded engine

1. See the phases 19–24 table for stored object, session and transport limits. Views materialize on reads. Wildcard expansion across schema changes can differ from MySQL. The engine remains in memory.
2. See the phases 13–18 table for expression, data type, charset, JSON and temporal limits. Binary semantics and arbitrary SQL modes remain incomplete.
3. Spatial support covers POINT values and index metadata using ordinary persistent keys. R-trees, nonzero SRIDs and the full family of geometry functions are outside the current scope. Partition support covers the documented shapes. Arbitrary expressions, complete KEY encoding, partition maintenance and optimizer pruning remain open.
4. Catalog support covers selected columns in a single schema. The kit inventory adapter translates a specific metadata query. Some ALTER combinations and extended definitions are unsupported. Native error mappings are partial. The full server test matrix is still needed before relying on mylitedb for production migrations.
