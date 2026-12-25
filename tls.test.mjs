import { test } from "node:test";
import assert from "node:assert/strict";
import { execFile as execFileCallback } from "node:child_process";
import { promisify } from "node:util";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { withServer } from "./testing.mjs";

const execFile = promisify(execFileCallback);
const executable = process.env.MYLITEDB_TEST_BINARY;
let opensslAvailable = true;
try {
  await execFile("openssl", ["version"], { timeout: 5000 });
} catch {
  opensslAvailable = false;
}

async function makeIdentity() {
  const directory = await mkdtemp(join(tmpdir(), "mylitedb-tls-test-"));
  const cert = join(directory, "server-cert.pem");
  const key = join(directory, "server-key.pem");
  try {
    await execFile(
      "openssl",
      [
        "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
        "-subj", "/CN=localhost",
        "-addext", "subjectAltName=DNS:localhost,IP:127.0.0.1",
        "-keyout", key, "-out", cert,
      ],
      { timeout: 30000, maxBuffer: 1024 * 1024 },
    );
    return { directory, cert, key, ca: await readFile(cert) };
  } catch (error) {
    await rm(directory, { recursive: true, force: true });
    throw error;
  }
}

async function removeIdentity(identity) {
  await rm(identity.directory, { recursive: true, force: true });
}

async function makeMutualTlsFixtures() {
  const directory = await mkdtemp(join(tmpdir(), "mylitedb-mtls-test-"));
  const ca = { key: join(directory, "ca-key.pem"), cert: join(directory, "ca-cert.pem") };
  const otherCa = { key: join(directory, "other-ca-key.pem"), cert: join(directory, "other-ca-cert.pem") };
  const files = (name) => ({
    key: join(directory, `${name}-key.pem`),
    csr: join(directory, `${name}.csr.pem`),
    cert: join(directory, `${name}-cert.pem`),
    ext: join(directory, `${name}.ext`),
  });
  const server = files("server");
  const client = files("client");
  const untrusted = files("untrusted-client");
  const makeCa = async (target, subject) => execFile("openssl", [
    "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
    "-subj", subject, "-addext", "basicConstraints=critical,CA:TRUE",
    "-keyout", target.key, "-out", target.cert,
  ], { timeout: 30000, maxBuffer: 1024 * 1024 });
  let serial = 1;
  const issue = async (target, signer, subject, extensions) => {
    await writeFile(target.ext, extensions);
    await execFile("openssl", [
      "req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", subject,
      "-keyout", target.key, "-out", target.csr,
    ], { timeout: 30000, maxBuffer: 1024 * 1024 });
    await execFile("openssl", [
      "x509", "-req", "-in", target.csr, "-CA", signer.cert,
      "-CAkey", signer.key, "-set_serial", String(serial++), "-days", "1",
      "-extfile", target.ext, "-out", target.cert,
    ], { timeout: 30000, maxBuffer: 1024 * 1024 });
  };
  try {
    await makeCa(ca, "/CN=MyLiteDB test CA");
    await makeCa(otherCa, "/CN=MyLiteDB other test CA");
    await issue(server, ca, "/CN=localhost", "subjectAltName=DNS:localhost,IP:127.0.0.1\nextendedKeyUsage=serverAuth\n");
    await issue(client, ca, "/CN=trusted-client", "extendedKeyUsage=clientAuth\n");
    await issue(untrusted, otherCa, "/CN=untrusted-client", "extendedKeyUsage=clientAuth\n");
    return {
      directory,
      caPath: ca.cert,
      ca: await readFile(ca.cert),
      serverCert: server.cert,
      serverKey: server.key,
      clientCert: await readFile(client.cert),
      clientKey: await readFile(client.key),
      untrustedCert: await readFile(untrusted.cert),
      untrustedKey: await readFile(untrusted.key),
    };
  } catch (error) {
    await rm(directory, { recursive: true, force: true });
    throw error;
  }
}

async function cipherStatus(connection) {
  const [rows] = await connection.query(
    "SHOW SESSION STATUS LIKE 'Ssl_cipher'",
  );
  return rows[0]?.Value ?? "";
}

test("optional TLS accepts plaintext and trusted encrypted sessions", {
  skip: !opensslAvailable && "openssl is unavailable",
}, async () => {
  const identity = await makeIdentity();
  try {
    await withServer(async (server) => {
      let plain;
      let encrypted;
      try {
        plain = await server.connect();
        encrypted = await server.connect({
          ssl: { ca: identity.ca, rejectUnauthorized: true },
        });
        assert.equal(await cipherStatus(plain), "");
        assert.notEqual(await cipherStatus(encrypted), "");
      } finally {
        await Promise.allSettled([plain?.end(), encrypted?.end()]);
      }
    }, { executable, tls: { cert: identity.cert, key: identity.key, required: false } });
  } finally {
    await removeIdentity(identity);
  }
});

