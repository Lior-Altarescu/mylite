// Loaded only in the kit's strict-live test child process. Keep the queries
// and actual accepted names returned by the first MySQL CLI invocation.
const cp = require("node:child_process");
const original = cp.spawnSync;
const fs = require("node:fs");
let captured = false;
cp.spawnSync = function (command, args, options) {
  const result = original.apply(this, arguments);
  if (
    !captured &&
    command === "docker" &&
    options?.input?.startsWith("CREATE TABLE strict_") &&
    result.status === 0
  ) {
    const sql = options.input
      .split("\n")
      .filter((line) => line.startsWith("CREATE TABLE strict_"));
    const accepted = result.stdout.trim().split("\n");
    fs.writeFileSync(
      process.env.MYLITE_CAPTURE,
      JSON.stringify({ sql, accepted }) + "\n",
    );
    captured = true;
  }
  return result;
};
require("node:module").syncBuiltinESMExports();
