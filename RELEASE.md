# mylitedb v0.1.0-rc.8

Use a MySQL client against a native in-memory Rust server, load a SQL fixture at startup and test replica lag, rollback and promotion. The embedded Node and browser APIs still work without a driver.

```sh
npm install --save-dev --save-exact mylitedb@0.1.0-rc.8 mysql2
```

- Start a server or cluster with `mylitedb/testing`. Pass `initFile` or `initSql`, then use `server.connectionOptions` or `await server.createPool()`.
- Test nested roles, default privileges, credential rotation and session status.
- Compare received and executed GTID sets, wait for replication and recover from simulated node outages.

The local suite matched 79 administration checks and 952 prepared GTID and application checks per MySQL version on 8.4.10, 9.7.4, 26.7.0 and 26.10.0. The packaged tests passed on Linux x64, Windows x64 and Linux arm64 under QEMU. Both macOS builds are cross-compiled and await runtime testing.

Use synthetic data on trusted local machines. The loopback server lacks TLS. Replication uses an in-process log of committed snapshots. Full MySQL compatibility, durable recovery and external binlog replication remain open.

See the [examples](https://github.com/Lior-Altarescu/mylitedb/blob/v0.1.0-rc.8/README.md#tcp-and-replication), [compatibility report](https://github.com/Lior-Altarescu/mylitedb/blob/v0.1.0-rc.8/COMPATIBILITY.md) and [benchmark results](https://github.com/Lior-Altarescu/mylitedb/blob/v0.1.0-rc.8/docs/server-performance.md).
