import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import assert from "node:assert/strict";
const dir = resolve(process.argv[2], "packages/core/test");
const { mysqlPartitions, rejectedPartitions } = await import(
  pathToFileURL(resolve(dir, "partitions.js"))
);
const { parse, generate } = await import(
  pathToFileURL(resolve(dir, "../dist/index.js"))
);
const docker = (args, input) =>
  execFileSync("docker", args, {
    input,
    encoding: "utf8",
    stdio: "pipe",
    timeout: 120000,
  }).trim();
const results = {};
for (const tag of ["9.7", "26.7", "26.10"]) {
  const image = "mysql:" + tag;
  const id = docker([
    "run",
    "--pull=never",
    "-d",
    "--rm",
    "--network",
    "none",
    "--tmpfs",
    "/var/lib/mysql",
    "-e",
    "MYSQL_ALLOW_EMPTY_PASSWORD=yes",
    "-e",
    "MYSQL_DATABASE=ddl_test",
    image,
  ]);
  try {
    const cli = (input) =>
      docker(["exec", "-i", id, "mysql", "-uroot", "-NBr", "ddl_test"], input);
    docker([
      "exec",
      id,
      "sh",
      "-c",
      'for i in $(seq 1 80); do if [ "$(cat /proc/1/comm)" = mysqld ] && mysql -uroot ddl_test -e "SELECT 1" >/dev/null 2>&1; then exit 0; fi; sleep 1; done; exit 1',
    ]);
    const version = cli("SELECT VERSION()");
    assert.ok(version.startsWith(tag + "."));
    const config = { dialect: "mysql", version: tag };
    for (const script of [
      "table-changes-live.js",
      "partition-live.js",
      "constraints-live.js",
    ]) {
      execFileSync(process.execPath, [resolve(dir, script), id, image], {
        stdio: "inherit",
        timeout: 120000,
      });
    }
    execFileSync(
      process.execPath,
      [
        "--require",
        resolve("capture-strict.cjs"),
        resolve(dir, "strict-live.js"),
        id,
        image,
      ],
      {
        stdio: "inherit",
        timeout: 120000,
        env: {
          ...process.env,
          MYLITE_CAPTURE: resolve("strict-" + tag + ".json"),
        },
      },
    );
    execFileSync(
      process.execPath,
      [
        "--require",
        resolve("capture-commerce.cjs"),
        resolve(dir, "commerce-live.js"),
        id,
        image,
      ],
      {
        stdio: "inherit",
        timeout: 120000,
        env: {
          ...process.env,
          MYLITE_CAPTURE: resolve("commerce-" + tag + ".json"),
        },
      },
    );
    const catalog = cli(
      "SELECT table_name,partition_name,subpartition_name,partition_method,subpartition_method,partition_description FROM information_schema.partitions WHERE table_schema='part_source' ORDER BY table_name,partition_ordinal_position,subpartition_ordinal_position",
    );
    const errors = [];
    for (const sql of [
      ...rejectedPartitions.mysql,
      ...[
        "v POINT",
        "v INT NOT NULL",
        "v POINT NOT NULL,w POINT NOT NULL",
        "v POINT NOT NULL",
      ].map(
        (cols, i) =>
          "CREATE TABLE spatial_" +
          i +
          "(" +
          cols +
          "); CREATE SPATIAL INDEX g ON spatial_" +
          i +
          "(" +
          ["v", "v", "v,w", "v(4)"][i] +
          ")",
      ),
    ]) {
      try {
        cli(sql);
        throw Error("unexpected acceptance: " + sql);
      } catch (e) {
        const match = /ERROR (\d+) \((\w+)\)/.exec(String(e.stderr));
        if (!match) throw e;
        errors.push({ sql, errno: Number(match[1]), state: match[2] });
      }
    }
    const generated = generate(parse(mysqlPartitions, config), config);
    results[tag] = { version, catalog, errors, generated };
    writeFileSync(
      "migration-reference.json",
      JSON.stringify(results, null, 2) + "\n",
    );
  } finally {
    docker(["rm", "-f", id]);
  }
}
