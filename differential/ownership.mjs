import {threadCases} from "./threads.mjs";
// All targets are disposable sessions created by this test on a private server.
async function observe(admin, connect) {
  const sessions = [];
  try {
    for (const name of ["kill_app", "kill_ops"]) {
      await admin.query(`CREATE USER '${name}'@'localhost'`);
      await admin.query(`GRANT SELECT ON ddl_test.* TO '${name}'@'localhost'`);
    }
    await admin.query("GRANT CONNECTION_ADMIN ON *.* TO 'kill_ops'@'localhost'");
    for (const user of ["kill_app", "kill_app", "kill_ops"]) {
      sessions.push(await connect(user, { suite_tag: "client" + sessions.length, suite_empty: "" }));
    }
    const [app, peer, ops] = sessions;
    const results = [];
    for (const [caller, target] of [
      [app, peer], [app, ops], [ops, app], [ops, admin],
    ]) {
      try {
        await caller.query(`KILL QUERY ${target.threadId}`);
        results.push("OK");
      } catch (error) {
        if (!error.errno) throw error;
        results.push([error.errno, error.sqlState]);
      }
    }
    const attrs = async (client, table) => {
      const [rows] = await client.query(
        "SELECT PROCESSLIST_ID, ATTR_NAME, ATTR_VALUE, ORDINAL_POSITION " +
        "FROM performance_schema." + table +
        " WHERE ATTR_NAME IN ('suite_tag','suite_empty') ORDER BY PROCESSLIST_ID, ORDINAL_POSITION"
      );
      return rows.map(({ PROCESSLIST_ID, ...row }) => ({
        session: sessions.findIndex(session => session.threadId === PROCESSLIST_ID), ...row,
      }));
    };
    const accountRows = await attrs(app, "session_account_connect_attrs");
    const adminRows = await attrs(admin, "session_connect_attrs");
    const threads = await threadCases(admin,app,ops);
    return { results, accountRows, adminRows, threads };
  } finally {
    await Promise.allSettled(sessions.map(client => client.end()));
  }
}

export async function ownershipCases(reference, candidate, connectReference, connectCandidate) {
  const expected = await observe(reference, connectReference);
  const actual = await observe(candidate, connectCandidate);
  if (expected.accountRows.length !== 4 || expected.adminRows.length !== 6)
    throw Error("Reference connection attributes are unavailable");
  return [
    { name: "KILL QUERY ownership and protected accounts", expected: expected.results, actual: actual.results },
    { name: "account-scoped connection attributes", expected: expected.accountRows, actual: actual.accountRows },
    { name: "all connection attributes", expected: expected.adminRows, actual: actual.adminRows },
    { name: "performance schema thread settings and status", expected: expected.threads, actual: actual.threads },
  ];
}
