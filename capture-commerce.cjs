// Record the actual two MySQL batches used by the upstream commerce test.
const cp = require("node:child_process");
const original = cp.execFileSync;
const fs = require("node:fs");
const batches = [];
cp.execFileSync = function (command, args, options) {
  const result = original.apply(this, arguments);
  if (command === "docker" && options?.input?.startsWith("CREATE DATABASE ")) {
    const input = options.input;
    const prefix = /^CREATE DATABASE (\w+); USE \1;/.exec(input);
    if (!prefix) throw new Error("Unexpected commerce setup");
    const sql = input
      .slice(prefix[0].length)
      .replace("table_schema='" + prefix[1] + "'", "table_schema='ddl_test'");
    batches.push({ sql, output: result.trim() });
    fs.writeFileSync(
      process.env.MYLITE_CAPTURE,
      JSON.stringify(batches) + "\n",
    );
  }
  return result;
};
require("node:module").syncBuiltinESMExports();
