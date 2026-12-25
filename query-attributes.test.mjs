import { test } from "node:test";
import assert from "node:assert/strict";
import { withServer } from "./testing.mjs";

const executable = process.env.MYLITEDB_TEST_BINARY;
const CLIENT_QUERY_ATTRIBUTES = 0x08000000;

function negotiatedQueryAttributes(connection) {
  const wire = connection.connection;
  return (wire.config.clientFlags & (wire.serverCapabilityFlags || 0)) &
    CLIENT_QUERY_ATTRIBUTES;
}

test("query and prepared execution decode negotiated query attributes", () =>
  withServer(async (server) => {
    const connection = await server.connect();
    try {
      assert.equal(negotiatedQueryAttributes(connection), CLIENT_QUERY_ATTRIBUTES);
      const attributes = {
        request_id: "trace;segment",
        retry_count: 3,
        enabled: true,
        optional_value: null,
      };
      const [queryRows] = await connection.query({
        sql: "SELECT 'query;value' AS value",
        attributes,
      });
      assert.equal(queryRows[0].value, "query;value");

      const [executeRows] = await connection.execute({
        sql: "SELECT ? AS value",
        values: [27],
        attributes,
      });
      assert.equal(executeRows[0].value, 27);

      // mysql2 reuses the cached prepared statement for each call. The
      // attribute map changes from two entries to none and then one.
      const sql = "SELECT ? AS value";
      const [first] = await connection.execute({
        sql,
        values: [31],
        attributes: { first: "a;b", second: 2 },
      });
      const [second] = await connection.execute({ sql, values: [32] });
      const [third] = await connection.execute({
        sql,
        values: [33],
        attributes: { final: "c;d" },
      });
      assert.equal(first[0].value, 31);
      assert.equal(second[0].value, 32);
      assert.equal(third[0].value, 33);
    } finally {
      await connection.end();
    }
  }, { executable }),
);

test("query attributes do not confuse multi statement boundaries or semicolons", () =>
  withServer(async (server) => {
    const connection = await server.connect({ multipleStatements: true });
    try {
      assert.equal(negotiatedQueryAttributes(connection), CLIENT_QUERY_ATTRIBUTES);
      const [results] = await connection.query({
        sql: "SELECT 'left;inside' AS value; SELECT 2 AS value",
        attributes: { note: "attribute;inside", count: 2 },
      });
      assert.deepEqual(results, [[{ value: "left;inside" }], [{ value: 2 }]]);
    } finally {
      await connection.end();
    }
  }, { executable }),
);

test("query attributes are omitted when CLIENT_QUERY_ATTRIBUTES is disabled", () =>
  withServer(async (server) => {
    const connection = await server.connect({
      flags: ["-CLIENT_QUERY_ATTRIBUTES"],
    });
    try {
      assert.equal(negotiatedQueryAttributes(connection), 0);
      const [rows] = await connection.query({
        sql: "SELECT 'disabled;attribute' AS value",
        attributes: { note: "ignored;metadata" },
      });
      assert.equal(rows[0].value, "disabled;attribute");
    } finally {
      await connection.end();
    }
  }, { executable }),
);
