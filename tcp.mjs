import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { randomBytes } from "node:crypto";
import { fileURLToPath } from "node:url";
import { resolve } from "node:path";
import { readFile } from "node:fs/promises";
import { existsSync } from "node:fs";

function executable(path) {
  if (path) return resolve(path);
  const name = process.platform === "win32" ? "mylite-wire.exe" : "mylite-wire";
  const platform = fileURLToPath(
    new URL(
      `./bin/${process.platform}-${process.arch}/${name}`,
      import.meta.url,
    ),
  );
  if (existsSync(platform)) return platform;
  if (process.platform === "linux" && process.arch === "x64")
    return fileURLToPath(new URL("./bin/mylite-wire", import.meta.url));
  throw new Error(
    "Build wire/Cargo.toml for your platform and pass executable",
  );
}
// Only the parent launching these processes can introduce a peer. Secrets
// stay outside the public connection options and the SQL protocol.
const standalone = new Map();
async function syncPeers() {
  await Promise.all(
    [...standalone.keys()].map((owner) =>
      owner
        .control(
          0,
          "peers",
          [...standalone]
            .filter(([other]) => owner !== other)
            .map(([, p]) => p),
        )
        .catch((e) => {
          if (!owner.closed) throw e;
        }),
    ),
  );
}
export class MyLiteDBServer {
  #conn;
  #online = true;
  get online() {
    return this.#online;
  }
  static async start(options = {}) {
    return (await launch(options, 0))[0];
  }
  constructor(owner, index, connectionOptions) {
    this.owner = owner;
    this.index = index;
    this.connectionOptions = Object.freeze(connectionOptions);
  }
  getContainerName() {
    return this.owner.aliases?.[this.index] ?? "mysql-" + this.port;
  }
  pause() {
    return this.partition();
  }
  resume() {
    return this.heal();
  }
  getHost() {
    return this.connectionOptions.host;
  }
  getPort() {
    return this.port;
  }
  getMappedPort(port) {
    if (port !== 3306) throw RangeError("Expected MySQL port 3306");
    return this.port;
  }
  getDatabase() {
    return this.connectionOptions.database;
  }
  getUsername() {
    return this.connectionOptions.user;
  }
  getPassword() {
    return this.connectionOptions.password;
  }
  getConnectionUri() {
    const { user, password, host, port, database } = this.connectionOptions;
    return (
      "mysql://" +
      encodeURIComponent(user) +
      ":" +
      encodeURIComponent(password) +
      "@" +
      host +
      ":" +
      port +
      "/" +
      encodeURIComponent(database)
    );
  }
  get pid() {
    return this.owner.pid;
  }
  get port() {
    return this.connectionOptions.port;
  }
  async connect(options = {}) {
    if (this.owner.closed) throw Error("Server stopped");
    if (!this.#online) throw Error("Node offline");
    const { default: mysql } = await import("mysql2/promise");
    return mysql.createConnection({ ...this.connectionOptions, ...options });
  }
  async createPool(options = {}) {
    const { default: mysql } = await import("mysql2/promise");
    if (this.owner.closed || !this.#online) throw Error("Node offline");
    const pool = mysql.createPool({ ...this.connectionOptions, ...options });
    this.owner.pools.set(pool, this.index);
    return pool;
  }
  async query(sql, params = []) {
    if (this.owner.closed) throw Error("Server stopped");
    const conn = await (this.#conn ??= this.connect().catch((e) => {
      this.#conn = undefined;
      throw e;
    }));
    try {
      return (await conn.query(sql, params))[0];
    } catch (e) {
      if (e.fatal || conn.connection?._closing) this.#conn = undefined;
      throw e;
    }
  }
  async crash() {
    await this.owner.control(this.index, "crash");
    this.#online = false;
    await this.owner.closePools(this.index);
    this.#conn = undefined;
  }
  async clearConnections() {
    this.#conn = undefined;
    this.#online = true;
    await this.owner.closePools(this.index);
  }
  async restart() {
    await this.owner.control(this.index, "restart");
    await this.clearConnections();
  }
  async partition() {
    await this.owner.control(this.index, "isolate");
  }
  async heal() {
    await this.owner.control(this.index, "heal");
  }
  async setReplicationLag(ms) {
    if (!Number.isInteger(ms) || ms < 0 || ms > 86400000)
      throw RangeError("Invalid replication delay");
    await this.owner.control(this.index, "delay", ms);
  }
  async startReplication() {
    await this.query("START REPLICA");
  }
  async stopReplication() {
    await this.query("STOP REPLICA");
  }
  stop() {
    return this.owner.stop();
  }
}
export async function launch(options, replicas) {
  const {
    version = "8.4",
    port = 0,
    database = "ddl_test",
    user = "root",
    password = randomBytes(24).toString("hex"),
    coPrimary = false,
  } = options;
  if (!["8.4", "9.7", "26.7", "26.10"].includes(version))
    throw Error("Unsupported MySQL version");
  if (
    !Number.isInteger(port) ||
    port < 0 ||
    port > 65535 ||
    !Number.isInteger(replicas) ||
    replicas < 0 ||
    replicas > 32 ||
    (coPrimary && replicas === 0)
  )
    throw RangeError("Invalid port or replica count");
  if (
    [user, password, database].some(
      (v) => typeof v !== "string" || !v || v.includes("\0"),
    )
  )
    throw Error("Expected nonempty user, password and database");
  if (options.initSql !== undefined && options.initFile !== undefined)
    throw Error("Choose initSql or initFile");
  const initSql =
    options.initFile === undefined
      ? options.initSql
      : await readFile(options.initFile, "utf8");
  if (initSql !== undefined && typeof initSql !== "string")
    throw TypeError("Expected SQL text");
  const {
    aliases = !replicas && options.name !== undefined
      ? [options.name]
      : undefined,
    autoConfigure = true,
  } = options;
  if (
    aliases !== undefined &&
    (!Array.isArray(aliases) ||
      aliases.length !== replicas + 1 ||
      aliases.some(
        (a) =>
          typeof a !== "string" ||
          !/^[a-z][a-z0-9_.-]{0,62}$/i.test(a) ||
          a.toLowerCase() === "localhost",
      ) ||
      new Set(aliases.map((a) => a.toLowerCase())).size !== aliases.length)
  )
    throw TypeError("Provide a unique hostname for every node");
  const settingsFile =
    options.settingsFile === undefined
      ? undefined
      : resolve(options.settingsFile);
  if (settingsFile && replicas)
    throw Error("settingsFile requires a standalone server");
  const child = spawn(executable(options.executable), ["--tcp"], {
    stdio: ["pipe", "pipe", "inherit"],
  });
  const lines = createInterface({ input: child.stdout })[
    Symbol.asyncIterator
  ]();
  const exit = once(child, "close").catch((e) => {
    throw e;
  });
  const owner = {
    closed: false,
    aliases: aliases ? Object.freeze([...aliases]) : undefined,
    pools: new Map(),
    async closePools(index) {
      const pending = [];
      for (const [pool, node] of this.pools) {
        if (index !== undefined && index !== node) continue;
        this.pools.delete(pool);
        pending.push(pool.end());
      }
      await Promise.allSettled(pending);
    },
    pid: child.pid,
    async stop() {
      if (!this.closed) {
        this.closed = true;
        child.stdin.end();
        await this.closePools();
      }
      await exit;
    },
  };
  child.stdin.on("error", () => child.kill());
  child.on("close", () => {
    owner.closed = true;
    if (standalone.delete(owner)) void syncPeers().catch(() => {});
    void owner.closePools();
  });
  const next = async () => {
    const result = await Promise.race([
      lines.next(),
      exit.then(() => ({ done: true })),
    ]);
    if (result.done) throw Error("Server exited");
    return JSON.parse(result.value);
  };
  let queue = Promise.resolve();
  owner.control = (id, action, value) => {
    const task = queue.then(async () => {
      if (owner.closed) throw Error("Server stopped");
      child.stdin.write(JSON.stringify({ id, action, value }) + "\n");
      const { error } = await next();
      if (error) throw Error(error);
    });
    queue = task.catch(() => {});
    return task;
  };
  try {
    const peerKey =
      replicas === 0 ? randomBytes(32).toString("hex") : undefined;
    child.stdin.write(
      JSON.stringify({
        settingsFile,
        peerKey,
        version,
        port,
        database,
        user,
        password,
        replicas,
        coPrimary,
        aliases,
        autoConfigure,
        initSql,
      }) + "\n",
    );
    const { ports, error, link } = await next();
    if (error) throw Error(error);
    if (link) {
      const name = aliases?.[0] ?? "mysql-" + ports[0];
      if (
        [...standalone.values()].some(
          (p) => p.name.toLowerCase() === name.toLowerCase(),
        )
      )
        throw Error("Duplicate standalone hostname");
      standalone.set(owner, { port: ports[0], name, key: peerKey, link });
      await syncPeers();
    }
    return ports.map(
      (port, index) =>
        new MyLiteDBServer(owner, index, {
          host: "127.0.0.1",
          port,
          user,
          password,
          database,
        }),
    );
  } catch (e) {
    child.kill();
    await exit.catch(() => {});
    throw e;
  }
}
