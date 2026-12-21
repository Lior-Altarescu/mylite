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
