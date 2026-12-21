import { MyLiteDB } from "./index.mjs";

// Matches the test client's mysql -NBr output for supported MyLiteDB statements.
export async function connect(_id, image = "mysql:9.7") {
  if (!image.startsWith("mysql:")) throw new Error("Expected a MySQL fixture");
  const db = new MyLiteDB({ version: image.split(":")[1] });
  let closed = false;
  return {
    async sql(input) {
      if (closed) throw new Error("Client closed");
      try {
        return db
          .exec(input, { rowMode: "array" })
          .flatMap((set) => set.rows ?? [])
          .map((row) => row.map((cell) => cell ?? "NULL").join("\t"))
          .join("\n")
          .trim();
      } catch (err) {
        if (!err.isSqlError) throw err;
        throw Object.assign(err, { stderr: err.message });
      } finally {
        db.reset();
      }
    },
    async close() {
      if (!closed) db.close();
      closed = true;
    },
  };
}

// sql-ddl-kit-diff asks for a schema inventory using views, triggers and a
// correlated subquery. MyLiteDB exposes permanent tables only. Translate that
// inventory request here, leaving ordinary SELECT and SHOW to the engine.
export function catalogQuery(db) {
  const version = db
    .query("SELECT VERSION() AS v")
    .rows[0].v.split(".")
    .slice(0, 2)
    .join(".");
  return async (sql) => {
    const normalized = sql.trim().replace(/\s+/g, " ");
    if (
      /^SELECT SUBSTRING_INDEX\(VERSION\(\)/i.test(normalized) &&
      /FROM information_schema\.SCHEMATA s LEFT JOIN information_schema\.TABLES t/i.test(
        normalized,
      )
    ) {
      const match = normalized.match(
        /WHERE BINARY s\.SCHEMA_NAME=UNHEX\('([a-f0-9]+)'\) ORDER BY BINARY t\.TABLE_NAME$/i,
      );
      if (!match || match[1].length % 2)
        throw new Error("Unsupported schema inventory query");
      const schema = new TextDecoder().decode(
        Uint8Array.from(match[1].match(/../g), (x) => parseInt(x, 16)),
      );
      if (schema !== "ddl_test") return [];
      const { rows } = db.query(
        "SELECT TABLE_NAME AS name, TABLE_TYPE AS kind FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? ORDER BY name",
        [schema],
      );
      return rows.length
        ? rows.map((row) => ({ version, ...row }))
        : [{ version, name: null, kind: null }];
    }
    if (!/^(SELECT|SHOW)\s/i.test(normalized))
      throw new Error("Catalog reads only");
    return db.query(sql).rows;
  };
}
