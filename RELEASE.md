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

## Automated npm releases

The GitHub Actions workflow in `.github/workflows/publish.yml` publishes the public `mylitedb` package on a published GitHub Release. Branch pushes, tag pushes alone, drafts and manual workflow runs do not publish.

### One-time setup

1. Merge the workflow into the default branch and enable GitHub Actions.
2. In [npm package settings](https://www.npmjs.com/package/mylitedb/access), add a GitHub Actions trusted publisher for owner `Lior-Altarescu`, repository `mylitedb`, workflow filename `publish.yml`. Leave the environment blank. No npm token is needed.
3. In GitHub Actions, select **Publish npm package** and **Run workflow**. This builds and tests the package and uploads the tarball without requesting publishing credentials. Only a real release exercises npm authorization.

### Publish a version

1. Update the package version and both Rust manifests and lockfiles together. Choose a version that has never been published. Commit the changes and ensure the tagged commit contains the workflow.
2. Publish a GitHub Release with a tag exactly matching `v` followed by the package version. Mark versions such as `v0.1.0-rc.9` as prereleases for the `next` channel. Publish stable versions such as `v0.1.0` as regular releases for `latest`.
3. Check the workflow result and run `npm view mylitedb dist-tags --json`. The publish job uses GitHub OIDC to publish the same tarball that passed the dry run.

The workflow builds the Linux and macOS x64 and arm64 servers and Windows x64 server from source, regenerates the Node and browser bindings, and runs the test suites. A failed build or test blocks publishing.

The package job updates the README release link, channel badge and pinned install commands before packing. It checks the README inside the archive. After npm succeeds, the `sync-readme` job updates those same entries on the default branch. Manual dry runs leave GitHub unchanged. Branch rules must allow the workflow to commit README changes. If that step fails, fix the branch permissions and rerun only the failed job to avoid publishing twice.
