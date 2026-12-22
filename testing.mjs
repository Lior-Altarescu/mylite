import { MyLiteDBServer } from "./tcp.mjs";
import { MyLiteDBCluster } from "./cluster.mjs";
async function using(type, fn, options) {
  const instance = await type.start(options);
  try {
    return await fn(instance);
  } finally {
    await instance.stop();
  }
}
export function withServer(fn, options) {
  return using(MyLiteDBServer, fn, options);
}
export function withCluster(fn, options) {
  return using(MyLiteDBCluster, fn, options);
}

// Small compatibility surface for test suites that consume MySQL container getters.
export class MyLiteDBContainer {
  #options;
  constructor(version = "8.4") {
    this.#options = { version };
  }
  withDatabase(database) {
    this.#options.database = database;
    return this;
  }
  withUsername(user) {
    this.#options.user = user;
    return this;
  }
  withPassword(password) {
    this.#options.password = password;
    return this;
  }
  withInitScript(initFile) {
    this.#options.initFile = initFile;
    return this;
  }
  withInitSql(initSql) {
    this.#options.initSql = initSql;
    return this;
  }
  start(options = {}) {
    return MyLiteDBServer.start({ ...this.#options, ...options });
  }
}

// The slots are stable even when the writable role moves to another node.
export class MyLiteDBClusterTestkit {
  static async start(options = {}) {
    const coPrimary = options.coPrimary ?? true;
    const replicas = options.replicas ?? (coPrimary ? 2 : 1);
    if (coPrimary && replicas < 2)
      throw RangeError("A co-primary and a replica require two slots");
    const cluster = await MyLiteDBCluster.start({
      ...options,
      replicas,
      coPrimary,
    });
    return new MyLiteDBClusterTestkit(cluster, coPrimary);
  }
  constructor(cluster, dual) {
    this.cluster = cluster;
    this.masterTestkit = cluster.nodes[0];
    this.coMasterTestkit = dual ? cluster.nodes[1] : undefined;
    this.replicaTestkit = cluster.nodes[dual ? 2 : 1];
  }
  get slaveTestkit() {
    return this.replicaTestkit;
  }
  reset() {
    return this.cluster.reset();
  }
  resetReplications() {
    return this.cluster.resetReplications();
  }
  stop() {
    return this.cluster.stop();
  }
}
export function withClusterTestkit(fn, options) {
  return using(MyLiteDBClusterTestkit, fn, options);
}
