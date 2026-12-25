import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";
import { withServer } from "mylitedb/testing";

export async function jdbcComparison(version, port, password) {
  const jar = process.env.MYLITEDB_JDBC_JAR;
  const source = fileURLToPath(new URL("./JdbcProbe.java", import.meta.url));
  async function probe(port, password) {
    const {stdout} = await promisify(execFile)("java", ["-cp", jar, source, String(port)], {
      env: {...process.env, JDBC_PASSWORD:password}, timeout:30000,
    });
    return stdout.trim().split("\n");
  }
  const expected = await probe(port, password);
  await withServer(async server => {
    const actual = await probe(server.getPort(), server.getPassword());
    assert.deepEqual(actual, expected);
  }, {version, database:"jdbc_test", executable:process.env.MYLITEDB_TEST_BINARY});
  console.log(version, "Connector/J matched", expected.length, "observations");
}
