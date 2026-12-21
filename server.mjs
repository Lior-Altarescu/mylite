// Explicit Node-only backend for tests requiring actual server semantics.
// No implicit fallback from MyLiteDB. Each call owns one isolated server.
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { mkdtemp, mkdir, chmod, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
const exec = promisify(execFile);
const docker = async (args) =>
  (await exec("docker", args, { timeout: 90000 })).stdout.trim();
export async function openServer({ version = "26.10", driver } = {}) {
  if (!["9.7", "26.7", "26.10"].includes(version))
    throw new Error("Unknown MySQL profile");
  const mysql = driver ?? (await import("mysql2/promise"));
  const root = await mkdtemp(join(tmpdir(), "mylite-"));
  const dir = join(root, "socket");
  const connections = new Set();
  let id,
    closed = false;
  async function close() {
    if (closed) return;
    closed = true;
    for (const db of connections) db.destroy();
    if (id) await docker(["rm", "-f", id]);
    await rm(root, { recursive: true, force: true });
  }
  async function session() {
    if (closed) throw new Error("Server closed");
    const db = await mysql.createConnection({
      socketPath: join(dir, "mysql.sock"),
      user: "root",
      database: "ddl_test",
      charset: "utf8mb4",
      supportBigNumbers: true,
      flags: "-LOCAL_FILES",
      multipleStatements: true,
    });
    if (closed) {
      db.destroy();
      throw new Error("Server closed");
    }
    connections.add(db);
    db.once("end", () => connections.delete(db));
    return db;
  }
  try {
    // Only the socket subdirectory is shared with mysqld. The host parent is private.
    await mkdir(dir);
    await chmod(dir, 0o777);
    id = await docker([
      "run",
      "--pull=never",
      "-d",
      "--rm",
      "--network",
      "none",
      "--tmpfs",
      "/var/lib/mysql",
      "--mount",
      "type=bind,src=" + dir + ",dst=/kit",
      "-e",
      "MYSQL_ALLOW_EMPTY_PASSWORD=yes",
      "-e",
      "MYSQL_DATABASE=ddl_test",
      "mysql:" + version,
      "--socket=/kit/mysql.sock",
      "--skip-networking",
    ]);
    const deadline = Date.now() + 75000;
    for (;;) {
      try {
        await docker([
          "exec",
          id,
          "sh",
          "-c",
          '[ "$(cat /proc/1/comm)" = mysqld ] && mysql -uroot --socket=/kit/mysql.sock ddl_test -e "SELECT 1"',
        ]);
        break;
      } catch (e) {
        if (Date.now() > deadline) throw e;
        await delay(500);
      }
    }
    const db = await session();
    const [[{ server_version: release }]] = await db.query(
      "SELECT VERSION() AS server_version",
    );
    if (!release.startsWith(version + "."))
      throw new Error("Unexpected MySQL version " + release);
    return {
      release,
      version,
      session,
      connection: db,
      async query(sql, params) {
        const [r, fields] =
          params === undefined
            ? await db.query(sql)
            : await db.execute(sql, params);
        return Array.isArray(r) ? { rows: r, fields } : r;
      },
      async exec(script) {
        return (await db.query(script))[0];
      },
      close,
      [Symbol.asyncDispose]: close,
    };
  } catch (e) {
    await close();
    throw e;
  }
}