test("required TLS rejects plaintext with 3159 and accepts a trusted client", {
  skip: !opensslAvailable && "openssl is unavailable",
}, async () => {
  const identity = await makeIdentity();
  try {
    await withServer(async (server) => {
      await assert.rejects(server.connect(), { errno: 3159 });
      const encrypted = await server.connect({
        ssl: { ca: identity.ca, rejectUnauthorized: true },
      });
      try {
        assert.notEqual(await cipherStatus(encrypted), "");
      } finally {
        await encrypted.end();
      }
    }, { executable, tls: { cert: identity.cert, key: identity.key, required: true } });
  } finally {
    await removeIdentity(identity);
  }
});

test("TLS client rejects an untrusted server certificate", {
  skip: !opensslAvailable && "openssl is unavailable",
}, async () => {
  const identity = await makeIdentity();
  const otherIdentity = await makeIdentity();
  try {
    await withServer(async (server) => {
      await assert.rejects(
        server.connect({ ssl: { ca: otherIdentity.ca, rejectUnauthorized: true } }),
        /self.signed|certificate|issuer/i,
      );
    }, { executable, tls: { cert: identity.cert, key: identity.key, required: false } });
  } finally {
    await Promise.all([removeIdentity(identity), removeIdentity(otherIdentity)]);
  }
});

test("optional client certificate validation honors REQUIRE X509 and changeUser", {
  skip: !opensslAvailable && "openssl is unavailable",
}, async () => {
  const identity = await makeMutualTlsFixtures();
  try {
    await withServer(async (server) => {
      await server.query("CREATE USER 'cert_user'@'%' REQUIRE X509");
      await server.query("GRANT SELECT ON ddl_test.* TO 'cert_user'@'%'");
      await assert.rejects(server.connect({ user: "cert_user", password: "", ssl: {ca: identity.ca, rejectUnauthorized: true} }), {errno: 1045});

      const defaultUser = await server.connect({
        ssl: { ca: identity.ca, rejectUnauthorized: true },
      });
      const certifiedUser = await server.connect({
        user: "cert_user",
        password: "",
        ssl: {
          ca: identity.ca,
          cert: identity.clientCert,
          key: identity.clientKey,
          rejectUnauthorized: true,
        },
      });
      try {
        assert.notEqual(await cipherStatus(defaultUser), "");
        assert.notEqual(await cipherStatus(certifiedUser), "");
        await assert.rejects(
          defaultUser.changeUser({ user: "cert_user", password: "" }),
          { errno: 1045 },
        );
      } finally {
        await Promise.allSettled([defaultUser.end(), certifiedUser.end()]);
      }
    }, {
      executable,
      tls: {
        cert: identity.serverCert,
        key: identity.serverKey,
        ca: identity.caPath,
      },
    });
  } finally {
    await removeIdentity(identity);
  }
});

test("TLS server rejects an untrusted client certificate", {
  skip: !opensslAvailable && "openssl is unavailable",
}, async () => {
  const identity = await makeMutualTlsFixtures();
  try {
    await withServer(async (server) => {
      await assert.rejects(server.connect({
        ssl: {
          ca: identity.ca,
          cert: identity.untrustedCert,
          key: identity.untrustedKey,
          rejectUnauthorized: true,
        },
      }));
    }, {
      executable,
      tls: {
        cert: identity.serverCert,
        key: identity.serverKey,
        ca: identity.caPath,
      },
    });
  } finally {
    await removeIdentity(identity);
  }
});

