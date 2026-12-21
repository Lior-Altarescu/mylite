import { catalogQuery } from "./sql-ddl-kit.mjs";
import { MyLiteDB } from "./index.mjs";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import assert from "node:assert/strict";
const ref = JSON.parse(
  readFileSync(new URL("./reference.json", import.meta.url)),
);
const { constraintCases } = await import(
  pathToFileURL(
    resolve(process.argv[2], "packages/core/test/constraint-cases.js"),
  )
);
for (const [version, oracle] of Object.entries(ref.servers)) {
  const db = new MyLiteDB({ version });
  assert.equal(db.query("SELECT VERSION() AS v").rows[0].v, oracle.version);
  if (oracle.updateVersion === null)
    assert.throws(() => db.query("SELECT VERSION_WITH_UPDATE()"));
  else
    assert.equal(
      db.query("SELECT VERSION_WITH_UPDATE() AS v").rows[0].v,
      oracle.version + ".0", // Standalone binaries differ from the archived image build.
    );
  db.exec(ref.fixture);
  const rows = db
    .exec(ref.exercise, { rowMode: "array" })
    .flatMap((s) => s.rows ?? [])
    .map((r) => r.map((x) => x ?? "NULL").join("\t"))
    .join("\n");
  assert.equal(rows, oracle.rows);
  const { parent, cases } = constraintCases(false, version);
  assert.equal(cases.length, oracle.count);
  db.exec(parent);
  const gaps = [];
  let syntaxRejects = 0;
  for (const { table, sql } of cases) {
    const expected = oracle.accepted.includes(table);
    let error;
    try {
      db.exec(sql);
    } catch (e) {
      if (!e.isSqlError) throw e;
      error = e.message;
    }
    if (error?.includes("parser error") || error?.includes("unsupported"))
      syntaxRejects++;
    if (expected === Boolean(error))
      gaps.push({
        table,
        expected: expected ? "accept" : "reject",
        sql: sql.slice(0, 125),
        error,
      });
  }
  console.log(
    oracle.version,
    cases.length - gaps.length,
    "/",
    cases.length,
    "constraint outcomes matched",
  );
  if (version === "9.7")
    for (const g of gaps)
      console.log(g.table, g.expected, g.sql, g.error ?? "");
  assert.equal(gaps.length, 0);
  console.log(
    syntaxRejects,
    "rejections mention unsupported features or parser errors",
  );
  const tables = new Set(
    db.query("SHOW TABLES").rows.map((r) => r.Tables_in_ddl_test),
  );
  assert.deepEqual(
    cases.filter((c) => tables.has(c.table)).map((c) => c.table),
    oracle.accepted,
  );
  const { parse, generate, buildSchema } = await import(
    pathToFileURL(resolve(process.argv[2], "packages/core/dist/index.js"))
  );
  const { introspectSchema } = await import(
    pathToFileURL(resolve(process.argv[2], "packages/diff/dist/index.js"))
  );
  const config = { dialect: "mysql", version };
  const sample = new MyLiteDB({ version });
  assert.equal(
    (
      await introspectSchema(catalogQuery(sample), config, "ddl_test")
    ).sql.trim(),
    "",
  );
  sample.exec(ref.fixture.slice(0, ref.fixture.indexOf("DROP TABLE")));
  const snapshot = await introspectSchema(
    catalogQuery(sample),
    config,
    "ddl_test",
  );
  assert.equal(buildSchema(snapshot.sql, config).relationships.length, 1);
  assert.match(snapshot.sql, /details/);
  assert.doesNotMatch(snapshot.sql, /priority/);
  const restored = new MyLiteDB({ version });
  restored.exec(snapshot.sql);
  assert.equal(
    (await introspectSchema(catalogQuery(restored), config, "ddl_test")).sql,
    snapshot.sql,
  );
  restored.close();
  sample.close();
  const replay = new MyLiteDB({ version });
  replay.exec(parent);
  let replayed = 0;
  for (const { sql, table } of cases) {
    if (!oracle.accepted.includes(table)) continue;
    try {
      replay.exec(generate(parse(sql, config), config));
      replayed++;
    } catch (e) {
      console.log("replay", table, e.message);
    }
  }
  console.log(
    "Native catalog snapshot passed, generated DDL replay",
    replayed,
    "/",
    oracle.accepted.length,
  );
  assert.equal(replayed, oracle.accepted.length);
  replay.close();
  db.close();
}
