# mylitedb v0.1.0-rc.10

This documentation release adds a 40-second walkthrough and runnable examples. The database engine is unchanged from rc.9. This prerelease targets MySQL 8.4 and newer integration tests. Install the exact version for reproducible fixtures.

```sh
npm install --save-dev --save-exact mylitedb@0.1.0-rc.10 mysql2
```

- Use INTERSECT and EXCEPT with DISTINCT or ALL, grouped ADD COLUMN migrations, invisible columns and prefix indexes.
- Test default roles, account management privileges, TLS and single-byte character set conversions.
- Stop replica SQL threads at GTID boundaries, replay ENUM and SET row events and follow additive schema changes.

Local comparisons matched 1,449 SQL and protocol scenarios and 58 replication observations on each of MySQL 8.4.10, 9.7.4, 26.7.0 and 26.10.0. See the [roadmap](https://github.com/Lior-Altarescu/mylitedb/blob/v0.1.0-rc.10/docs/mysql-roadmap.md) for remaining limitations, including multi-source replication and InnoDB locking.

Use synthetic credentials and trusted local fixtures. Account binlog export can include password verifiers.

## Automated npm releases

The GitHub Actions workflow in `.github/workflows/publish.yml` publishes the public `mylitedb` package on a published GitHub Release. The v0.1.0-rc.10 tag push publishes directly to `latest` so the default npm page includes the walkthrough. Later GitHub Releases for rc.9 and rc.10 skip npm publication. Branch pushes, other tag pushes, drafts and manual workflow runs do not publish.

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
