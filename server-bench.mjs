// Optional first argument points to the disposable sockets created by standalone.sh.
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import mysql from "mysql2/promise";
import { MyLiteDBServer } from "mylitedb/server";
import { MyLiteDBCluster } from "mylitedb/cluster";

const median = (a) => a.sort((a, b) => a - b)[Math.floor(a.length / 2)];
const rss = (pid) =>
  process.platform === "linux"
    ? Math.round(
        (Number(
          readFileSync("/proc/" + pid + "/status", "utf8").match(
            /VmRSS:\s+(\d+)/,
          )[1],
        ) /
          1024) *
          10,
      ) / 10
    : null;
async function workload(c) {
  const sql = "SELECT n FROM bench_items WHERE id=?";
  await c.query("CREATE TABLE bench_items(id INT PRIMARY KEY,n INT)");
  for (let start = 0; start < 1000; start += 100) {
    await c.query(
      "INSERT INTO bench_items VALUES " +
        Array.from(
          { length: 100 },
          (_, i) => `(${start + i},${2 * (start + i)})`,
        ).join(","),
    );
  }
  const batches = [];
  for (let i = 0; i < 6; i++) {
    const begin = performance.now();
    for (let j = 0; j < 300; j++) {
      const id = (j * 173) % 1000;
      const [rows] = await c.execute(sql, [id]);
      assert.equal(rows[0].n, id * 2);
    }
    if (i) batches.push(Math.round(300000 / (performance.now() - begin)));
  }
  return median(batches);
}
for (const release of ["8.4.10", "9.7.4", "26.7.0", "26.10.0"]) {
  const version = release.slice(0, release.lastIndexOf("."));
  const start = [],
    pair = [];
  const out = { version };
  for (let i = 0; i < 5; i++) {
    let t = performance.now();
    const s = await MyLiteDBServer.start({ version });
    try {
      const c = await s.connect();
      try {
        await c.query("SELECT 1");
        start.push(performance.now() - t);
        if (i === 4) {
          out.tcpReadsPerSecond = await workload(c);
          out.serverMiB = rss(s.pid);
          const pool = await s.createPool({ connectionLimit: 4 });
          const batches = [];
          for (let batch = 0; batch < 6; batch++) {
            const begin = performance.now();
            await Promise.all(
              Array.from({ length: 4 }, async (_, worker) => {
                for (let j = 0; j < 75; j++) {
                  const id = ((worker * 75 + j) * 173) % 1000;
                  const [rows] = await pool.execute(
                    "SELECT n FROM bench_items WHERE id=?",
                    [id],
                  );
                  assert.equal(rows[0].n, id * 2);
                }
              }),
            );
            if (batch)
              batches.push(Math.round(300000 / (performance.now() - begin)));
          }
          out.poolReadsPerSecond = median(batches);
          await pool.end();
        }
      } finally {
        await c.end();
      }
    } finally {
      await s.stop();
    }
    t = performance.now();
    const cluster = await MyLiteDBCluster.start({ version, replicas: 1 });
    try {
      await Promise.all(cluster.nodes.map((n) => n.query("SELECT 1")));
      pair.push(performance.now() - t);
    } finally {
      await cluster.stop();
    }
  }
  out.serverMs = +median(start).toFixed(2);
  out.pairMs = +median(pair).toFixed(2);
  if (process.platform === "linux") {
    const tmp = await mkdtemp(resolve(tmpdir(), "mylitedb-bench-"));
    const child = spawn(
      resolve("bin/mylite-wire"),
      [resolve(tmp, "private"), version],
      { stdio: ["ignore", "pipe", "inherit"] },
    );
    const exit = once(child, "exit");
    try {
      const socketPath = await Promise.race([
        once(child.stdout, "data").then(([chunk]) => chunk.toString().trim()),
        exit.then(() => {
          throw Error("Wire server exited");
        }),
      ]);
      const c = await mysql.createConnection({ socketPath, user: "root" });
      try {
        out.unixReadsPerSecond = await workload(c);
      } finally {
        await c.end();
      }
    } finally {
      child.kill();
      await exit;
      await rm(tmp, { recursive: true, force: true });
    }
  }
  if (process.argv[2]) {
    const dir = resolve(process.argv[2]);
    const c = await mysql.createConnection({
      socketPath: resolve(dir, release + ".s"),
      user: "root",
    });
    const schema = "bench_" + process.pid;
    try {
      await c.query("CREATE DATABASE " + schema);
      try {
        await c.query("USE " + schema);
        out.mysqlSocketReadsPerSecond = await workload(c);
        out.mysqlMiB = rss(
          Number(readFileSync(resolve(dir, release + ".pid"), "utf8")),
        );
      } finally {
        await c.query("DROP DATABASE " + schema);
      }
    } finally {
      await c.end();
    }
  }
  console.log(JSON.stringify(out));
}
