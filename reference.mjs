// Regenerate reference data with three isolated, local MySQL images.
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import assert from "node:assert/strict";
const dir = resolve(process.argv[2], "packages/core/test");
const { constraintCases } = await import(
  pathToFileURL(resolve(dir, "constraint-cases.js"))
);
const fixture = readFileSync(resolve(dir, "mysql.sql"), "utf8");
const exercise = fixture.replace(
  "DROP TABLE IF EXISTS orders, accounts;",
  `
INSERT INTO accounts(email) VALUES ('ada-test');
INSERT INTO orders(id,account_id,amount) VALUES (1,1,10.25),(2,1,12.33);
SELECT * FROM orders ORDER BY id;
UPDATE orders SET amount = amount + 0.10 WHERE id = 1;
SELECT * FROM orders ORDER BY id;
DELETE FROM accounts WHERE id=1;
SELECT COUNT(*) FROM orders;
DROP TABLE orders,accounts;`,
);
assert.notEqual(exercise, fixture);
const docker = (args, input) =>
  execFileSync("docker", args, {
    input,
    encoding: "utf8",
    stdio: ["pipe", "pipe", "pipe"],
    timeout: 90000,
  }).trim();
const servers = {};
for (const tag of ["9.7", "26.7", "26.10"]) {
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
    "mysql:" + tag,
  ]);
  try {
    const cli = (input, force = false) =>
      docker(
        [
          "exec",
          "-i",
          id,
          "mysql",
          "-uroot",
          force ? "-NBrf" : "-NBr",
          "ddl_test",
        ],
        input,
      );
    docker([
      "exec",
      id,
      "sh",
      "-c",
      'for i in $(seq 1 70); do if [ "$(cat /proc/1/comm)" = mysqld ] && mysql -uroot ddl_test -e "SELECT 1" >/dev/null 2>&1; then exit 0; fi; sleep 1; done; exit 1',
    ]);
    const version = cli("SELECT VERSION();");
    assert.ok(version.startsWith(tag + "."));
    const updateVersion = cli("SELECT VERSION_WITH_UPDATE();", true) || null;
    console.log(version, updateVersion);
    cli(fixture);
    const rows = cli(exercise);
    const { parent, cases } = constraintCases(false, tag);
    const names = cli(
      [parent, ...cases.map((c) => c.sql), "SHOW TABLES;"].join("\n"),
      true,
    ).split("\n");
    assert.ok(names.includes("parent"));
    servers[tag] = {
      version,
      updateVersion,
      rows,
      accepted: cases
        .filter((c) => names.includes(c.table))
        .map((c) => c.table),
      count: cases.length,
    };
    assert.deepEqual(
      servers[tag].accepted,
      cases.filter((c) => c.accept).map((c) => c.table),
    );
    console.log(version, cases.length, "constraint cases verified");
  } finally {
    docker(["rm", "-f", id]);
  }
}
writeFileSync(
  "reference.json",
  JSON.stringify({ fixture, exercise, servers }, null, 2) + "\n",
);
