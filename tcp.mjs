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
export class MyLiteDBServer {
  #conn;
  #online = true;
  get online() {
    return this.#online && !this.owner.closed;
  }
  static async start(options = {}) {
    return (await launch(options, 0))[0];
  }
  constructor(owner, index, connectionOptions, identity = {}) {
    this.alias = identity.alias;
    this.advertisedPort = identity.advertisedPort ?? connectionOptions.port;
    this.owner = owner;
    this.index = index;
    this.connectionOptions = Object.freeze(connectionOptions);
  }
  getHost() {
    return this.alias ?? this.connectionOptions.host;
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
    if (!this.#online) throw Object.assign(Error("Node offline"), {code:"MYLITEDB_NODE_OFFLINE"});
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
  async getBinlogCheckpoint(channel) {
    if (typeof channel !== "string" || !/^[a-zA-Z0-9_.-]{1,64}$/.test(channel))
      throw Error("Invalid checkpoint name");
    return (await this.owner.control(this.index, "readCheckpoint", {channel})).cursor;
  }
  async pullBinlog(source, cursor, options) {
    const { pullBinlog } = await import("./binlog-import.mjs");
    return pullBinlog(this, source, cursor, options);
  }
  async *followBinlog(connect, cursor, options) {
    const { followBinlog } = await import("./binlog-import.mjs");
    yield* followBinlog(this, connect, cursor, options);
  }
  async applyBinlog(bytes) {
    const { applyBinlog } = await import("./binlog-import.mjs");
    return applyBinlog(this, bytes);
  }
  async crash() {
    await this.owner.control(this.index, "crash");
    this.#online = false;
    await this.owner.closePools(this.index);
    this.#conn = undefined;
  }
  async restart() {
    await this.owner.control(this.index, "restart");
    this.#online = true;
    this.#conn = undefined;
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
// Serialize attachment and removal, including simultaneous start() calls. Each
// standalone server owns its listener and pools, while sharing a wire process.
const hosts = new Map();
let pending = Promise.resolve();
function serialize(operation) {
  const result = pending.then(operation);
  pending = result.catch(() => {});
  return result;
}

function attach(host, index, port, config) {
  host.active.add(index);
  let stopping;
  const owner = {
    get closed() { return !!stopping || host.closed; },
    pid: host.pid,
    pools: host.pools,
    closePools: host.closePools.bind(host),
    control(...args) {
      if (this.closed) throw Error("Server stopped");
      return host.control(...args);
    },
    stop() {
      return stopping ??= serialize(async () => {
        host.active.delete(index);
        if (!host.active.size) {
          if (hosts.get(host.path) === host) hosts.delete(host.path);
          await host.stop();
        } else if (!host.closed) {
          await host.control(index, "remove");
          await host.closePools(index);
        }
      });
    },
  };
  const { user, password, database } = config;
  return new MyLiteDBServer(owner, index, {
    host: "127.0.0.1", port, user, password, database,
  }, config.nodes[0]);
}

function identities(options, count) {
  const nodes = options.nodes ?? Array.from({length: count}, (_, i) => i ? {} : options);
  if (!Array.isArray(nodes) || nodes.length !== count)
    throw RangeError("Expected one identity per node");
  const seen = new Set(["localhost", "127.0.0.1"]);
  return nodes.map(({ alias, advertisedPort }) => {
    if (alias === undefined && advertisedPort === undefined) return {};
    if (typeof alias !== "string" || !/^[a-z0-9][a-z0-9_.-]{0,252}$/i.test(alias) ||
        seen.has(alias.toLowerCase()))
      throw Error("Invalid or duplicate replication alias");
    seen.add(alias.toLowerCase());
    advertisedPort ??= 3306;
    if (!Number.isInteger(advertisedPort) || advertisedPort < 1 || advertisedPort > 65535)
      throw RangeError("Invalid advertised port");
    return { alias, advertisedPort };
  });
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
    typeof password !== "string" || password.includes("\0") ||
    [user, database].some(
      (v) => typeof v !== "string" || !v || v.includes("\0"),
    )
  )
    throw Error("Expected nonempty user and database and a string password");
  if (options.initSql !== undefined && options.initFile !== undefined)
    throw Error("Choose initSql or initFile");
  const initSql =
    options.initFile === undefined
      ? options.initSql
      : await readFile(options.initFile, "utf8");
  if (initSql !== undefined && typeof initSql !== "string")
    throw TypeError("Expected SQL text");
  if (options.binlog !== undefined && typeof options.binlog !== "boolean")
    throw TypeError("Expected a boolean binlog option");
  if (options.binlogAccounts !== undefined && typeof options.binlogAccounts !== "boolean")
    throw TypeError("Expected a boolean binlogAccounts option");
  if (options.disconnectOnExpiredPassword !== undefined && typeof options.disconnectOnExpiredPassword !== "boolean")
    throw TypeError("Expected a boolean disconnectOnExpiredPassword option");
  if (options.binlogAccounts && !options.binlog)
    throw TypeError("binlogAccounts requires binlog to be enabled");
  let tls;
  if (options.tls !== undefined) {
    const { cert, key, ca, required = false } = options.tls ?? {};
    if (!cert || !key || (ca !== undefined && (typeof ca !== "string" || !ca)) || typeof required !== "boolean")
      throw TypeError("Expected TLS cert and key paths and an optional boolean required");
    tls = { cert: resolve(cert), key: resolve(key), ca: ca === undefined ? undefined : resolve(ca), required };
  }
  let clusterDir;
  if (options.clusterDir !== undefined) {
    if (!replicas || typeof options.clusterDir !== "string" || !options.clusterDir.trim())
      throw TypeError("Expected a cluster directory path and at least one replica");
    clusterDir = resolve(options.clusterDir);
  }
  let dataDir;
  if (options.dataDir !== undefined) {
    if (replicas) throw TypeError("Table storage requires a standalone server");
    if (typeof options.dataDir !== "string" || !options.dataDir.trim())
      throw TypeError("Expected a data directory path");
    dataDir = resolve(options.dataDir);
  }
  let persistedGlobalsDir;
  if (options.persistedGlobalsDir !== undefined) {
    if (replicas) throw TypeError("Persisted globals require a standalone server");
    if (typeof options.persistedGlobalsDir !== "string" || !options.persistedGlobalsDir.trim())
      throw TypeError("Expected a persisted globals directory path");
    persistedGlobalsDir = resolve(options.persistedGlobalsDir);
  }
  const path = executable(options.executable);
  const config = { version, port, database, user, password, replicas, coPrimary,
    initSql, tls, dataDir, clusterDir, persistedGlobalsDir, binlog: options.binlog, binlogAccounts: options.binlogAccounts,
    ...(options.disconnectOnExpiredPassword === undefined ? {} : { disconnectOnExpiredPassword: options.disconnectOnExpiredPassword }),
    nodes: identities(options, replicas + 1), standalone: replicas === 0 };
  if (replicas) return startHost(path, config);
  return serialize(async () => {
    const host = hosts.get(path);
    if (!host || host.closed) return startHost(path, config);
    const { index, ports, tls: enabled, persistedGlobals, tableStorage } = await host.control(0, "add", config);
    if (dataDir && !tableStorage) {
      await host.control(index, "remove");
      throw Error("Wire executable lacks table storage support");
    }
    if (persistedGlobalsDir && !persistedGlobals) {
      await host.control(index, "remove");
      throw Error("Wire executable lacks persisted globals support");
    }
    if (tls && !enabled) {
      await host.control(index, "remove");
      throw Error("Wire executable lacks TLS support");
    }
    return [attach(host, index, ports[0], config)];
  });
}

async function startHost(path, config) {
  const { user, password, database } = config;
  const child = spawn(path, ["--tcp"], {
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
      const response = await next();
      if (response.error) throw Error(response.error);
      return response;
    });
    queue = task.catch(() => {});
    return task;
  };
  try {
    child.stdin.write(JSON.stringify(config) + "\n");
    const { ports, error, standalone, tls, persistedGlobals, tableStorage, primary } = await next();
    if (error) throw Error(error);
    if (config.clusterDir) {
      if (!Number.isInteger(primary) || primary < 0 || primary >= ports.length)
        throw Error("Wire executable lacks cluster storage support");
      owner.primaryIndex = primary;
    }
    if (config.dataDir && !tableStorage)
      throw Error("Wire executable lacks table storage support");
    if (config.persistedGlobalsDir && !persistedGlobals)
      throw Error("Wire executable lacks persisted globals support");
    if (config.tls && !tls) throw Error("Wire executable lacks TLS support");
    if (standalone && config.standalone) {
      owner.path = path;
      owner.active = new Set();
      hosts.set(path, owner);
      return [attach(owner, 0, ports[0], config)];
    }
    return ports.map(
      (port, index) =>
        new MyLiteDBServer(owner, index, {
          host: "127.0.0.1",
          port,
          user,
          password,
          database,
        }, config.nodes[index]),
    );
  } catch (e) {
    child.kill();
    await exit.catch(() => {});
    throw e;
  }
}
