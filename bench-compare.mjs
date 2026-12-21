// Compare two checkouts on the same host. Alternate order to reduce warmup bias.
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";
const baseline = process.argv[2],
  current = fileURLToPath(new URL(".", import.meta.url));
const limit = Number(process.argv[3] ?? 1.5);
assert(
  baseline && Number.isFinite(limit) && limit > 0,
  "Usage: node bench-compare.mjs previous-checkout [maximum-ratio]",
);
const samples = [[], []];
for (let round = 0; round < 3; round++) {
  for (const index of round % 2 ? [1, 0] : [0, 1]) {
    const output = execFileSync(process.execPath, ["bench.mjs"], {
      cwd: [baseline, current][index],
      encoding: "utf8",
    });
    const rows = [
      ...output.matchAll(
        /^(\d+) rows, .*fork ([\d.]+) first insert ([\d.]+)$/gm,
      ),
    ];
    assert.deepEqual(
      rows.map((r) => r[1]),
      ["0", "1000", "100000"],
    );
    samples[index].push(rows.flatMap((r) => r.slice(2).map(Number)));
    console.log(index ? "current" : "baseline", round + 1, output.trim());
  }
}
for (let i = 0; i < 6; i++) {
  const [before, after] = samples.map(
    (runs) => runs.map((run) => run[i]).sort((a, b) => a - b)[1],
  );
  const ratio = after / before;
  console.log(
    [0, 1000, 100000][Math.floor(i / 2)],
    i % 2 ? "insert" : "fork",
    before,
    after,
    ratio.toFixed(2),
  );
  if (!(ratio <= limit)) process.exitCode = 1;
}
