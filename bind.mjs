function call(run) {
  try {
    return JSON.parse(run());
  } catch (err) {
    if (typeof err !== "string") throw err;
    const match = /^(\d{4}) ([A-Z0-9]{5}) (.*)$/s.exec(err);
    const error = Object.assign(new Error(match?.[3] ?? err), {
      isSqlError: true,
    });
    if (match)
      Object.assign(error, { errno: Number(match[1]), sqlState: match[2] });
    throw error;
  }
}
function arrays(options) {
  const mode = options?.rowMode ?? "object";
  if (mode !== "object" && mode !== "array")
    throw new TypeError("Invalid rowMode");
  return mode === "array";
}
export function bind(Database) {
  return class MyLiteDB {
    #db;
    constructor(options = {}) {
      this.#db =
        options instanceof Database
          ? options
          : Database.for_version(options.version ?? "26.10");
    }
    session() {
      return new MyLiteDB(this.#db.session());
    }
    fork() {
      return new MyLiteDB(this.#db.fork());
    }
    prepare(sql) {
      const id = call(() => String(this.#db.prepare(sql)));
      let closed = false;
      return {
        parameterCount: this.#db.parameter_count(id),
        execute: (args = [], options) =>
          call(() => this.#db.bound(id, JSON.stringify(args), arrays(options))),
        close: () => {
          if (!closed) {
            closed = true;
            call(() => {
              this.#db.release(id);
              return "null";
            });
          }
        },
      };
    }
    query(sql, args = [], options) {
      return call(() =>
        this.#db.run(sql, JSON.stringify(args), arrays(options)),
      );
    }
    exec(sql, options) {
      return call(() => this.#db.batch(sql, arrays(options)));
    }
    reset() {
      this.#db.reset();
    }
    close() {
      this.#db.free();
    }
  };
}
