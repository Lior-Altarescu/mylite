// Offline suite uses the checked-in server observations. Pass a built
// sql-ddl-kit directory to add its constraint generator and introspection tests.
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { resolve } from "node:path";
const dir = fileURLToPath(new URL(".", import.meta.url));
const run = (file, ...args) =>
  execFileSync(process.execPath, [file, ...args], {
    cwd: dir,
    stdio: "inherit",
  });
for (const file of [
  "test.mjs",
  "binary-embedded.test.mjs",
  "exports.test.mjs",
  "file.test.mjs",
  "relational.test.mjs",
  "transactions.test.mjs",
  "kit.test.mjs",
  "ddl.test.mjs",
  "ddl-migrations.test.mjs",
  "table-changes.test.mjs",
  "partitions.test.mjs",
  "advanced.test.mjs",
  "strict.test.mjs",
  "commerce.test.mjs",
])
  run(file);
if (process.argv[2]) run("compatibility.mjs", resolve(process.argv[2]));
