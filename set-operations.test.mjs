import { test } from "node:test";
import assert from "node:assert/strict";
import { withServer } from "mylitedb/testing";

const executable = process.env.MYLITEDB_TEST_BINARY;

test("INTERSECT and EXCEPT count full rows including NULLs", () =>
  withServer(async server => {
    await server.query("CREATE TABLE lft (a INT,b INT)");
    await server.query("CREATE TABLE rgt (a INT,b INT)");
    await server.query("INSERT INTO lft VALUES (1,2),(1,2),(1,2),(1,3),(NULL,4),(NULL,4)");
    await server.query("INSERT INTO rgt VALUES (1,2),(1,2),(NULL,4),(2,1)");
    const ab = {a:1,b:2}, ac = {a:1,b:3}, nil = {a:null,b:4};
    for (const [op, expected] of [
      ["INTERSECT", [ab,nil]], ["INTERSECT ALL", [ab,ab,nil]],
      ["EXCEPT DISTINCT", [ac]], ["EXCEPT ALL", [ab,ac,nil]],
    ]) {
      assert.deepEqual(await server.query(`SELECT a,b FROM lft ${op} SELECT a,b FROM rgt ORDER BY b`), expected);
    }
    await assert.rejects(server.query("SELECT 1 EXCEPT SELECT 1,2"), {errno:1222});
  }, {executable}));
