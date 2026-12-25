# MySQL 8.4 compatibility probes

The reference was a disposable MySQL Community Server 8.4.10 on Linux x64.
MyLiteDB used its 8.4 profile. Both tests used temporary accounts and data.

## C1. Privilege errors on a read-only server

The probe grants a temporary account SELECT and INSERT on one table. It then
attempts the same UPDATE before and after enabling global read_only.

| Server | read_only off | read_only on |
| --- | --- | --- |
| MyLiteDB 8.4.10 profile | 1142 (42000), command denied | 1290 (HY000), server read-only |
| MySQL 8.4.10 | 1142 (42000), command denied | 1290 (HY000), server read-only |

Both servers report the read-only restriction first. The error text differs.
The existing MyLiteDB check order is unchanged.

## C2. Authentication with older clients

The legacy npm driver `mysql@2.18.1` failed against both TCP servers with
`ER_NOT_SUPPORTED_AUTH_MODE` (1251, SQLSTATE 08004). Clients that omit
`CLIENT_PLUGIN_AUTH` now receive this error before authentication.
The server continues to use `caching_sha2_password`. There is no
`mysql_native_password` fallback. For password-protected tests use
`mysql2` (verified with 3.27.0).

A separate mysql2 regression deliberately refuses the SHA-2 plugin after
negotiating plugin support. That fails on the client with
`AUTH_SWITCH_PLUGIN_ERROR`. A normal mysql2 connection then succeeds.

## Reproduction

Run `node compatibility-probes.mjs` with mysql2 installed. Install the optional
`mysql@2.18.1` in a scratch directory and point `NODE_PATH` to its
`node_modules` directory for the legacy check. The probe reports skipped
checks explicitly.

For C1, set `MYSQL_REFERENCE_URL` to an administrative connection URL with
a test database on an isolated, disposable, writable MySQL 8.4 server.
Set `MYSQL_REFERENCE_SOCKET` to its private Unix socket for both reference
connections. Run `node compatibility-probes.mjs --disposable-reference`.
**Never target a shared server.** This changes global read_only, creates
an account and writes test data. Cleanup restores the setting and drops
the account and table created by the probe.

For C2, the default target is MyLiteDB. Repeat with `MYSQL_LEGACY_URL` set
to the disposable reference's loopback TCP URL to compare the driver
error code, number and SQLSTATE.