test("TLS account policies validate cipher, subject, issuer, and changeUser", {
  skip: !opensslAvailable && "openssl is unavailable",
}, async () => {
  const identity = await makeMutualTlsFixtures();
  const password = "tls-policy-pass";
  try {
    await withServer(async (server) => {
      const trusted = await server.connect({
        ssl: {
          ca: identity.ca,
          cert: identity.clientCert,
          key: identity.clientKey,
          rejectUnauthorized: true,
        },
      });
      let noCertificate;
      let cipherOnly;
      let combined;
      let resetPolicy;
      try {
        const cipher = await cipherStatus(trusted);
        assert.notEqual(cipher, "");

        await server.query(
          `CREATE USER 'tls_cipher_only'@'%' IDENTIFIED BY '${password}' REQUIRE CIPHER '${cipher}'`,
        );
        await server.query("GRANT SELECT ON ddl_test.* TO 'tls_cipher_only'@'%'");
        await assert.rejects(server.connect({
          user: "tls_cipher_only",
          password,
          ssl: { ca: identity.ca, rejectUnauthorized: true },
        }), { errno: 1045 });
        cipherOnly = await server.connect({
          user: "tls_cipher_only",
          password,
          ssl: {
            ca: identity.ca,
            cert: identity.clientCert,
            key: identity.clientKey,
            rejectUnauthorized: true,
          },
        });
        assert.equal(await cipherStatus(cipherOnly), cipher);

        const combinedPolicy = (subject, issuer, requiredCipher = cipher) =>
          `REQUIRE SUBJECT '${subject}' AND ISSUER '${issuer}' AND CIPHER '${requiredCipher}'`;
        const accounts = [
          ["tls_combined", combinedPolicy("/CN=trusted-client", "/CN=MyLiteDB test CA")],
          ["tls_bad_subject", combinedPolicy("/CN=wrong-client", "/CN=MyLiteDB test CA")],
          ["tls_bad_issuer", combinedPolicy("/CN=trusted-client", "/CN=wrong-issuer")],
          ["tls_bad_cipher", combinedPolicy("/CN=trusted-client", "/CN=MyLiteDB test CA", `mismatch-${cipher}`)],
        ];
        for (const [user, policy] of accounts) {
          await server.query(`CREATE USER '${user}'@'%' IDENTIFIED BY '${password}' ${policy}`);
          await server.query(`GRANT SELECT ON ddl_test.* TO '${user}'@'%'`);
        }

        combined = await server.connect({
          user: "tls_combined",
          password,
          ssl: {
            ca: identity.ca,
            cert: identity.clientCert,
            key: identity.clientKey,
            rejectUnauthorized: true,
          },
        });
        assert.equal(await cipherStatus(combined), cipher);
        for (const user of ["tls_bad_subject", "tls_bad_issuer", "tls_bad_cipher"]) {
          await assert.rejects(server.connect({
            user,
            password,
            ssl: {
              ca: identity.ca,
              cert: identity.clientCert,
              key: identity.clientKey,
              rejectUnauthorized: true,
            },
          }), { errno: 1045 });
        }

        noCertificate = await server.connect({
          ssl: { ca: identity.ca, rejectUnauthorized: true },
        });
        await assert.rejects(
          noCertificate.changeUser({ user: "tls_combined", password }),
          { errno: 1045 },
        );

        await server.query("ALTER USER 'tls_combined'@'%' REQUIRE NONE");
        resetPolicy = await server.connect({
          user: "tls_combined",
          password,
          ssl: { ca: identity.ca, rejectUnauthorized: true },
        });
        assert.notEqual(await cipherStatus(resetPolicy), "");
      } finally {
        await Promise.allSettled([
          trusted.end(),
          noCertificate?.end(),
          cipherOnly?.end(),
          combined?.end(),
          resetPolicy?.end(),
        ]);
      }
    }, {
      executable,
      tls: {
        cert: identity.serverCert,
        key: identity.serverKey,
        ca: identity.caPath,
      },
    });
  } finally {
    await removeIdentity(identity);
  }
});

test("account REQUIRE SSL and TLS changeUser preserve transport policy", {
  skip: !opensslAvailable && "openssl is unavailable",
}, async () => {
  const identity = await makeIdentity();
  try {
    await withServer(async (server) => {
      const user = { user: "secure_reader", password: "fixture", database: "ddl_test" };
      const ssl = { ca: identity.ca, rejectUnauthorized: true, verifyIdentity: true };
      await server.query("CREATE USER 'secure_reader'@'%' IDENTIFIED BY 'fixture' REQUIRE SSL");
      await server.query("GRANT SELECT ON ddl_test.* TO 'secure_reader'@'%'");
      const policy = "SELECT ssl_type FROM mysql.user WHERE User='secure_reader'";
      assert.deepEqual(await server.query(policy), [{ ssl_type: "ANY" }]);
      await assert.rejects(server.connect(user), { errno: 1045 });
      await assert.rejects(server.connect({ ...user, ssl, password: "wrong" }), { errno: 1045 });
      const client = await server.connect({ ssl, compress: true });
      try {
        await client.changeUser(user);
        assert.ok(await cipherStatus(client));
        assert.equal((await client.query("SELECT CURRENT_USER() AS u"))[0][0].u, "secure_reader@%");
      } finally {
        await client.end();
      }
      await server.query("ALTER USER 'secure_reader'@'%' REQUIRE NONE");
      assert.deepEqual(await server.query(policy), [{ ssl_type: "" }]);
      const plain = await server.connect(user);
      await plain.end();
    }, { executable, tls: { cert: identity.cert, key: identity.key } });
  } finally {
    await removeIdentity(identity);
  }
});
