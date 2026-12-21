import { MyLiteDB } from "./index.mjs";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const cases = JSON.parse(
    readFileSync(new URL("./commerce-" + version + ".json", import.meta.url)),
  );
  assert.equal(cases.length, 2);
  for (const { sql, output } of cases) {
    const db = new MyLiteDB({ version });
    const actual = db
      .exec(sql, { rowMode: "array" })
      .flatMap((set) => set.rows ?? [])
      .map((row) => row.join("\t"))
      .join("\n");
    assert.equal(actual, output);
    db.close();
  }
  console.log(
    version,
    "32 decimal totals and metadata matched on original and generated commerce SQL",
  );
}
