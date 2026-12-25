import assert from "node:assert/strict";
import { X509Certificate } from "node:crypto";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import mysql from "mysql2/promise";

// run.sh initializes a private, disposable CA for this exact reference run.
export function serverTls(directory) {
  return {
    ca: join(directory, "ca.pem"),
    cert: join(directory, "server-cert.pem"),
    key: join(directory, "server-key.pem"),
  };
}

export async function transportCases(reference, candidate, server, socketPath, directory) {
  const ssl = { ca: await readFile(serverTls(directory).ca), rejectUnauthorized: true };
  const signed = {
    ...ssl,
    cert: await readFile(join(directory, "client-cert.pem")),
    key: await readFile(join(directory, "client-key.pem")),
  };
  const leaf = new X509Certificate(signed.cert);
  const account = "'policy_test'@'localhost'";
  async function collect(admin, connect) {
    await admin.query(`CREATE USER ${account} REQUIRE SSL`);
    await admin.query(`GRANT SELECT ON ddl_test.* TO ${account}`);
    async function login(options) {
      let connection;
      try {
        connection = await connect({user: "policy_test", password: "", database: "ddl_test", ssl: options});
        const [[{Value}]] = await connection.query("SHOW SESSION STATUS LIKE 'Ssl_cipher'");
        return Value;
      } catch (error) {
        if (error.errno !== 1045) throw error;
        return [error.errno, error.sqlState];
      } finally {
        await connection?.end();
      }
    }
    const cipher = await login(signed);
    if (typeof cipher !== "string" || !cipher) throw Error("Expected negotiated TLS cipher");
    const subject = mysql.escape("/" + leaf.subject);
    const issuer = mysql.escape("/" + leaf.issuer);
    const policies = [
      ["cipher", "CIPHER " + mysql.escape(cipher)],
      ["name and issuer", "SUBJECT " + subject + " AND ISSUER " + issuer],
      ["issuer mismatch", "ISSUER '/CN=wrong'"],
      ["subject mismatch", "SUBJECT '/CN=wrong'"],
      ["cipher mismatch", "CIPHER 'no_such_cipher'"],
      ["reset", "NONE"],
    ];
    const observations = {};
    for (const [label, policy] of policies) {
      await admin.query(`ALTER USER ${account} REQUIRE ${policy}`);
      const normalize = result => result === cipher ? "accepted" : result;
      observations[label] = [normalize(await login(ssl)), normalize(await login(signed))];
    }
    await admin.query(`ALTER USER ${account} REQUIRE CIPHER 'test' ISSUER '/CN=issuer' SUBJECT '/CN=client'`);
    try {
      await admin.query(`ALTER USER ${account} REQUIRE CIPHER 'a' AND CIPHER 'b'`);
      throw Error("Duplicate cipher clause succeeded");
    } catch (error) {
      if (error.errno !== 1225) throw error;
      observations.duplicate = [error.errno, error.sqlState];
    }
    [observations.metadata] = await admin.query(
      "SELECT ssl_type,ssl_cipher,x509_issuer,x509_subject FROM mysql.user WHERE User='policy_test'"
    );
    return observations;
  }
  const expected = await collect(reference, options => mysql.createConnection({socketPath, ...options}));
  const denied = [1045, "28000"];
  for (const key of ["cipher", "name and issuer"]) {
    assert.deepEqual(expected[key], [denied, "accepted"], key);
  }
  for (const key of ["issuer mismatch", "subject mismatch", "cipher mismatch"]) {
    assert.deepEqual(expected[key], [denied, denied], key);
  }
  assert.deepEqual(expected.reset, ["accepted", "accepted"]);
  const actual = await collect(candidate, options => server.connect(options));
  return Object.keys(expected).map(key => ({
    name: "TLS account " + key, expected: expected[key], actual: actual[key],
  }));
}
