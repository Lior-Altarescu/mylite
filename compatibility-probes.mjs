// Repeatable C1/C2 probes. Run with `node compatibility-probes.mjs`.
// MYSQL_REFERENCE_URL optionally points at an already available MySQL 8.x
// administrative account. MYSQL_LEGACY_URL can override the local endpoint.
import { createRequire } from "node:module";
import { randomBytes } from "node:crypto";
import mysql2 from "mysql2/promise";
import { MyLiteDBServer } from "./tcp.mjs";

const require = createRequire(import.meta.url);
const token = randomBytes(6).toString("hex");
const table = `ro_probe_${token}`;
const user = `ro_probe_${token}`;
const password = randomBytes(18).toString("hex");

async function readOnlyProbe(label, admin, userConnect, database) {
  const qualified = `\`${database.replaceAll("`", "``")}\`.\`${table}\``;
  const [[{ version }]] = await admin.query("SELECT VERSION() AS version");
  if (label === "mysql-reference" && !/^8\./.test(version)) {
    throw Error("Expected a disposable MySQL 8.x reference");
  }
  let createdTable = false;
  let createdUser = false;
  let changedReadOnly = false;
  let restricted;
  let readOnly;
  try {
    const oldReadOnly = Number((await admin.query("SELECT @@global.read_only AS n"))[0][0].n);
    if (oldReadOnly !== 0) throw Error("Use a writable disposable reference server");
    await admin.query(`CREATE TABLE ${qualified}(n INT)`);
    createdTable = true;
    await admin.query(`INSERT INTO ${qualified} VALUES (1)`);
    await admin.query(`CREATE USER '${user}'@'%' IDENTIFIED BY '${password}'`);
    createdUser = true;
    await admin.query(`GRANT SELECT, INSERT ON ${qualified} TO '${user}'@'%'`);
    const client = await userConnect({ user, password, database });
    try {
      try {
        await client.query(`UPDATE ${qualified} SET n=n+1`);
        restricted = { outcome: "succeeded" };
      } catch (e) {
        restricted = { outcome: "error", errno: e.errno, sqlState: e.sqlState, message: e.message };
      }
      await admin.query("SET GLOBAL read_only=ON");
      changedReadOnly = true;
      try {
        await client.query(`UPDATE ${qualified} SET n=n+1`);
        readOnly = { outcome: "succeeded" };
      } catch (e) {
        readOnly = { outcome: "error", errno: e.errno, sqlState: e.sqlState, message: e.message };
      }
    } finally {
      await client.end();
    }
    return { label, version, withoutReadOnly: restricted, withReadOnly: readOnly };
  } finally {
    if (changedReadOnly) await admin.query("SET GLOBAL read_only=OFF");
    try {
      if (createdUser) await admin.query(`DROP USER IF EXISTS '${user}'@'%'`);
    } finally {
      if (createdTable) await admin.query(`DROP TABLE IF EXISTS ${qualified}`);
    }
  }
}

async function main() {
  let server;
  let legacy;
  try {
    server = await MyLiteDBServer.start({ database: "app" });
    const admin = await server.connect();
    try {
      console.log(JSON.stringify(await readOnlyProbe(
        "mylitedb",
        admin,
        (credentials) => server.connect(credentials),
        "app",
      )));
    } finally {
      await admin.end();
    }

    if (process.env.MYSQL_REFERENCE_URL && process.argv.includes("--disposable-reference")) {
      const url = new URL(process.env.MYSQL_REFERENCE_URL);
      const endpoint = {
        host: url.hostname,
        port: Number(url.port || 3306),
        socketPath: process.env.MYSQL_REFERENCE_SOCKET,
      };
      const reference = await mysql2.createConnection({
        uri: process.env.MYSQL_REFERENCE_URL,
        ...endpoint,
      });
      try {
        const db = decodeURIComponent(url.pathname.slice(1)) || "test";
        console.log(JSON.stringify(await readOnlyProbe(
          "mysql-reference",
          reference,
          (credentials) => mysql2.createConnection({
            ...endpoint,
            ...credentials,
          }),
          db,
        )));
      } finally {
        await reference.end();
      }
    } else {
      console.log(JSON.stringify({ label: "mysql-reference", skipped: "requires --disposable-reference and MYSQL_REFERENCE_URL" }));
    }

    try {
      legacy = require("mysql");
    } catch (error) {
      if (error.code !== "MODULE_NOT_FOUND" || !error.message.startsWith("Cannot find module 'mysql'")) {
        throw error;
      }
      console.log(JSON.stringify({ label: "legacy-mysql-driver", skipped: "npm package mysql is not installed" }));
      return;
    }
    const version = require("mysql/package.json").version;
    const url = process.env.MYSQL_LEGACY_URL ?? server.getConnectionUri();
    const c = legacy.createConnection(url);
    const legacyResult = await new Promise((resolve) => {
      c.query("SELECT 1 AS n", (error, rows) => {
        c.end();
        resolve(error
          ? { label: "legacy-mysql-driver", outcome: "error", code: error.code, errno: error.errno, sqlState: error.sqlState, message: error.message }
          : { label: "legacy-mysql-driver", outcome: "connected", result: rows?.[0]?.n });
      });
    });
    console.log(JSON.stringify({ ...legacyResult, version }));
  } finally {
    if (server) await server.stop();
  }
}

main().catch((error) => {
  console.error(error?.message ?? String(error));
  process.exitCode = 1;
});
