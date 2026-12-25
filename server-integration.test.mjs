import { sharedBlockers } from "./differential/deadlock.mjs";
import { accountFields, passwordChangeMetadata, passwordDefaults, passwordExpiration, passwordLockSettings, passwordPolicyPrivileges, passwordReuseDefaults, passwordReusePolicy, requireCurrentPassword, userMetadata } from "./differential/expiration.mjs";
import { projectedViewPrivileges, viewColumnPrivileges, viewDefinerReads, viewDefinerWrites, writableViewPrivileges } from "./differential/column-privileges.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { MyLiteDBServer } from "mylitedb/server";
import * as helpers from "mylitedb/testing";
const executable = process.env.MYLITEDB_TEST_BINARY;
const withServer = (fn, options) =>
  helpers.withServer(fn, { executable, ...options });
const withCluster = (fn, options) =>
  helpers.withCluster(fn, { executable, ...options });
import { MyLiteDB } from "mylitedb";

test("expired login stays restricted with disconnection disabled", () =>
  withServer(async server => {
    const account = "'expired_client'@'localhost'";
    const connect = () => server.connect({ user: "expired_client", password: "", database: undefined });
    await server.query("CREATE USER " + account + " PASSWORD EXPIRE");
    for (const scope of ["GLOBAL", "PERSIST"]) {
      await assert.rejects(server.query("SET " + scope + " disconnect_on_expired_password=ON"),
        { errno: 1238, sqlState: "HY000" });
    }
    await server.query("SET PERSIST_ONLY disconnect_on_expired_password=ON");
    const client = await connect();
    try {
      await assert.rejects(client.query("SELECT 1"), { errno: 1820 });
      await client.query("SET PASSWORD = ''");
      assert.deepEqual((await client.query("SELECT 1 AS n"))[0], [{ n: 1 }]);
    } finally {
      await client.end();
    }
    await server.query("ALTER USER " + account + " PASSWORD EXPIRE");
    await server.restart();
    await assert.rejects(connect(), { errno: 1862 });
    await server.query("RESET PERSIST disconnect_on_expired_password");
    await assert.rejects(connect(), { errno: 1862 });
    await server.restart();
    const restricted = await connect();
    try {
      await assert.rejects(restricted.query("SELECT 1"), { errno: 1820 });
    } finally {
      await restricted.end();
    }
  }, { disconnectOnExpiredPassword: false }));

test("cluster nodes keep their own expired login settings across restarts", () =>
  withCluster(async ({ primary, replicas: [replica] }) => {
    const setting = "SELECT @@global.disconnect_on_expired_password AS n";
    await primary.query("SET PERSIST_ONLY disconnect_on_expired_password=ON");
    await primary.restart();
    await replica.restart();
    assert.deepEqual(await primary.query(setting), [{ n: 1 }]);
    assert.deepEqual(await replica.query(setting), [{ n: 0 }]);
  }, { disconnectOnExpiredPassword: false }));

test("native password expiration supports restricted password reset", async () => {
  await withServer(async server => {
    const admin = await server.connect();
    const connect = (user, flags) =>
      server.connect({ user, flags, password: "", database: undefined });
    try {
      await passwordExpiration(admin, connect);
    } finally {
      await admin.end();
    }
  });
});

test("native current password policy supports required and optional changes", async () => {
  await withServer(async server => {
    const admin = await server.connect();
    try {
      assert.deepEqual(
        await requireCurrentPassword(admin, user =>
          server.connect({ user, password: "", database: undefined }),
        ),
        { inherited: 0, required: "Y", optional: "N", restored: null },
      );
    } finally {
      await admin.end();
    }
  });
});

test("password reuse globals enforce inherited limits and report truncation", () =>
  withServer(async server => {
    const admin = await server.connect();
    try {
      assert.deepEqual(await passwordReuseDefaults(admin),
        ["password_history", "password_reuse_interval"].flatMap(name => [
          [name, 65536, []], [name, 4294967295, [1292]], [name, 0, [1292]],
        ]));
    } finally {
      await admin.end();
    }
  }));

test("persisted password history exposes timestamp metadata to authorized readers", () =>
  withServer(async server => {
    await server.query("SET PERSIST_ONLY password_history=2");
    await server.query("SET PERSIST_ONLY password_reuse_interval=7");
    await server.restart();
    assert.deepEqual(await server.query("SELECT @@password_history AS h, @@password_reuse_interval AS d"),
      [{ h: 2, d: 7 }]);
    await server.query("CREATE USER 'history_read'@'localhost' IDENTIFIED BY 'fixture-only'");
    const client = await server.connect({ user: "history_read", password: "fixture-only", database: undefined });
    try {
      await assert.rejects(client.query("SELECT User FROM mysql.password_history"), { errno: 1142 });
    } finally {
      await client.end();
    }
    const admin = await server.connect();
    try {
      for (const method of ["query", "execute"]) {
        const [[row], fields] = await admin[method](
          "SELECT Host, User, Password_timestamp FROM mysql.password_history WHERE User='history_read'");
        assert.equal(row.User, "history_read");
        assert.ok(row.Password_timestamp instanceof Date);
        const timestamp = fields[2];
        assert.deepEqual([timestamp.columnType, timestamp.flags, timestamp.columnLength, timestamp.decimals],
          [7, 17539, 26, 6]);
      }
    } finally {
      await admin.end();
    }
  }));

test("native password reuse history honors policy defaults", async () => {
  await withServer(async server => {
    const admin = await server.connect();
    try {
      const result = await passwordReusePolicy(admin);
      assert.equal(result.limited.Password_reuse_history, 2);
      assert.equal(result.interval.Password_reuse_time, 7);
      assert.equal(result.combined.Password_reuse_history, 3);
      assert.equal(result.maximum.Password_reuse_history, 65535);
    } finally {
      await admin.end();
    }
  });
});

test("native password lock settings appear in User_attributes JSON", async () => {
  await withServer(async server => {
    const admin = await server.connect();
    try {
      assert.deepEqual(await passwordLockSettings(admin), [
        { account_locked: "N", User_attributes: null },
        { account_locked: "N", User_attributes: { Password_locking: { failed_login_attempts: 3, password_lock_time_days: 0 } } },
        { account_locked: "N", User_attributes: { Password_locking: { failed_login_attempts: 3, password_lock_time_days: 2 } } },
        { account_locked: "N", User_attributes: { Password_locking: { failed_login_attempts: 3, password_lock_time_days: -1 } } },
        { account_locked: "Y", User_attributes: { Password_locking: { failed_login_attempts: 4, password_lock_time_days: -1 } } },
        { account_locked: "N", User_attributes: { Password_locking: { failed_login_attempts: 4, password_lock_time_days: -1 } } },
        { account_locked: "N", User_attributes: null },
      ]);
    } finally {
      await admin.end();
    }
  });
});

test("native user metadata merges and removes JSON attributes", async () => {
  await withServer(async server => {
    const admin = await server.connect();
    try {
      assert.deepEqual(await userMetadata(admin), [
        {
          user: { User_attributes: null },
          attributes: [{ USER: "metadata_test", HOST: "localhost", ATTRIBUTE: null }],
        },
        {
          user: { User_attributes: { metadata: { comment: "abc" } } },
          attributes: [{ USER: "metadata_test", HOST: "localhost", ATTRIBUTE: '{"comment": "abc"}' }],
        },
        {
          user: { User_attributes: { metadata: { x: 1, comment: "abc" } } },
          attributes: [{ USER: "metadata_test", HOST: "localhost", ATTRIBUTE: '{"x": 1, "comment": "abc"}' }],
        },
        {
          user: { User_attributes: { metadata: {} } },
          attributes: [{ USER: "metadata_test", HOST: "localhost", ATTRIBUTE: "{}" }],
        },
        {
          user: { User_attributes: { metadata: { comment: "" } } },
          attributes: [{ USER: "metadata_test", HOST: "localhost", ATTRIBUTE: '{"comment": ""}' }],
        },
        {
          user: { User_attributes: { metadata: { comment: "" }, Password_locking: { failed_login_attempts: 1, password_lock_time_days: 0 } } },
          attributes: [{ USER: "metadata_test", HOST: "localhost", ATTRIBUTE: '{"comment": ""}' }],
        },
      ]);
    } finally {
      await admin.end();
    }
  });
});

test("multi-account user changes keep passwords and self-service scope isolated", () =>
  withServer(async server => {
    const accounts = [
      "'multi_user_a'@'localhost'",
      "'multi_user_b'@'localhost'",
      "'multi_user_self'@'localhost'",
    ];
    const [passwordA, passwordB, passwordSelf] = ["multi-a-secret", "multi-b-secret", "multi-self-secret"];
    const connect = (user, password) =>
      server.connect({ user, password, database: undefined });
    const canLogin = async (user, password) => {
      const connection = await connect(user, password);
      await connection.end();
    };
    try {
      await server.query(
        "CREATE USER " + accounts[0] + " IDENTIFIED BY ?, " +
          accounts[1] + " IDENTIFIED BY ?, " +
          accounts[2] + " IDENTIFIED BY ?",
        [passwordA, passwordB, passwordSelf],
      );
      await canLogin("multi_user_a", passwordA);
      await canLogin("multi_user_b", passwordB);
      await canLogin("multi_user_self", passwordSelf);
      await assert.rejects(connect("multi_user_a", passwordB), { errno: 1045 });
      await assert.rejects(connect("multi_user_b", passwordA), { errno: 1045 });

      const self = await connect("multi_user_self", passwordSelf);
      try {
        await assert.rejects(
          self.query(
            "ALTER USER USER() IDENTIFIED BY ?, " +
              "'multi_user_b'@'localhost' IDENTIFIED BY ?",
            ["multi-self-changed", "multi-b-changed"],
          ),
        );
      } finally {
        await self.end();
      }
      await canLogin("multi_user_self", passwordSelf);
      await canLogin("multi_user_b", passwordB);
      await assert.rejects(connect("multi_user_self", "multi-self-changed"), { errno: 1045 });
      await assert.rejects(connect("multi_user_b", "multi-b-changed"), { errno: 1045 });

      await server.query("ALTER USER " + accounts[0] + ", " + accounts[1] + " ACCOUNT LOCK");
      await assert.rejects(connect("multi_user_a", passwordA), { errno: 3118 });
      await assert.rejects(connect("multi_user_b", passwordB), { errno: 3118 });
      await canLogin("multi_user_self", passwordSelf);
      await server.query("ALTER USER " + accounts[0] + ", " + accounts[1] + " ACCOUNT UNLOCK");
      await canLogin("multi_user_a", passwordA);
      await canLogin("multi_user_b", passwordB);

      await server.query("DROP USER " + accounts.join(", "));
      for (const [user, password] of [
        ["multi_user_a", passwordA],
        ["multi_user_b", passwordB],
        ["multi_user_self", passwordSelf],
      ]) {
        await assert.rejects(connect(user, password), { errno: 1045 });
      }
    } finally {
      for (const account of accounts) {
        await server.query("DROP USER IF EXISTS " + account);
      }
    }
  }));

test("RENAME USER preserves credentials, grants and default role membership", async () => {
  const { mkdtemp, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(), "mylitedb-rename-user-"));
  const options = { executable, dataDir, database: "app" };
  const oldAccount = "'rename_old'@'localhost'";
  const newAccount = "'rename_new'@'localhost'";
  const role = "'rename_role'@'localhost'";
  const password = "rename-account-secret";
  try {
    await withServer(async server => {
      await server.query("CREATE TABLE rename_data(id INT PRIMARY KEY)");
      await server.query("INSERT INTO rename_data VALUES(7)");
      await server.query("CREATE ROLE " + role);
      await server.query("GRANT SELECT ON app.rename_data TO " + role);
      await server.query("CREATE USER " + oldAccount + " IDENTIFIED BY ?", [password]);
      await server.query("GRANT " + role + " TO " + oldAccount);
      await server.query("SET DEFAULT ROLE " + role + " TO " + oldAccount);
      await server.query("RENAME USER " + oldAccount + " TO " + newAccount);
      await assert.rejects(
        server.query("RENAME USER " + role + " TO 'rename_role_new'@'localhost'"),
        { errno: 3532, sqlState: "HY000" },
      );
    }, options);
    await withServer(async server => {
      await assert.rejects(
        server.connect({ user: "rename_old", password, database: undefined }),
        { errno: 1045 },
      );
      const renamed = await server.connect({ user: "rename_new", password, database: "app" });
      try {
        assert.deepEqual((await renamed.query("SELECT * FROM rename_data"))[0], [{ id: 7 }]);
        assert.deepEqual((await renamed.query("SELECT CURRENT_ROLE() AS role"))[0], [{ role: "`rename_role`@`localhost`" }]);
      } finally {
        await renamed.end();
      }
      await server.query("DROP USER " + newAccount);
      await server.query("DROP ROLE " + role);
    }, options);
  } finally {
    await rm(dataDir, { recursive: true, force: true });
  }
});

test("UUID generation remains unique across dataDir process restarts", async () => {
  const { mkdtemp, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(), "mylitedb-uuid-restart-"));
  const options = { executable, dataDir, database: "app" };
  const read = "SELECT id,u FROM saved_ids ORDER BY id";
  try {
    const first = await withServer(async server => {
      await server.query("CREATE TABLE saved_ids (id INT PRIMARY KEY, u CHAR(36) DEFAULT (UUID()))");
      await server.query("INSERT INTO saved_ids(id) VALUES (1)");
      return server.query(read);
    }, options);
    const second = await withServer(async server => {
      assert.deepEqual(await server.query(read), first);
      await server.query("INSERT INTO saved_ids(id) VALUES (2)");
      return server.query(read);
    }, options);
    assert.equal(second.length, 2);
    assert.deepEqual(second[0], first[0]);
    for (const row of second) {
      assert.match(row.u, /^[0-9a-f]{8}-[0-9a-f]{4}-1[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
    }
    assert.notEqual(second[0].u, second[1].u);
  } finally {
    await rm(dataDir, { recursive: true, force: true });
  }
});

test("text and prepared joins retain declared column origins and nullability", () =>
  withServer(async server => {
    await server.query("CREATE TABLE origin_left(id INT PRIMARY KEY, label VARCHAR(12))");
    await server.query("CREATE TABLE origin_right(left_id INT, score SMALLINT NOT NULL)");
    await server.query("INSERT INTO origin_left VALUES(1,'one')");
    const sql = "SELECT l.id AS item, r.score AS points FROM origin_left l LEFT JOIN origin_right r ON l.id=r.left_id ORDER BY l.id";
    const c = await server.connect();
    try {
      const checkFields = fields => {
        assert.deepEqual(fields.map(f => [f.name, f.orgName, f.table, f.orgTable, f.columnType, f.flags & 1]), [
          ["item", "id", "l", "origin_left", 3, 1],
          ["points", "score", "r", "origin_right", 2, 0],
        ]);
      };
      const prepared = await c.prepare(sql);
      checkFields(prepared.statement.columns);
      for (const method of ["query", "execute"]) {
        const [rows, fields] = await c[method](sql);
        assert.deepEqual(rows, [{ item: 1, points: null }]);
        checkFields(fields);
      }
      await c.query("INSERT INTO origin_right VALUES(1,7)");
      assert.deepEqual((await c.execute(sql))[0], [{ item: 1, points: 7 }]);
    } finally {
      await c.end();
      await server.query("DROP TABLE origin_right");
      await server.query("DROP TABLE origin_left");
    }
  }));

test("mixed join expressions keep operand widths and left join nullability", () =>
  withServer(async server => {
    await server.query("CREATE TABLE expr_left(id INT PRIMARY KEY, code VARCHAR(4) NOT NULL, amount INT NOT NULL)");
    await server.query("CREATE TABLE expr_right(left_id INT, code VARCHAR(12) NOT NULL, amount BIGINT NOT NULL)");
    await server.query("INSERT INTO expr_left VALUES(1,'A',5)");
    const c = await server.connect();
    try {
      for (const populated of [false, true]) {
        if (populated) await c.query("INSERT INTO expr_right VALUES(1,'BC',7)");
        for (const join of ["LEFT JOIN", "JOIN"]) {
          const sql = `SELECT l.id, CONCAT(l.code,r.code) AS joined_code, l.amount+r.amount AS total,
            l.amount+1 AS extra FROM expr_left l ${join} expr_right r ON l.id=r.left_id`;
          for (const method of ["query", "execute"]) {
            const [rows, fields] = await c[method](sql);
            assert.deepEqual(fields.map(f => [f.name, f.columnType, f.columnLength, f.flags & 1]), [
              ["id", 3, 11, 1],
              ["joined_code", 253, 64, 0],
              ["total", 8, 21, join === "JOIN" ? 1 : 0],
              ["extra", 8, 12, 1],
            ]);
            assert.deepEqual(rows, populated ? [{ id:1, joined_code:"ABC", total:12, extra:6 }]
              : join === "JOIN" ? [] : [{ id:1, joined_code:null, total:null, extra:6 }]);
          }
        }
      }
    } finally {
      await c.end();
    }
  }));

test("derived table fields preserve origins across text and prepared limits", () =>
  withServer(async server => {
    await server.query("CREATE TABLE tab(id INT PRIMARY KEY AUTO_INCREMENT, s VARCHAR(5) NOT NULL, b BINARY(4))");
    const c = await server.connect();
    const base = "SELECT d.k AS x,d.s,d.plus,d.b FROM (SELECT id AS k,s,id+1 AS plus,b FROM tab t";
    const metadata = fields => fields.map(f => [f.name, f.orgName, f.table, f.orgTable, f.schema, f.columnType, f.flags]);
    const expectedDerived = [
      ["x", "k", "d", "t", "app", 3, 16899],
      ["s", "s", "d", "t", "app", 253, 4097],
      ["plus", "plus", "d", "", "", 8, 129],
      ["b", "b", "d", "t", "app", 254, 128],
    ];
    const expectedLimit = [
      ["x", "k", "d", "tab", "app", 3, 1],
      ["s", "s", "d", "tab", "app", 253, 4097],
      ["plus", "plus", "d", "", "", 8, 1],
      ["b", "b", "d", "tab", "app", 254, 128],
    ];
    try {
      for (const populated of [false, true]) {
        if (populated) await c.query("INSERT INTO tab(s,b) VALUES('v',X'01020304')");
        for (const [suffix, expected] of [[") d", expectedDerived], [" LIMIT 1) d", expectedLimit]]) {
          const sql = base + suffix;
          const statement = await c.prepare(sql);
          assert.deepEqual(metadata(statement.statement.columns), expected);
          for (const method of ["query", "execute"]) {
            const [rows, fields] = await c[method](sql);
            assert.deepEqual(rows, populated ? [{ x: 1, s: "v", plus: 2, b: Buffer.from([1, 2, 3, 4]) }] : []);
            assert.deepEqual(metadata(fields), expected);
          }
        }
      }
    } finally {
      await c.end();
      await server.query("DROP TABLE tab");
    }
  }, { database: "app" }));

test("left join derived fields retain nullable binary metadata", () =>
  withServer(async server => {
    await server.query("CREATE TABLE join_source(id INT PRIMARY KEY, payload BINARY(3) NOT NULL)");
    await server.query("CREATE TABLE join_keys(source_id INT, note VARCHAR(8))");
    await server.query("INSERT INTO join_source VALUES(1,X'010203')");
    const c = await server.connect();
    const sql = "SELECT d.payload AS bytes,d.note AS note FROM join_source s LEFT JOIN (SELECT source_id,payload,note FROM join_keys k JOIN join_source j ON j.id=k.source_id) d ON d.source_id=s.id";
    const meta = fields => fields.map(f => [f.name, f.orgName, f.table, f.orgTable, f.schema, f.columnType, f.flags]);
    try {
      for (const matched of [false, true]) {
        if (matched) await c.query("INSERT INTO join_keys VALUES(1,'hit')");
        for (const order of ["", " ORDER BY s.id"]) {
          for (const method of ["query", "execute"]) {
            const [rows, fields] = await c[method](sql + order);
            assert.deepEqual(rows, matched ? [{ bytes: Buffer.from([1, 2, 3]), note: "hit" }]
              : [{ bytes: null, note: null }]);
            assert.deepEqual(meta(fields), order ? [
              ["bytes", "bytes", "d", "join_source", "", 254, 4224],
              ["note", "note", "d", "join_keys", "", 253, 0],
            ] : [
              ["bytes", "payload", "d", "j", "app", 254, 4224],
              ["note", "note", "d", "k", "app", 253, 0],
            ]);
          }
        }
      }
    } finally {
      await c.end();
      await server.query("DROP TABLE join_keys");
      await server.query("DROP TABLE join_source");
    }
  }, { database: "app" }));

test("chained CTE fields preserve binary and integer metadata", () =>
  withServer(async server => {
    await server.query("CREATE TABLE cte_source(id INT, payload BINARY(3))");
    const c = await server.connect();
    const sql = "WITH first_cte AS (SELECT id,payload FROM cte_source), second_cte AS (SELECT id+1 AS next_id,payload FROM first_cte) SELECT next_id,payload FROM second_cte";
    const metadata = fields => fields.map(f => [f.name, f.columnType, f.columnLength, f.flags]);
    const expected = [["next_id", 8, 12, 128], ["payload", 254, 3, 128]];
    try {
      for (const method of ["query", "execute"]) {
        const [rows, fields] = await c[method](sql);
        assert.deepEqual(rows, []);
        assert.deepEqual(metadata(fields), expected);
      }
      const statement = await c.prepare(sql);
      assert.deepEqual(metadata(statement.statement.columns), expected);
      await c.query("INSERT INTO cte_source VALUES(4,X'010203')");
      for (const method of ["query", "execute"]) {
        const [rows, fields] = await c[method](sql);
        assert.deepEqual(rows, [{ next_id: 5, payload: Buffer.from([1, 2, 3]) }]);
        assert.deepEqual(metadata(fields), expected);
      }
    } finally {
      await c.end();
      await server.query("DROP TABLE cte_source");
    }
  }, { database: "app" }));

test("derived CONCAT and HEX retain multibyte and padded binary metadata", () =>
  withServer(async server => {
    await server.query("CREATE TABLE derived_text(label VARCHAR(4), bytes BINARY(4))");
    const c = await server.connect();
    const sql = `SELECT CONCAT(d.label,'!') AS txt, HEX(d.bytes) AS h, HEX(d.label) AS encoded,
      CHAR_LENGTH(d.label) AS chars, OCTET_LENGTH(d.label) AS octets
      FROM (SELECT label,bytes FROM derived_text) d`;
    const expected = [
      ["txt", 253, 20], ["h", 253, 32], ["encoded", 253, 128], ["chars", 8, 10], ["octets", 8, 10],
    ];
    const metadata = fields => fields.map(f => [f.name, f.columnType, f.columnLength]);
    try {
      const prepared = await c.prepare(sql);
      assert.deepEqual(metadata(prepared.statement.columns), expected);
      for (const populated of [false, true]) {
        if (populated) await c.query("INSERT INTO derived_text VALUES('é',X'41')");
        for (const method of ["query", "execute"]) {
          const [rows, fields] = await c[method](sql);
          assert.deepEqual(rows, populated
            ? [{ txt: "é!", h: "41000000", encoded: "C3A9", chars: 1, octets: 2 }] : []);
          assert.deepEqual(metadata(fields), expected);
        }
      }
    } finally {
      await c.end();
      await server.query("DROP TABLE derived_text");
    }
  }, { database: "app" }));

test("blob concatenation preserves non-UTF8 bytes and text result types", () =>
  withServer(async server => {
    await server.query("CREATE TABLE blob_concat(b BLOB, t TEXT)");
    const c = await server.connect();
    const sql = "SELECT CONCAT(b,'!') AS raw_bytes, HEX(b) AS encoded, CONCAT(t,'!') AS text_value FROM blob_concat";
    try {
      for (const populated of [false, true]) {
        if (populated) await c.query("INSERT INTO blob_concat VALUES(X'FF00','é')");
        for (const method of ["query", "execute"]) {
          const [rows, fields] = await c[method](sql);
          assert.deepEqual(fields.map(f => [f.columnType, f.columnLength, f.flags]), [
            [250, 65539, 128], [250, 2097120, 0], [250, 1048576, 0],
          ]);
          assert.deepEqual(rows, populated ? [{
            raw_bytes: Buffer.from([0xff, 0x00, 0x21]), encoded: "FF00", text_value: "é!",
          }] : []);
        }
      }
    } finally {
      await c.end();
    }
  }));

test("oversized repeat and space return NULL warnings without poisoning the session", () =>
  withServer(async server => {
    const c = await server.connect();
    try {
      for (const [method, sql, name] of [
        ["query", "SELECT REPEAT('é',33554433) AS value", "repeat"],
        ["execute", "SELECT SPACE(67108865) AS value", "space"],
      ]) {
        const [rows] = await c[method](sql);
        assert.deepEqual(rows, [{ value: null }]);
        assert.deepEqual((await c.query("SHOW WARNINGS"))[0], [{
          Level: "Warning",
          Code: 1301,
          Message: `Result of ${name}() was larger than max_allowed_packet (67108864) - truncated`,
        }]);
      }
      assert.deepEqual((await c.query("SELECT 1 AS n"))[0], [{ n: 1 }]);
      assert.deepEqual((await c.query("SHOW WARNINGS"))[0], []);
    } finally {
      await c.end();
    }
  }, { database: "app" }));

test("temporary account lock blocks correct credentials until unlock", () =>
  withServer(async server => {
    const user = "temporary_lock";
    const account = "'temporary_lock'@'localhost'";
    const password = "temporary-lock-pass";
    const replacement = "temporary-lock-replacement";
    await server.query("CREATE USER " + account + " IDENTIFIED BY ? FAILED_LOGIN_ATTEMPTS 1 PASSWORD_LOCK_TIME 2", [password]);
    await assert.rejects(
      server.connect({ user, password: "wrong-password", database: undefined }),
      { errno: 3955, sqlState: "HY000" },
    );
    await assert.rejects(
      server.connect({ user, password, database: undefined }),
      { errno: 3955, sqlState: "HY000" },
    );
    await server.query("ALTER USER " + account + " IDENTIFIED BY ?", [replacement]);
    await assert.rejects(
      server.connect({ user, password: replacement, database: undefined }),
      { errno: 3955, sqlState: "HY000" },
    );
    await server.query("ALTER USER " + account + " ACCOUNT UNLOCK");
    const client = await server.connect({ user, password: replacement, database: undefined });
    try {
      assert.deepEqual((await client.query("SELECT 1 AS n"))[0], [{ n: 1 }]);
    } finally {
      await client.end();
      await server.query("DROP USER " + account);
    }
  }));

test("dataDir preserves password lock settings across reopen", async () => {
  const { mkdtemp, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(), "mylitedb-password-lock-"));
  const options = { executable, dataDir, database: "app" };
  const account = "'lock_restart'@'localhost'";
  try {
    await withServer(async server => {
      await server.query("CREATE USER " + account);
      await server.query("ALTER USER " + account + " FAILED_LOGIN_ATTEMPTS 4 PASSWORD_LOCK_TIME UNBOUNDED");
      await server.query("ALTER USER " + account + " ACCOUNT LOCK");
    }, options);
    await withServer(async server => {
      assert.deepEqual(
        await server.query("SELECT account_locked, User_attributes FROM mysql.user WHERE User='lock_restart' AND Host='localhost'"),
        [{ account_locked: "Y", User_attributes: { Password_locking: { failed_login_attempts: 4, password_lock_time_days: -1 } } }],
      );
      await server.query("DROP USER " + account);
    }, options);
  } finally {
    await rm(dataDir, { recursive: true, force: true });
  }
});

test("dataDir preserves user comments, JSON attributes and lock metadata", async () => {
  const { mkdtemp, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(), "mylitedb-user-metadata-"));
  const options = { executable, dataDir, database: "app" };
  const account = "'metadata_restart'@'localhost'";
  try {
    await withServer(async server => {
      await server.query("CREATE USER " + account + " COMMENT 'persisted'");
      await server.query("ALTER USER " + account + " ATTRIBUTE '{\"x\":1}'");
      await server.query("ALTER USER " + account + " FAILED_LOGIN_ATTEMPTS 3");
    }, options);
    await withServer(async server => {
      assert.deepEqual(
        await server.query("SELECT User_attributes FROM mysql.user WHERE User='metadata_restart' AND Host='localhost'"),
        [{ User_attributes: { metadata: { x: 1, comment: "persisted" }, Password_locking: { failed_login_attempts: 3, password_lock_time_days: 0 } } }],
      );
      assert.deepEqual(
        await server.query("SELECT USER, HOST, ATTRIBUTE FROM information_schema.USER_ATTRIBUTES WHERE USER='metadata_restart' AND HOST='localhost'"),
        [{ USER: "metadata_restart", HOST: "localhost", ATTRIBUTE: '{"x": 1, "comment": "persisted"}' }],
      );
      await server.query("DROP USER " + account);
    }, options);
  } finally {
    await rm(dataDir, { recursive: true, force: true });
  }
});

test("dataDir preserves password history and reuse limits across restarts", async () => {
  const { mkdtemp, readdir, readFile, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(), "mylitedb-password-history-"));
  const options = { executable, dataDir, database: "app" };
  const user = "history_restart";
  const account = "'history_restart'@'localhost'";
  const passwords = [
    "history-oldest-8e13",
    "history-newer-one-c792",
    "history-newer-two-b4d6",
  ];
  const setPassword = (server, password) =>
    server.query("ALTER USER " + account + " IDENTIFIED BY ?", [password]);
  const assertNoPlaintext = async dir => {
    for (const entry of await readdir(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name);
      if (entry.isDirectory()) {
        await assertNoPlaintext(path);
      } else {
        const contents = await readFile(path);
        for (const password of passwords) {
          assert.ok(!contents.includes(Buffer.from(password)), `plaintext password found in ${entry.name}`);
        }
      }
    }
  };
  try {
    await withServer(async server => {
      await server.query("CREATE USER " + account + " IDENTIFIED BY ? PASSWORD HISTORY 2", [passwords[0]]);
      await setPassword(server, passwords[1]);
    }, options);
    await assertNoPlaintext(dataDir);
    await withServer(async server => {
      assert.equal(
        (await server.query("SELECT Password_reuse_history FROM mysql.user WHERE User=? AND Host='localhost'", [user]))[0].Password_reuse_history,
        2,
      );
      await assert.rejects(setPassword(server, passwords[0]), { errno: 3638, sqlState: "HY000" });
      await setPassword(server, passwords[2]);
      await setPassword(server, passwords[0]);
      const client = await server.connect({ user, password: passwords[0], database: undefined });
      try {
        assert.deepEqual((await client.query("SELECT 1 AS n"))[0], [{ n: 1 }]);
      } finally {
        await client.end();
      }
      await server.query("DROP USER " + account);
    }, options);
    await assertNoPlaintext(dataDir);
  } finally {
    await rm(dataDir, { recursive: true, force: true });
  }
});

test("dataDir preserves current password policy and self-change credentials", async () => {
  const { mkdtemp, readdir, readFile, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(), "mylitedb-current-password-"));
  const options = { executable, dataDir, database: "app" };
  const user = "current_restart";
  const oldPassword = "current-old-password-8a21";
  const newPassword = "current-new-password-c4f7";
  const account = "'current_restart'@'localhost'";
  const assertNoPlaintext = async dir => {
    for (const entry of await readdir(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name);
      if (entry.isDirectory()) {
        await assertNoPlaintext(path);
      } else {
        const contents = await readFile(path);
        assert.ok(!contents.includes(Buffer.from(oldPassword)), `old plaintext password found in ${entry.name}`);
        assert.ok(!contents.includes(Buffer.from(newPassword)), `new plaintext password found in ${entry.name}`);
      }
    }
  };
  try {
    await withServer(async server => {
      await server.query("CREATE USER " + account + " IDENTIFIED BY ? PASSWORD REQUIRE CURRENT", [oldPassword]);
      const client = await server.connect({ user, password: oldPassword, database: undefined });
      try {
        await client.query("ALTER USER USER() IDENTIFIED BY ? REPLACE ?", [newPassword, oldPassword]);
      } finally {
        await client.end();
      }
    }, options);
    await assertNoPlaintext(dataDir);
    await withServer(async server => {
      assert.equal(
        (await server.query("SELECT Password_require_current AS policy FROM mysql.user WHERE User=? AND Host='localhost'", [user]))[0].policy,
        "Y",
      );
      await assert.rejects(server.connect({ user, password: oldPassword, database: undefined }), { errno: 1045 });
      const client = await server.connect({ user, password: newPassword, database: undefined });
      try {
        assert.deepEqual((await client.query("SELECT 1 AS n"))[0], [{ n: 1 }]);
      } finally {
        await client.end();
      }
      await server.query("DROP USER " + account);
    }, options);
  } finally {
    await rm(dataDir, { recursive: true, force: true });
  }
});

test("password change timestamps survive changes to expiration policy", () =>
  withServer(async server => {
    const admin = await server.connect();
    try {
      assert.deepEqual(await passwordChangeMetadata(admin), [["N", 31], ["Y", 31], ["N", 31]]);
    } finally {
      await admin.end();
    }
  }));

test("mysql.user reports stable fields for text, prepared and empty results", () =>
  withServer(async server => {
    const admin = await server.connect();
    try {
      const fields = await accountFields(admin);
      assert.deepEqual(fields[0], ["stamp", "password_last_changed", "u", "user", "mysql", 7, 19, 128, 0, 63]);
      assert.deepEqual(fields[1].slice(5), [2, 5, 32, 0, 63]);
    } finally {
      await admin.end();
    }
  }));

test("mysql.user fields reflect SET NAMES and raw result character sets", () =>
  withServer(async server => {
    const admin = await server.connect();
    try {
      const sql = "SELECT User, Host, account_locked FROM mysql.user WHERE 1=0";
      const check = async (cs, widths) => {
        const [, fields] = await admin.query(sql);
        assert.deepEqual(fields.map(f => f.characterSet), cs);
        assert.deepEqual(fields.map(f => f.columnLength), widths);
      };
      await admin.query("SET NAMES utf8mb4");
      await check([255, 255, 255], [128, 1020, 4]);
      await admin.query("SET NAMES utf8mb4 COLLATE utf8mb4_bin");
      await check([46, 46, 46], [128, 1020, 4]);
      await admin.query("SET character_set_results=NULL");
      await check([83, 11, 33], [96, 255, 3]);
    } finally {
      await admin.end();
    }
  }));

test("a denied RESET PERSIST preserves both dynamic and read-only settings", () =>
  withServer(async server => {
    await server.query("CREATE USER 'settings_operator'@'localhost'");
    await server.query("GRANT SYSTEM_VARIABLES_ADMIN ON *.* TO 'settings_operator'@'localhost'");
    await server.query("SET PERSIST_ONLY default_password_lifetime=31");
    await server.query("SET PERSIST_ONLY disconnect_on_expired_password=OFF");
    const operator = await server.connect({ user: "settings_operator", password: "", database: undefined });
    try {
      await assert.rejects(operator.query("RESET PERSIST"), { errno: 3630, sqlState: "42000" });
      const saved = await server.query("SELECT VARIABLE_NAME,VARIABLE_VALUE FROM performance_schema.persisted_variables ORDER BY VARIABLE_NAME");
      assert.deepEqual(saved, [
        { VARIABLE_NAME: "default_password_lifetime", VARIABLE_VALUE: "31" },
        { VARIABLE_NAME: "disconnect_on_expired_password", VARIABLE_VALUE: "OFF" },
      ]);
    } finally {
      await operator.end();
    }
  }));

test("persisted password policy requires the matching administration privileges", () =>
  withServer(async server => {
    const admin = await server.connect();
    try {
      const result = await passwordPolicyPrivileges(admin,
        user => server.connect({ user, password: "", database: undefined }));
      assert.equal(result.active, 10);
      assert.deepEqual(result.applied.map(row => row.VARIABLE_VALUE), ["10", "OFF"]);
      assert.deepEqual(result.staged.map(row => row.VARIABLE_VALUE), ["15", "ON"]);
    } finally {
      await admin.end();
    }
  }));

test("native time and date format functions expose formatted strings", async () => {
  await withServer(async server => {
    const client = await server.connect({ dateStrings: true });
    const sql = "SELECT TIME_FORMAT('25:03:04.567','%T') AS time_text, DATE_FORMAT('2024-02-29','%Y-%m-%d') AS date_text";
    try {
      for (const method of ["query", "execute"]) {
        const [rows, fields] = await client[method](sql);
        assert.deepEqual(rows, [{ time_text: "25:03:04", date_text: "2024-02-29" }]);
        assert.deepEqual(fields.map(field => [field.columnType, field.columnLength, field.flags, field.decimals]), [
          [253, 32, 0, 31], [253, 40, 0, 31],
        ]);
      }
    } finally {
      await client.end();
    }
  });
});

test("native time arithmetic functions return string literals and metadata", async () => {
  await withServer(async server => {
    const client = await server.connect({ dateStrings: true });
    const sql = "SELECT TIMEDIFF('01:00:00.1','02:03:04.23') AS delta, ADDTIME('23:59:59.500','00:00:00.1') AS added, SUBTIME('2024-01-01 00:00:00.00','00:00:00.001') AS subtracted";
    try {
      for (const method of ["query", "execute"]) {
        const [rows, fields] = await client[method](sql);
        assert.deepEqual(rows, [{
          delta: "-01:03:04.13",
          added: "23:59:59.600000",
          subtracted: "2023-12-31 23:59:59.999000",
        }]);
        assert.deepEqual(fields.map(field => [field.columnType, field.columnLength, field.flags, field.decimals]), [
          [11, 13, 128, 2], [254, 116, 0, 31], [254, 116, 0, 31],
        ]);
      }
    } finally {
      await client.end();
    }
  });
});

test("native time conversion functions preserve fractional precision and metadata", async () => {
  await withServer(async server => {
    const client = await server.connect({ dateStrings: true });
    const sql = "SELECT MAKETIME(0,0,0.9999999) AS made, SEC_TO_TIME(1.200) AS seconds_value, TIME_TO_SEC('-12:34:56.789') AS time_seconds";
    try {
      for (const method of ["query", "execute"]) {
        const [rows, fields] = await client[method](sql);
        assert.deepEqual(rows, [{
          made: "00:00:01.000000",
          seconds_value: "00:00:01.200",
          time_seconds: -45296,
        }]);
        assert.deepEqual(fields.map(field => [field.columnType, field.columnLength, field.flags, field.decimals]), [
          [11, 17, 128, 6], [11, 14, 128, 3], [8, 10, 128, 0],
        ]);
        const [bound, metadata] = await client[method](
          "SELECT MAKETIME(?,?,?) AS made, SEC_TO_TIME(?) AS converted, TIME_TO_SEC(?) AS seconds_value",
          [1, 2, 3, 3661, "12:12:12"],
        );
        const suffix = method === "execute" ? ".000000" : "";
        assert.deepEqual(bound, [{ made: "01:02:03" + suffix, converted: "01:01:01" + suffix, seconds_value: 43932 }]);
        assert.deepEqual(metadata.map(field => field.decimals), method === "execute" ? [6, 6, 0] : [0, 0, 0]);
      }
    } finally {
      await client.end();
    }
  });
});

test("native period functions validate months and expose numeric metadata", async () => {
  await withServer(async server => {
    const client = await server.connect();
    const sql = "SELECT PERIOD_ADD(?, ?) AS added_period, PERIOD_DIFF(?, ?) AS period_difference";
    try {
      for (const method of ["query", "execute"]) {
        const [rows, fields] = await client[method](sql, [202312, 1, 202401, 202312]);
        assert.deepEqual(rows, [{ added_period: 202401, period_difference: 1 }]);
        assert.deepEqual(fields.map(field => [field.columnType, field.columnLength, field.flags]), [
          [8, 21, method === "query" ? 129 : 128], [8, 21, method === "query" ? 129 : 128],
        ]);
      }
      await assert.rejects(client.query("SELECT PERIOD_ADD(202313, 1)"), {
        errno: 1210,
        sqlState: "HY000",
      });
      assert.deepEqual((await client.query("SELECT PERIOD_ADD(202312, 1) AS p"))[0], [{ p: 202401 }]);
    } finally {
      await client.end();
    }
  });
});

test("native day conversion functions preserve leap dates and metadata", async () => {
  await withServer(async server => {
    const client = await server.connect({ dateStrings: true });
    const sql = "SELECT TO_DAYS('2000-02-29 23:59:59.999999') AS days_value, TO_SECONDS('2000-02-29 23:59:59.999999') AS seconds_value, FROM_DAYS(TO_DAYS('2000-02-29')) AS restored_date";
    try {
      const expected = [{ days_value: 730544, seconds_value: 63119087999, restored_date: "2000-02-29" }];
      for (const method of ["query", "execute"]) {
        const [rows, fields] = await client[method](sql);
        assert.deepEqual(rows, expected);
        assert.deepEqual(fields.map(field => [field.columnType, field.columnLength]), [
          [8, 8], [8, 21], [10, 10],
        ]);
      }
    } finally {
      await client.end();
    }
  });
});

test("native week format defaults are inherited by sessions without changing YEARWEEK mode", async () => {
  await withServer(async server => {
    const oldSession = await server.connect();
    let newSession;
    try {
      await server.query("SET GLOBAL default_week_format=3");
      newSession = await server.connect();
      const sql = "SELECT WEEK('2021-01-01') AS w, WEEKOFYEAR('2021-01-01') AS wy, YEARWEEK('2021-01-01') AS yw";
      assert.deepEqual((await oldSession.query(sql))[0], [{ w: 0, wy: 53, yw: 202052 }]);
      const [rows, fields] = await newSession.query(sql);
      assert.deepEqual(rows, [{ w: 53, wy: 53, yw: 202052 }]);
      assert.deepEqual(fields.map(field => [field.columnType, field.columnLength]), [
        [8, 3], [8, 3], [8, 7],
      ]);
      await oldSession.query("SET default_week_format=DEFAULT");
      assert.deepEqual((await oldSession.query(sql))[0], [{ w: 53, wy: 53, yw: 202052 }]);
    } finally {
      await server.query("SET GLOBAL default_week_format=0");
      await newSession?.end();
      await oldSession.end();
    }
  });
});

test("native password defaults expose and restore global values", async () => {
  await withServer(async server => {
    const admin = await server.connect();
    try {
      assert.deepEqual(await passwordDefaults(admin), {
        original: { days_value: 0, disconnect_value: 1 },
        changed: [{ days_value: 30, disconnect_value: 1 }],
        display: [{ Variable_name: "disconnect_on_expired_password", Value: "ON" }],
        reset: [{ days_value: 0, disconnect_value: 1 }],
      });
    } finally {
      await admin.end();
    }
  });
});

test("password defaults stay local and apply persisted values at restart", () =>
  withCluster(async ({ primary, replicas: [replica] }) => {
    const days = async node =>
      (await node.query("SELECT @@global.default_password_lifetime AS days_value"))[0].days_value;
    const required = async node =>
      (await node.query("SELECT @@global.password_require_current AS required_flag"))[0].required_flag;
    await primary.query("SET PERSIST_ONLY password_require_current=ON");
    assert.equal(await required(primary), 0);
    await primary.query("SET PERSIST default_password_lifetime=30");
    await primary.query("SET PERSIST_ONLY default_password_lifetime=60");
    assert.equal(await days(primary), 30);
    assert.equal(await days(replica), 0);
    await primary.restart();
    assert.equal(await days(primary), 60);
    assert.equal(await required(primary), 1);
    assert.equal(await required(replica), 0);
    await primary.query("RESET PERSIST password_require_current");
    await primary.query("RESET PERSIST default_password_lifetime");
    await primary.restart();
    assert.equal(await days(primary), 0);
    assert.equal(await required(primary), 0);
  }));

test("dataDir preserves password expiration and reset across restarts", async () => {
  const { mkdtemp, readdir, readFile, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(), "mylitedb-expiration-"));
  const options = { executable, dataDir, database: "app" };
  const user = "expiry_restart";
  const account = "'expiry_restart'@'localhost'";
  const replacement = "expiry-new-password-7f3a";
  const assertNoPlaintext = async dir => {
    for (const entry of await readdir(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name);
      if (entry.isDirectory()) {
        await assertNoPlaintext(path);
      } else {
        assert.ok(
          !(await readFile(path)).includes(Buffer.from(replacement)),
          `plaintext password found in ${entry.name}`,
        );
      }
    }
  };
  try {
    await withServer(async server => {
      await server.query(`CREATE USER ${account} PASSWORD EXPIRE`);
      await assert.rejects(
        server.connect({ user, password: "", database: undefined }),
        { errno: 1862, sqlState: "HY000" },
      );
    }, options);
    await withServer(async server => {
      await assert.rejects(
        server.connect({ user, password: "", database: undefined }),
        { errno: 1862, sqlState: "HY000" },
      );
      const restricted = await server.connect({
        user,
        flags: ["CAN_HANDLE_EXPIRED_PASSWORDS"],
        password: "",
        database: undefined,
      });
      try {
        const expiredError = { errno: 1820, sqlState: "HY000" };
        await assert.rejects(
          restricted.query("ALTER USER 'someone_else'@'localhost' IDENTIFIED BY 'other'"),
          expiredError,
        );
        await assert.rejects(restricted.query("SELECT 1"), expiredError);
        await assert.rejects(restricted.execute("SELECT 1"), expiredError);
        await assert.rejects(restricted.query("KILL QUERY 123456"), expiredError);
        await assert.rejects(
          restricted.query("ALTER USER USER() IDENTIFIED BY 'blocked' ACCOUNT UNLOCK"),
          { errno: 1064, sqlState: "42000" },
        );
        await restricted.query("ALTER USER USER() IDENTIFIED BY ?", [replacement]);
      } finally {
        await restricted.end();
      }
    }, options);
    await assertNoPlaintext(dataDir);
    await withServer(async server => {
      const client = await server.connect({ user, password: replacement, database: undefined });
      try {
        assert.deepEqual((await client.query("SELECT 1 AS n"))[0], [{ n: 1 }]);
      } finally {
        await client.end();
      }
      await server.query(`DROP USER ${account}`);
    }, options);
  } finally {
    await rm(dataDir, { recursive: true, force: true });
  }
});

test("8.4 floor", async () => {
  await assert.rejects(
    MyLiteDBServer.start({ disconnectOnExpiredPassword: "false" }),
    { name: "TypeError", message: "Expected a boolean disconnectOnExpiredPassword option" },
  );
  for (const version of ["5.7", "8.0"]) {
    assert.throws(() => new MyLiteDB({ version }));
    await assert.rejects(MyLiteDBServer.start({ version }));
  }
  const db = new MyLiteDB({ version: "8.4" });
  const s = db.session();
  try {
    db.exec(
      "CREATE USER 'alice'@'%'; GRANT SELECT ON ddl_test.* TO 'alice'@'%'; SET GLOBAL sync_binlog=15",
    );
    assert.equal(s.query("SELECT @@global.sync_binlog AS n").rows[0].n, 15);
    assert.equal(
      s.query("SELECT User FROM mysql.user WHERE User='alice'").rows.length,
      1,
    );
    assert.equal(s.query("SHOW GRANTS FOR 'alice'@'%'").rows.length, 2);
  } finally {
    s.close();
    db.close();
  }
});

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " TCP credentials, version and prepared permissions", () =>
    withServer(
      async (server) => {
        const admin = (sql, args) => server.query(sql, args);
        const release = {
          "8.4": "8.4.10",
          "9.7": "9.7.4",
          "26.7": "26.7.0",
          "26.10": "26.10.0",
        }[version];
        assert.equal((await admin("SELECT VERSION() AS v"))[0].v, release);
        const password = randomBytes(16).toString("hex");
        const credentials = { user: "reader", password };
        await assert.rejects(server.connect({ password }), { errno: 1045 });
        await admin("CREATE USER 'reader'@'%' IDENTIFIED BY ?", [password]);
        await admin("GRANT SELECT, INSERT ON app.* TO 'reader'@'%'");
        await admin("CREATE TABLE t(id INT PRIMARY KEY)");
        const c = await server.connect(credentials);
        try {
          assert.deepEqual((await c.query("SHOW CHARSET LIKE 'utf8mb4'"))[0], [{
            Charset: "utf8mb4", Description: "UTF-8 Unicode",
            "Default collation": "utf8mb4_0900_ai_ci", Maxlen: 4,
          }]);
          assert.equal((await c.execute("SELECT COLLATION_NAME FROM information_schema.COLLATIONS WHERE ID=?", [255]))[0][0].COLLATION_NAME, "utf8mb4_0900_ai_ci");
          await c.execute("INSERT INTO t VALUES(?)", [1]);
          assert.equal((await c.execute("SELECT * FROM t"))[0][0].id, 1);
          await assert.rejects(c.query("SELECT * FROM mysql.user"), {
            errno: 1142,
          });
          await assert.rejects(c.query("SET GLOBAL read_only=1"), {
            errno: 1227,
          });
          await c.beginTransaction();
          await c.query("SELECT * FROM t");
          assert.equal(
            (
              await admin(
                "SELECT trx_mysql_thread_id FROM information_schema.innodb_trx",
              )
            )[0].trx_mysql_thread_id,
            c.threadId,
          );
          await c.rollback();
          assert.equal(
            (await admin("SELECT * FROM information_schema.innodb_trx")).length,
            0,
          );
          assert.equal(
            (
              await admin(
                "SELECT * FROM performance_schema.threads WHERE PROCESSLIST_USER='reader'",
              )
            ).length,
            1,
          );
          await admin("SET GLOBAL read_only=ON");
          await assert.rejects(c.execute("INSERT INTO t VALUES(?)", [2]), {
            errno: 1290,
          });
          await admin("SET GLOBAL read_only=OFF");
          await admin("REVOKE SELECT ON app.* FROM 'reader'@'%'");
          await assert.rejects(c.execute("SELECT * FROM t"), { errno: 1142 });
          await admin("ALTER USER 'reader'@'%' IDENTIFIED BY ?", [
            password + "x",
          ]);
          await assert.rejects(server.connect(credentials), { errno: 1045 });
          const rotated = await server.connect({
            ...credentials,
            password: password + "x",
          });
          await rotated.end();
          await admin("DROP USER 'reader'@'%'");
          await assert.rejects(
            server.connect({ ...credentials, password: password + "x" }),
            { errno: 1045 },
          );
        } finally {
          await c.end();
        }
      },
      { database: "app", version },
    ),
  );
  test(version + " rollback, pause, catch up, source change, promotion", () =>
    withCluster(
      async (cluster) => {
        const {
          primary: p,
          replicas: [a, b],
        } = cluster;
        await p.query("CREATE TABLE t(id INT PRIMARY KEY)");
        await p.query("BEGIN");
        await p.query("INSERT INTO t VALUES(1)");
        assert.deepEqual(await a.query("SELECT * FROM t"), []);
        await p.query("ROLLBACK");
        await a.stopReplication();
        await p.query("BEGIN");
        await p.query("INSERT INTO t VALUES (2)");
        await p.query("SAVEPOINT here");
        await p.query("INSERT INTO t VALUES (3)");
        await p.query("ROLLBACK TO SAVEPOINT here");
        await p.query("COMMIT");
        assert.deepEqual(await b.query("SELECT * FROM t"), [{ id: 2 }]);
        assert.deepEqual(await a.query("SELECT * FROM t"), []);
        await assert.rejects(
          cluster.waitForReplication({ timeout: 10 }),
          /timeout/,
        );
        await assert.rejects(cluster.promote(0), /stale/);
        await a.query(
          "CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1', SOURCE_PORT=?, SOURCE_AUTO_POSITION=1",
          [b.port],
        );
        await a.startReplication();
        await cluster.waitForReplication();
        assert.deepEqual(await a.query("SELECT * FROM t"), [{ id: 2 }]);
        await assert.rejects(a.query("INSERT INTO t VALUES(4)"), {
          errno: 1290,
        });
        await cluster.promote(1);
        assert.equal(cluster.primary, b);
        await b.query("INSERT INTO t VALUES(4)");
        await cluster.waitForReplication();
        await assert.rejects(p.query("DELETE FROM t"), { errno: 1290 });
        assert.equal((await b.query("SHOW REPLICAS")).length, 2);
        assert.deepEqual(await p.query("SELECT * FROM t ORDER BY id"), [
          { id: 2 },
          { id: 4 },
        ]);
      },
      { version, replicas: 2 },
    ),
  );
}
test("co-primary replication and divergent histories", () =>
  withCluster(
    async ({ primary: p, replicas: [r] }) => {
      await p.query("CREATE TABLE t(id INT PRIMARY KEY)");
      await r.query("INSERT INTO t VALUES(1)");
      assert.deepEqual(await p.query("SELECT * FROM t"), [{ id: 1 }]);
      await r.stopReplication();
      await p.query("INSERT INTO t VALUES(2)");
      await r.query("INSERT INTO t VALUES(3)");
      await r.startReplication();
      assert.equal((await r.query("SHOW REPLICA STATUS"))[0].Last_Errno, 1236);
      assert.deepEqual(await r.query("SELECT * FROM t ORDER BY id"), [
        { id: 1 },
        { id: 3 },
      ]);
    },
    { coPrimary: true },
  ));

test("source credentials, live replication metadata and open writers during promotion", () =>
  withCluster(async (cluster) => {
    const {
      primary: p,
      replicas: [r],
    } = cluster;
    const pass = randomBytes(12).toString("hex");
    await p.query("CREATE USER 'sync'@'%' IDENTIFIED BY ?", [pass]);
    await p.query("GRANT REPLICATION SLAVE ON *.* TO 'sync'@'%'");
    await r.stopReplication();
    const source =
      "CHANGE REPLICATION SOURCE TO SOURCE_HOST='localhost',SOURCE_PORT=?,SOURCE_USER='sync', SOURCE_PASSWORD=?";
    await assert.rejects(r.query(source, [p.port, pass + "x"]), {
      errno: 1045,
    });
    await r.query(source, [p.port, pass]);
    const status =
      "SELECT SERVICE_STATE FROM performance_schema.replication_connection_status";
    assert.equal((await r.query(status))[0].SERVICE_STATE, "OFF");
    await r.startReplication();
    assert.equal((await r.query(status))[0].SERVICE_STATE, "ON");
    await p.query("CREATE TABLE t (id INT PRIMARY KEY)");
    await p.query("START TRANSACTION");
    await p.query("INSERT INTO t VALUES(1)");
    await cluster.promote(0);
    await assert.rejects(p.query("COMMIT"), { errno: 1290 });
    await p.query("ROLLBACK");
    assert.deepEqual(await r.query("SELECT * FROM t"), []);
  }));

test("Jest and Vitest callback cleanup closes the listener on exceptions", async () => {
  let options;
  await assert.rejects(
    withServer(async (s) => {
      options = s.connectionOptions;
      throw Error("fixture failed");
    }),
    /fixture failed/,
  );
  const { default: mysql } = await import("mysql2/promise");
  await assert.rejects(mysql.createConnection(options), {
    code: "ECONNREFUSED",
  });
});

test("GTID sets, delayed application and separate receiver control", () =>
  withCluster(async (cluster) => {
    const {
      primary: p,
      replicas: [r],
    } = cluster;
    await p.query("CREATE TABLE events(id INT PRIMARY KEY)");
    const [source] = await p.query("SELECT @@server_uuid AS id");
    const before = (await r.query("SELECT @@global.gtid_executed AS g"))[0].g;
    assert.equal(before, source.id + ":1");
    await r.setReplicationLag(220);
    await p.query("INSERT INTO events VALUES(1)");
    const after = (await p.query("SELECT @@global.gtid_executed AS g"))[0].g;
    assert.equal(
      (await p.query("SELECT GTID_SUBTRACT(?,?) AS diff", [after, before]))[0]
        .diff,
      source.id + ":2",
    );
    assert.equal(
      (
        await r.query("SELECT GTID_SUBSET(?,@@global.gtid_executed) AS ok", [
          after,
        ])
      )[0].ok,
      0,
    );
    assert.deepEqual(await r.query("SELECT * FROM events"), []);
    await cluster.waitForReplication();
    assert.deepEqual(await r.query("SELECT * FROM events"), [{ id: 1 }]);
    await r.setReplicationLag(0);
    await r.query("STOP REPLICA SQL_THREAD");
    await p.query("INSERT INTO events VALUES(2)");
    const [status] = await r.query("SHOW REPLICA STATUS");
    assert.equal(status.Replica_IO_Running, "Yes");
    assert.ok(status.Read_Source_Log_Pos > status.Exec_Source_Log_Pos);
    await r.query("STOP REPLICA IO_THREAD");
    await r.query("START REPLICA SQL_THREAD");
    assert.equal((await r.query("SELECT COUNT(*) AS n FROM events"))[0].n, 2);
    await p.query("INSERT INTO events VALUES (3)");
    assert.equal((await r.query("SELECT COUNT(*) AS n FROM events"))[0].n, 2);
    await r.query("START REPLICA IO_THREAD");
    await cluster.waitForReplication();
    assert.equal((await r.query("SELECT COUNT(*) AS n FROM events"))[0].n, 3);
  }));

for (const version of ["8.4", "9.7", "26.7", "26.10"])
  test(version + " disconnect, partition, promotion and restart", () =>
    withCluster(
      async (cluster) => {
        const {
          primary: p,
          replicas: [r, other],
        } = cluster;
        await p.query("CREATE TABLE t(id INT PRIMARY KEY)");
        await r.partition();
        await p.query("INSERT INTO t VALUES(1)");
        assert.equal(
          (await r.query("SHOW REPLICA STATUS"))[0].Replica_IO_Running,
          "Connecting",
        );
        assert.deepEqual(await r.query("SELECT * FROM t"), []);
        await assert.rejects(cluster.promote(0), /unavailable/);
        await r.heal();
        await cluster.waitForReplication();
        const connected = await p.connect();
        connected.on("error", () => {});
        await connected.beginTransaction();
        await connected.query("INSERT INTO t VALUES(99)");
        await p.crash();
        await assert.rejects(connected.query("SELECT 1"));
        await assert.rejects(p.connect());
        await assert.rejects(
          (await import("mysql2/promise")).default.createConnection(
            p.connectionOptions,
          ),
        );
        await cluster.promote(0);
        await r.query("INSERT INTO t VALUES(2)");
        assert.deepEqual(await other.query("SELECT * FROM t ORDER BY id"), [
          { id: 1 },
          { id: 2 },
        ]);
        await p.restart();
        await cluster.waitForReplication();
        assert.deepEqual(await p.query("SELECT * FROM t ORDER BY id"), [
          { id: 1 },
          { id: 2 },
        ]);
        await assert.rejects(p.query("INSERT INTO t VALUES(4)"), {
          errno: 1290,
        });
      },
      { version, replicas: 2 },
    ),
  );
test("repair divergent replica requires explicit offline reseed", () =>
  withCluster(
    async (cluster) => {
      const {
        primary: p,
        replicas: [r],
      } = cluster;
      await p.query("CREATE TABLE t(id INT PRIMARY KEY)");
      await r.partition();
      await r.query("INSERT INTO t VALUES(1)");
      await p.query("INSERT INTO t VALUES(2)");
      await r.heal();
      await assert.rejects(cluster.waitForReplication(), /diverged/);
      await assert.rejects(cluster.reseed(0), /offline/);
      await r.crash();
      await cluster.reseed(0);
      await r.restart();
      await cluster.waitForReplication();
      assert.deepEqual(await r.query("SELECT * FROM t"), [{ id: 2 }]);
    },
    { coPrimary: true },
  ));
test("grant delegation is scoped and replication observers cannot change state", () =>
  withCluster(async ({ primary: p, replicas: [r] }) => {
    const password = randomBytes(14).toString("hex");
    await p.query("CREATE USER 'monitor'@'%' IDENTIFIED BY ?", [password]);
    await p.query("CREATE USER 'reader'@'%'");
    await p.query(
      "GRANT SELECT ON ddl_test.* TO 'monitor'@'%' WITH GRANT OPTION",
    );
    await p.query("GRANT REPLICATION CLIENT ON *.* TO 'monitor'@'%'");
    const c = await p.connect({ user: "monitor", password });
    try {
      await c.query("GRANT SELECT ON ddl_test.* TO 'reader'@'%'");
      await assert.rejects(
        c.query("GRANT INSERT ON ddl_test.* TO 'reader'@'%'"),
        { errno: 1227 },
      );
      await assert.rejects(c.query("GRANT SELECT ON other.* TO 'reader'@'%'"), {
        errno: 1227,
      });
      const d = await r.connect({ user: "monitor", password });
      try {
        assert.equal(
          (await d.query("SHOW REPLICA STATUS"))[0][0].Replica_SQL_Running,
          "Yes",
        );
        await assert.rejects(d.query("STOP REPLICA"), { errno: 1227 });
      } finally {
        await d.end();
      }
    } finally {
      await c.end();
    }
  }));

test("large rows and multi-packet result batches preserve ordering", () =>
  withServer(async (s) => {
    const payload = "x".repeat(70000);
    await s.query(
      "CREATE TABLE packets(id INT PRIMARY KEY, content MEDIUMTEXT)",
    );
    await s.query("INSERT INTO packets VALUES(1,?),(2,'middle'),(3,?)", [
      payload,
      payload,
    ]);
    const rows = await s.query("SELECT * FROM packets ORDER BY id");
    assert.deepEqual(
      rows.map((row) => row.content),
      [payload, "middle", payload],
    );
    assert.equal((await s.query("SELECT 7 AS n"))[0].n, 7);
  }));

test("application lifecycle, URI escaping and a file fixture", async () => {
  const { mkdtemp, writeFile, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dir = await mkdtemp(join(tmpdir(), "mylitedb-init-"));
  try {
    const path = join(dir, "fixture.sql");
    await writeFile(
      path,
      "CREATE TABLE items(id INT PRIMARY KEY, label VARCHAR(40));INSERT INTO items VALUES(1,'a;b');",
    );
    const s = await new helpers.MyLiteDBContainer("8.4")
      .withDatabase("store")
      .withUsername("app")
      .withPassword(randomBytes(10).toString("hex") + "@:/")
      .withInitScript(path)
      .start({ executable });
    try {
      const uri = new URL(s.getConnectionUri());
      assert.equal(decodeURIComponent(uri.password), s.getPassword());
      assert.equal(s.getMappedPort(3306), s.getPort());
      assert.equal(s.getDatabase(), "store");
      const c = await (
        await import("mysql2/promise")
      ).default.createConnection({
        host: s.getHost(),
        port: s.getPort(),
        user: s.getUsername(),
        password: s.getPassword(),
        database: s.getDatabase(),
      });
      try {
        assert.deepEqual((await c.query("SELECT * FROM items"))[0], [
          { id: 1, label: "a;b" },
        ]);
      } finally {
        await c.end();
      }
    } finally {
      await s.stop();
    }
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
  await assert.rejects(
    MyLiteDBServer.start({ executable, initSql: "CREATE TABLE bad(" }),
    /Initialization SQL/,
  );
  await assert.rejects(
    MyLiteDBServer.start({ executable, initSql: "BEGIN" }),
    /open transaction/,
  );
});
test("cluster nodes start with identical initialized state", () =>
  withCluster(
    async (cluster) => {
      for (const node of cluster.nodes)
        assert.deepEqual(await node.query("SELECT * FROM sample"), [
          { id: 42 },
        ]);
    },
    { initSql: "CREATE TABLE sample(id INT); INSERT INTO sample VALUES(42)" },
  ));
test("nested default roles, atomic grants and revocation on role refresh", () =>
  withServer(
    async (s) => {
      await s.query("CREATE ROLE 'readers', 'team'");
      await s.query("CREATE USER 'member'");
      await s.query("CREATE TABLE docs(id INT)");
      await s.query("GRANT SELECT ON app.* TO 'readers'");
      await s.query("GRANT 'readers' TO 'team'");
      await assert.rejects(s.query("GRANT 'team' TO 'readers'"));
      await assert.rejects(s.query("GRANT 'team' TO 'member','absent'"));
      await assert.rejects(s.query("SET DEFAULT ROLE 'team' TO 'member'"));
      await s.query("GRANT 'team' TO 'member'");
      await s.query("SET DEFAULT ROLE ALL TO 'member'");
      const c = await s.connect({ user: "member", password: "" });
      try {
        const read = () => c.execute("SELECT * FROM docs");
        await read();
        await c.query("SET ROLE NONE");
        await assert.rejects(read());
        await assert.rejects(c.query("SET ROLE 'readers'"));
        await c.query("SET ROLE ALL");
        await read();
        await s.query("REVOKE 'readers' FROM 'team'");
        await read();
        await c.query("SET ROLE ALL");
        await assert.rejects(read());
      } finally {
        await c.end();
      }
    },
    { database: "app" },
  ));
test("two sessions isolate status and session variables", () =>
  withServer(async (s) => {
    const a = await s.connect(),
      b = await s.connect();
    try {
      await a.query("SET SESSION innodb_lock_wait_timeout=7");
      await a.query("SELECT 1");
      const count = async (c) =>
        Number(
          (await c.query("SHOW SESSION STATUS LIKE 'Com_select'"))[0][0].Value,
        );
      assert.equal((await count(a)) - (await count(b)), 1);
      for (const [c, n] of [
        [a, "7"],
        [b, "50"],
      ]) {
        const [rows] = await c.query(
          "SELECT VARIABLE_VALUE FROM performance_schema.session_variables WHERE VARIABLE_NAME='innodb_lock_wait_timeout'",
        );
        assert.equal(rows[0].VARIABLE_VALUE, n);
      }
    } finally {
      await a.end();
      await b.end();
    }
  }));
test("GTID waits allow other clients to resume the applier", () =>
  withCluster(async ({ primary: p, replicas: [r] }) => {
    await r.query("STOP REPLICA SQL_THREAD");
    await p.query("CREATE TABLE new_events(id INT)");
    const [{ g }] = await p.query("SELECT @@global.gtid_executed AS g");
    const [status] = await r.query("SHOW REPLICA STATUS");
    assert.equal(status.Retrieved_Gtid_Set, g);
    assert.notEqual(status.Executed_Gtid_Set, g);
    const c = await r.connect();
    try {
      const wait = async (n) =>
        (
          await c.execute("SELECT WAIT_FOR_EXECUTED_GTID_SET(?,?) AS n", [g, n])
        )[0][0].n;
      assert.equal(await wait(0.04), 1);
      const waiting = wait(2);
      await r.setReplicationLag(150);
      await r.query("START REPLICA SQL_THREAD");
      assert.equal(await waiting, 0);
      assert.deepEqual(await r.query("SELECT * FROM new_events"), []);
    } finally {
      await c.end();
    }
  }));
test("pooled prepared queries, rollback isolation and teardown", async () => {
  let pool;
  await withServer(async (s) => {
    pool = await s.createPool({ connectionLimit: 4 });
    await pool.query("CREATE TABLE items(id INT PRIMARY KEY)");
    const writer = await pool.getConnection();
    try {
      await writer.beginTransaction();
      await writer.execute("INSERT INTO items VALUES (?)", [1]);
      assert.deepEqual((await pool.query("SELECT * FROM items"))[0], []);
      await writer.rollback();
    } finally {
      writer.release();
    }
    const ids = await Promise.all(
      Array.from({ length: 64 }, async (_, i) => {
        const [[row]] = await pool.execute(
          "SELECT CONNECTION_ID() AS id, ? AS n",
          [i],
        );
        assert.equal(row.n, i);
        return row.id;
      }),
    );
    assert.ok(new Set(ids).size > 1 && new Set(ids).size <= 4);
    assert.deepEqual((await pool.query("SELECT * FROM items"))[0], []);
  });
  await assert.rejects(pool.query("SELECT 1"));
});
for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(
    version + " role replication, fresh connections and pooled restart",
    () =>
      withCluster(
        async ({ primary: p, replicas: [r] }) => {
          await p.query("CREATE TABLE reports(id INT)");
          await p.query("INSERT INTO reports VALUES (1)");
          await p.query("CREATE ROLE 'reviewer'");
          await p.query("CREATE USER 'staff'");
          await p.query("GRANT SELECT ON app.* TO 'reviewer'");
          await p.query("GRANT 'reviewer' TO 'staff'");
          await p.query("SET DEFAULT ROLE ALL TO 'staff'");
          const credentials = { user: "staff", password: "" };
          const pool = await r.createPool(credentials);
          assert.deepEqual((await pool.query("SELECT * FROM reports"))[0], [
            { id: 1 },
          ]);
          await r.crash();
          await assert.rejects(pool.query("SELECT 1"));
          await p.query("REVOKE 'reviewer' FROM 'staff'");
          await r.restart();
          await assert.rejects(r.connect(credentials), { errno: 1044 });
        },
        { database: "app", version },
      ),
  );
}
test("embedded WASM session roles and tagged GTIDs", () => {
  const db = new MyLiteDB({ version: "8.4" });
  try {
    db.exec(
      "CREATE ROLE 'analyst'; GRANT 'analyst' TO 'root'@'localhost'; SET ROLE ALL",
    );
    const uuid = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const [row] = db.query(
      "SELECT CURRENT_ROLE() AS r, GTID_SUBTRACT(?,?) AS g",
      [uuid + ":Blue:1-10", uuid + ":blue:2-9"],
    ).rows;
    assert.equal(row.r, "`analyst`@`%`");
    assert.equal(row.g, uuid + ":blue:1:10");
  } finally {
    db.close();
  }
});

test("opt-in batches preserve order, quoting and errors", () =>
  withServer(async (server) => {
    const single = await server.connect();
    const c = await server.connect({ multipleStatements: true });
    try {
      await assert.rejects(single.query("SELECT 1; SELECT 2"), { errno: 1064 });
      const [results] = await c.query(
        "SELECT 'é;x' AS v; /* ; */ CREATE TABLE batch(id INT); INSERT INTO batch VALUES (1); SELECT id FROM batch;",
      );
      assert.equal(results[0][0].v, "é;x");
      assert.equal(results[2].affectedRows, 1);
      assert.deepEqual(results[3], [{ id: 1 }]);
      await assert.rejects(c.query("INSERT INTO batch VALUES (2); BAD SQL; INSERT INTO batch VALUES (3)"));
      assert.deepEqual((await c.query("SELECT id FROM batch ORDER BY id"))[0], [{ id: 1 }, { id: 2 }]);
      await c.query("CREATE USER 'r'@'%' IDENTIFIED BY 'p'; GRANT TRIGGER ON *.* TO 'r'@'%'");
      assert.match(JSON.stringify((await c.query("SHOW GRANTS FOR 'r'@'%'"))[0]), /TRIGGER/);
    } finally {
      await single.end();
      await c.end();
    }
  }, { password: "" }));

test("composite joins preserve unmatched rows and USING keys", () =>
  withServer(async (server) => {
    const c = await server.connect();
    const q = async (sql) => (await c.query(sql))[0];
    try {
      await q("CREATE TABLE a(id INT, k INT)");
      await q("CREATE TABLE b(id INT, k INT, w VARCHAR(5))");
      await q("INSERT INTO a VALUES (1,1),(2,2)");
      await q("INSERT INTO b VALUES (1,1,'p'),(1,2,'q'),(2,2,'q')");
      assert.deepEqual(await q("SELECT a.id, b.w FROM a LEFT JOIN b ON a.id=b.id AND a.k=b.k AND (b.w='p' OR b.w='x') ORDER BY a.id"), [{id:1,w:"p"},{id:2,w:null}]);
      assert.deepEqual(await q("SELECT id,k,w FROM a JOIN b USING(id,k) ORDER BY id"), [{id:1,k:1,w:"p"},{id:2,k:2,w:"q"}]);
      assert.deepEqual(await q("SELECT a.id FROM a,b WHERE a.id=b.id AND a.k=b.k ORDER BY a.id"), [{id:1},{id:2}]);
    } finally { await c.end(); }
  }));

test("schema fixtures and information_schema metadata", () =>
  withServer(async (server) => {
    const c = await server.connect();
    const q = async (sql) => (await c.query(sql))[0];
    try {
      await q("CREATE SCHEMA IF NOT EXISTS fixture");
      assert.match(JSON.stringify(await q("SHOW SCHEMAS")), /fixture/);
      await q("CREATE TABLE fixture.audit (id INT, ts DATETIME(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3)) ROW_FORMAT=COMPRESSED");
      await q("INSERT INTO fixture.audit VALUES (1, '2000-01-01 00:00:00.000')");
      await q("UPDATE fixture.audit SET id=id");
      assert.match(JSON.stringify(await q("SELECT ts FROM fixture.audit")), /2000-01-01/);
      await q("UPDATE fixture.audit SET id=2, ts=ts");
      assert.match(JSON.stringify(await q("SELECT ts FROM fixture.audit")), /2000-01-01/);
      await q("UPDATE fixture.audit SET id=3");
      assert.doesNotMatch(JSON.stringify(await q("SELECT ts FROM fixture.audit")), /2000-01-01/);
      const rows = await q("SELECT c.COLUMN_DEFAULT AS d,c.EXTRA AS e,t.ROW_FORMAT AS f,m.CHARACTER_SET_NAME AS cs FROM information_schema.TABLES t JOIN information_schema.COLUMNS c ON t.TABLE_SCHEMA=c.TABLE_SCHEMA AND t.TABLE_NAME=c.TABLE_NAME JOIN information_schema.COLLATION_CHARACTER_SET_APPLICABILITY m ON m.COLLATION_NAME=t.TABLE_COLLATION WHERE t.TABLE_SCHEMA='fixture' AND c.COLUMN_NAME='ts'");
      assert.equal(rows[0].d, "CURRENT_TIMESTAMP(3)");
      assert.equal(rows[0].e, "DEFAULT_GENERATED on update CURRENT_TIMESTAMP(3)");
      assert.equal(rows[0].f, "Compressed");
      assert.equal(rows[0].cs, "utf8mb4");
      await q("DROP SCHEMA IF EXISTS fixture");
    } finally { await c.end(); }
  }));

test("session timeout isolation and persisted settings across connections", () =>
  withServer(async (server) => {
    const other = await server.connect();
    try {
      await server.query("SET SESSION max_execution_time=20000");
      assert.equal((await server.query("SELECT @@max_execution_time AS n"))[0].n, 20000);
      assert.equal((await other.query("SELECT @@session.max_execution_time AS n"))[0][0].n, 0);
      await other.query("SET @@session.max_execution_time=4294967295");
      assert.equal((await other.query("SELECT @@max_execution_time AS n"))[0][0].n, 4294967295);
      await server.query("SET PERSIST max_connections = 500");
      await server.query("SET PERSIST_ONLY max_connections = 200");
      assert.equal((await other.query("SELECT @@global.max_connections AS n"))[0][0].n, 500);
      const sql = "SELECT VARIABLE_VALUE AS v FROM performance_schema.persisted_variables WHERE VARIABLE_NAME='max_connections'";
      assert.deepEqual((await other.query(sql))[0], [{ v: "200" }]);
      await server.query("RESET PERSIST IF EXISTS `max_connections`");
      assert.deepEqual((await other.query(sql))[0], []);
    } finally {
      await other.end();
    }
  }));

test("persisted settings are privileged, atomic and local to the node", () =>
  withCluster(async ({ primary, replicas: [replica] }) => {
    const records = "SELECT VARIABLE_NAME AS k, VARIABLE_VALUE AS v FROM performance_schema.persisted_variables";
    await primary.query("CREATE USER 'viewer'@'%' IDENTIFIED BY 'fixture'");
    await primary.query("GRANT SELECT ON *.* TO 'viewer'@'%'");
    const viewer = await primary.connect({ user: "viewer", password: "fixture" });
    try {
      await primary.query("SET PERSIST max_connections = 500");
      await assert.rejects(primary.query("SET PERSIST max_connections = 0"), { errno: 1231 });
      await assert.rejects(viewer.query("SET PERSIST_ONLY max_connections = 250"), { errno: 3630 });
      await assert.rejects(viewer.query("RESET PERSIST"), { errno: 1227 });
      assert.deepEqual(await primary.query(records), [{ k: "max_connections", v: "500" }]);
      assert.deepEqual(await replica.query(records), []);
      await primary.query("RESET PERSIST max_connections");
      await assert.rejects(primary.query("RESET PERSIST max_connections"), { errno: 3615 });
      assert.deepEqual(await primary.query(records), []);
      assert.deepEqual(await primary.query("SELECT @@global.max_connections AS n"), [{ n: 500 }]);
    } finally {
      await viewer.end();
    }
  }));

test("USING coalesces wildcard keys without hiding qualified right columns", () =>
  withServer(async (server) => {
    await server.query("CREATE TABLE l(x INT, id INT, k INT)");
    await server.query("CREATE TABLE r(y INT, id INT, k INT)");
    await server.query("INSERT INTO l VALUES (10, 1, 2)");
    const sql = " FROM l LEFT JOIN r USING (k, id)";
    assert.deepEqual(Object.entries((await server.query("SELECT *" + sql))[0]), [
      ["id", 1], ["k", 2], ["x", 10], ["y", null],
    ]);
    assert.deepEqual(await server.query("SELECT r.*" + sql), [{ y: null, id: null, k: null }]);
    await assert.rejects(server.query("SELECT * FROM l JOIN r USING (id, id)"), { errno: 1060 });
  }));

test("schema validation joins keep columns without an index", () =>
  withServer(async (server) => {
    await server.query("CREATE SCHEMA s");
    await server.query("ALTER SCHEMA s DEFAULT COLLATE utf8mb4_bin");
    assert.match((await server.query("SHOW CREATE SCHEMA s"))[0]["Create Database"], /utf8mb4_bin/);
    await server.query("CREATE TABLE s.items(id INT PRIMARY KEY, k INT)");
    const rows = await server.query(`
      SELECT c.COLUMN_NAME AS col, st.INDEX_NAME AS idx, tc.CONSTRAINT_TYPE AS kind
      FROM information_schema.COLUMNS c
      LEFT JOIN information_schema.STATISTICS st
        ON st.TABLE_SCHEMA=c.TABLE_SCHEMA AND st.TABLE_NAME=c.TABLE_NAME
        AND st.COLUMN_NAME=c.COLUMN_NAME AND st.INDEX_NAME='PRIMARY'
      LEFT JOIN information_schema.TABLE_CONSTRAINTS tc
        ON tc.TABLE_SCHEMA=st.TABLE_SCHEMA AND tc.TABLE_NAME=st.TABLE_NAME
        AND tc.CONSTRAINT_NAME=st.INDEX_NAME AND tc.CONSTRAINT_TYPE='PRIMARY KEY'
      WHERE c.TABLE_SCHEMA='s' ORDER BY c.COLUMN_NAME`);
    assert.deepEqual(rows, [
      { col: "id", idx: "PRIMARY", kind: "PRIMARY KEY" },
      { col: "k", idx: null, kind: null },
    ]);
  }));

test("password authentication requires a client that supports the SHA-2 switch", () =>
  withServer(async (server) => {
    // Refuse the requested plugin on the client, without changing server policy.
    const authPlugins = {
      caching_sha2_password: () => async () => {
        throw new Error("Unsupported caching_sha2_password");
      },
    };
    await assert.rejects(server.connect({ authPlugins }), {
      code: "AUTH_SWITCH_PLUGIN_ERROR",
      message: "Unsupported caching_sha2_password",
    });
    assert.deepEqual(await server.query("SELECT 1 AS n"), [{ n: 1 }]);
  }));

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  test(version + " schema validation batch and read-only privilege precedence", () =>
    withServer(async (server) => {
      await assert.rejects(server.connect({ flags: "-PLUGIN_AUTH" }), {
        errno: 1251, sqlState: "08004",
      });
      const admin = await server.connect({ multipleStatements: true });
      try {
        const [results] = await admin.query(`
          CREATE SCHEMA validation;
          CREATE TABLE validation.t (
            id INT PRIMARY KEY,
            changed TIMESTAMP DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP
          ) ROW_FORMAT=COMPRESSED;
          INSERT INTO validation.t(id) VALUES (1);
          SELECT c.COLUMN_DEFAULT AS d, t.ROW_FORMAT AS f
          FROM information_schema.TABLES t
          JOIN information_schema.COLUMNS c
            ON t.TABLE_SCHEMA=c.TABLE_SCHEMA AND t.TABLE_NAME=c.TABLE_NAME
          WHERE t.TABLE_SCHEMA='validation' AND c.COLUMN_NAME='changed';
          CREATE USER 'reader'@'%' IDENTIFIED BY 'fixture';
          GRANT SELECT, INSERT ON validation.t TO 'reader'@'%';
        `);
        assert.deepEqual(results[3], [{ d: "CURRENT_TIMESTAMP", f: "Compressed" }]);
        const reader = await server.connect({ user: "reader", password: "fixture", database: "validation" });
        try {
          const update = "UPDATE validation.t SET id=id+1";
          await assert.rejects(reader.query(update), { errno: 1142, sqlState: "42000" });
          await admin.query("SET GLOBAL read_only=ON");
          await assert.rejects(reader.query(update), { errno: 1290, sqlState: "HY000" });
        } finally {
          await reader.end();
        }
      } finally {
        await admin.end();
      }
    }, { version }));
}

test("a three-session deadlock rolls back the lightest participant and keeps an outside waiter", () =>
  withServer(async server => {
    await server.query("CREATE TABLE cycle_t(id INT PRIMARY KEY,n INT)");
    await server.query("INSERT INTO cycle_t VALUES(1,0),(2,0),(3,0),(4,0),(5,0)");
    const clients = await Promise.all(Array.from({length:4}, () => server.connect()));
    const [a,b,c,other] = clients;
    async function waitFor(client) {
      for (let i=0; i<100; i++) {
        const rows = await server.query(
          "SELECT BLOCKING_THREAD_ID FROM performance_schema.data_lock_waits WHERE REQUESTING_THREAD_ID="+client.threadId
        );
        if (rows.length) return;
        await new Promise(resolve => setTimeout(resolve,10));
      }
      throw Error("Expected a blocked statement");
    }
    async function attempt(client,id) {
      try {
        await client.execute("UPDATE cycle_t SET n=n+10 WHERE id=?", [id]);
        await client.commit();
        return "committed";
      } catch (e) {
        return [e.errno,e.sqlState];
      }
    }
    try {
      for (const client of clients) {
        await client.query("SET innodb_lock_wait_timeout=4");
        await client.beginTransaction();
      }
      await a.query("UPDATE cycle_t SET n=1 WHERE id IN (1,4)");
      await b.query("UPDATE cycle_t SET n=2 WHERE id=2");
      await c.query("UPDATE cycle_t SET n=3 WHERE id IN (3,5)");
      const outside = attempt(other,1);
      await waitFor(other);
      const first = attempt(a,2);
      await waitFor(a);
      const middle = attempt(b,3);
      await waitFor(b);
      const last = attempt(c,1);
      assert.deepEqual(await Promise.all([outside,first,middle,last]),
        ["committed","committed",[1213,"40001"],"committed"]);
      assert.deepEqual((await b.query("SHOW WARNINGS"))[0].map(r=>[r.Level,r.Code]),[["Error",1213]]);
      assert.deepEqual(await server.query("SELECT n FROM cycle_t ORDER BY id"),[{n:21},{n:10},{n:3},{n:1},{n:3}]);
      assert.deepEqual(await server.query("SELECT * FROM performance_schema.data_lock_waits"),[]);
      await b.execute("UPDATE cycle_t SET n=n+10 WHERE id=?", [3]);
      assert.deepEqual(await server.query("SELECT n FROM cycle_t WHERE id=3"),[{n:13}]);
    } finally {
      await Promise.allSettled(clients.map(c=>c.end()));
    }
  }));

test("lock monitoring lists both readers and follows the remaining reader after release", () =>
  withServer(async server => {
    const clients=await Promise.all(Array.from({length:4},()=>server.connect()));
    try {
      await sharedBlockers(...clients);
      await server.query("CREATE USER 'unprivileged'@'%'");
      const reader=await server.connect({user:"unprivileged",password:"",database:undefined});
      try {
        await assert.rejects(reader.query("SELECT * FROM performance_schema.data_lock_waits"),
          {errno:1142,sqlState:"42000"});
      } finally { await reader.end(); }
    } finally {
      await Promise.allSettled(clients.map(c=>c.end()));
    }
  }));

test("foreign key checks are session-local during a shared import", () =>
  withServer(async (server) => {
    const loader = await server.connect();
    const reader = await server.connect();
    try {
      await loader.query("CREATE TABLE owners(id INT PRIMARY KEY)");
      await loader.query("CREATE TABLE items(id INT PRIMARY KEY, pid INT, FOREIGN KEY(pid) REFERENCES owners(id))");
      await loader.query("SET foreign_key_checks=OFF");
      await loader.query("INSERT INTO items VALUES(1,42)");
      await assert.rejects(reader.query("INSERT INTO items VALUES(2,42)"), {errno:1452});
      await reader.query("INSERT INTO owners VALUES(7)");
      await reader.execute("INSERT INTO items VALUES(?,?)", [2,7]);
      await loader.query("SET foreign_key_checks=ON");
      await assert.rejects(loader.query("DELETE FROM owners"), {errno:1451});
      assert.deepEqual((await reader.query("SELECT * FROM items ORDER BY id"))[0],
        [{id:1,pid:42}, {id:2,pid:7}]);
    } finally {
      await Promise.all([loader.end(),reader.end()]);
    }
  }));

test("mysql2 rebinds all import parameters together", () =>
  withServer(async (server) => {
    const c = await server.connect();
    try {
      const sql = "SET foreign_key_checks=?, unique_checks=?";
      const state = async () => (await c.query("SELECT @@foreign_key_checks AS f, @@unique_checks AS u"))[0];
      await c.execute(sql, [false, "ON"]);
      assert.equal((await c.execute(sql, ["ON", "ON"]))[0].warningStatus, 1);
      assert.deepEqual(await state(), [{ f: 0, u: 1 }]);
      assert.equal((await c.execute(sql, ["ON", false]))[0].warningStatus, 0);
      assert.deepEqual(await state(), [{ f: 1, u: 0 }]);
      await assert.rejects(c.execute(sql, [false, 1]), { errno: 1232 });
      assert.deepEqual(await state(), [{ f: 1, u: 0 }]);
      c.unprepare(sql);
      await c.execute(sql, [true, true]);
      assert.deepEqual(await state(), [{ f: 1, u: 1 }]);
    } finally {
      await c.end();
    }
  }));

test("global time zones stay local to each node and a successful SET clears stale diagnostics", () =>
  withCluster(async cluster => {
    const { primary, replicas: [replica] } = cluster;
    const client = await primary.connect();
    try {
      await assert.rejects(client.query("SET GLOBAL time_zone='+14:01'"), {errno:1298});
      const [ok] = await client.execute("SET GLOBAL time_zone=?",["+3:30"]);
      assert.equal(ok.warningStatus,0);
      const sql = "SELECT @@global.time_zone AS g, @@session.time_zone AS s";
      assert.deepEqual((await client.query(sql))[0],[{g:"+03:30",s:"SYSTEM"}]);
      await client.reset();
      assert.deepEqual((await client.query(sql))[0],[{g:"+03:30",s:"+03:30"}]);
      await primary.query("CREATE TABLE zone_marker(id INT)");
      await primary.query("INSERT INTO zone_marker VALUES(1)");
      await cluster.waitForReplication();
      assert.deepEqual(await replica.query("SELECT * FROM zone_marker"),[{id:1}]);
      assert.deepEqual(await replica.query(sql),[{g:"SYSTEM",s:"SYSTEM"}]);
    } finally {
      await client.end();
    }
  }));

test("restart restores node-local settings and preserves cluster identities", () =>
  withCluster(async ({ primary, replicas: [replica] }) => {
    const identity = "SELECT @@server_uuid AS uuid, @@server_id AS id, @@port AS port";
    const settings = "SELECT @@read_only AS ro, @@super_read_only AS sro, @@time_zone AS tz";
    const before = await Promise.all([primary.query(identity), replica.query(identity)]);
    await primary.query("SET PERSIST_ONLY time_zone='+2:00'");
    await replica.query("SET GLOBAL super_read_only=OFF");
    await replica.query("SET GLOBAL read_only=OFF");
    await replica.query("SET PERSIST_ONLY time_zone='Asia/Kathmandu'");
    await primary.restart();
    await replica.restart();
    assert.deepEqual(await primary.query(identity), before[0]);
    assert.deepEqual(await replica.query(identity), before[1]);
    assert.deepEqual(await primary.query(settings), [{ro:0,sro:0,tz:"+02:00"}]);
    assert.deepEqual(await replica.query(settings), [{ro:1,sro:1,tz:"Asia/Kathmandu"}]);
  }));

test("standalone persisted globals survive process exit and failed writes", async () => {
  const { mkdtemp, rename, writeFile, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const parent = await mkdtemp(join(tmpdir(), "mylitedb-globals-"));
  const dir = await mkdtemp(join(parent, "settings-"));
  const options = { executable, persistedGlobalsDir: dir };
  const sql = "SELECT @@global.max_connections AS n, @@time_zone AS tz";
  try {
    let pid;
    await withServer(async server => {
      pid = server.pid;
      await assert.rejects(MyLiteDBServer.start(options), /Cannot lock/);
      await server.query("SET PERSIST max_connections=177");
      await server.query("SET PERSIST_ONLY time_zone='+5:45'");
      await server.query("SET GLOBAL max_connections=198");
      assert.deepEqual(await server.query(sql), [{n:198,tz:"SYSTEM"}]);
      // Move only our private directory to simulate an unavailable destination.
      if (process.platform !== "win32") {
        await rename(dir, join(parent, "away"));
        try {
          await assert.rejects(server.query("SET PERSIST max_connections=220"), /Failed to persist/);
          await assert.rejects(server.query("RESET PERSIST"), /Failed to persist/);
          assert.deepEqual(await server.query(sql), [{n:198,tz:"SYSTEM"}]);
          assert.deepEqual(await server.query("SELECT VARIABLE_VALUE AS v FROM performance_schema.persisted_variables WHERE VARIABLE_NAME='max_connections'"), [{v:"177"}]);
        } finally { await rename(join(parent, "away"), dir); }
      }
    }, options);
    await withServer(async server => {
      assert.notEqual(server.pid, pid);
      assert.deepEqual(await server.query(sql), [{n:177,tz:"+05:45"}]);
      assert.deepEqual(await server.query("SELECT n FROM startup_values"), [{n:177}]);
      await server.query("RESET PERSIST IF EXISTS time_zone");
    }, { ...options, initSql: "CREATE TABLE startup_values(n INT); INSERT INTO startup_values SELECT @@global.max_connections" });
    await withServer(async server => {
      assert.deepEqual(await server.query(sql), [{n:177,tz:"SYSTEM"}]);
      await server.query("RESET PERSIST");
    }, options);
    await withServer(async server => {
      assert.deepEqual(await server.query(sql), [{n:151,tz:"SYSTEM"}]);
    }, options);
    for (const data of ["{", '{"max_connections":"0"}', '{"server_uuid":"bad"}']) {
      await writeFile(join(dir, "mylitedb-globals-v1.json"), data);
      await assert.rejects(MyLiteDBServer.start(options), /Cannot load/);
    }
  } finally { await rm(parent, {recursive:true,force:true}); }
});

test("standalone dataDir restores typed rows, DDL, indexes and committed boundaries", async () => {
  const { mkdtemp, rename, writeFile, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const parent = await mkdtemp(join(tmpdir(), "mylitedb-data-"));
  const dataDir = await mkdtemp(join(parent, "tables-"));
  const options = { executable, dataDir, version:"8.4", database:"shop",
    initSql:"CREATE TABLE goods(id INT PRIMARY KEY AUTO_INCREMENT, name VARCHAR(30) UNIQUE, price DECIMAL(12,2), payload VARBINARY(16), dt TIMESTAMP NULL)" };
  const sql = "SELECT * FROM goods ORDER BY id";
  let expected;
  try {
    await withServer(async server => {
      await assert.rejects(MyLiteDBServer.start(options), /Cannot lock/);
      await server.query("INSERT INTO goods(name,price,payload,dt) VALUES ('café',123.45,X'00FF','2024-01-02 03:04:05'),('gone',NULL,NULL,NULL)");
      await server.query("ALTER TABLE goods ADD COLUMN quantity INT DEFAULT 2");
      await server.query("DELETE FROM goods WHERE id=2");
      await server.query("BEGIN");
      await server.query("UPDATE goods SET quantity=5 WHERE id=1");
      await server.query("SAVEPOINT a");
      await server.query("DELETE FROM goods");
      await server.query("ROLLBACK TO SAVEPOINT a");
      await server.query("COMMIT");
      expected = await server.query(sql);
      assert.equal(expected[0].quantity, 5);
      await server.query("BEGIN");
      await server.query("DELETE FROM goods");
    }, options);
    await withServer(async server => {
      assert.deepEqual(await server.query(sql), expected);
      await assert.rejects(server.query("INSERT INTO goods(name) VALUES ('café')"), {errno:1062});
      await server.query("INSERT INTO goods(name) VALUES ('fresh')");
      assert.equal((await server.query(sql))[1].id, 3);
      await server.query("CREATE DATABASE otherdb");
      await server.query("CREATE TABLE otherdb.notes(id INT PRIMARY KEY)");
      await server.query("SET SESSION sql_log_bin=0");
      await server.query("INSERT INTO otherdb.notes VALUES(42)");
      if (process.platform !== "win32") {
        const history = "SELECT @@global.gtid_executed AS ids, @@global.gtid_purged AS purged";
        const before = await server.query(history);
        await rename(dataDir, join(parent, "away"));
        try {
          await assert.rejects(server.query("DELETE FROM goods"), /Failed to save/);
          await assert.rejects(server.query("RESET BINARY LOGS AND GTIDS"), /Failed to save/);
          assert.deepEqual(await server.query(history), before);
          assert.equal((await server.query(sql)).length, 2);
        } finally { await rename(join(parent, "away"), dataDir); }
      }
    }, options);
    await withServer(async server => {
      assert.equal((await server.query(sql)).length, 2);
      assert.deepEqual(await server.query("SELECT * FROM otherdb.notes"), [{id:42}]);
    }, options);
    await assert.rejects(MyLiteDBServer.start({...options,version:"9.7"}), /incompatible release/);
    await writeFile(join(dataDir, "mylitedb-tables-v1.json"), "broken");
    await assert.rejects(MyLiteDBServer.start(options), /Invalid table snapshot/);
  } finally { await rm(parent, {recursive:true,force:true}); }
});

test("dataDir snapshots exclude another session's uncommitted changes", async () => {
  const { mkdtemp, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(), "mylitedb-isolation-"));
  try {
    await withServer(async server => {
      await server.query("CREATE TABLE parent(id INT PRIMARY KEY)");
      await server.query("CREATE TABLE child(id INT PRIMARY KEY, p INT, FOREIGN KEY(p) REFERENCES parent(id))");
      await server.query("INSERT INTO parent VALUES(1),(2)");
      await server.query("CREATE VIEW v AS SELECT id FROM parent");
      const pending = await server.connect();
      try {
        await pending.query("BEGIN");
        await pending.query("INSERT INTO child VALUES(10,1)");
        await server.query("INSERT INTO child VALUES(20,2)");
      } finally { await pending.end(); }
    }, { dataDir });
    await withServer(async server => {
      assert.deepEqual(await server.query("SELECT * FROM v ORDER BY id"), [{id:1},{id:2}]);
      assert.deepEqual(await server.query("SELECT * FROM child"), [{id:20,p:2}]);
      await assert.rejects(server.query("DELETE FROM parent WHERE id=2"), {errno:1451});
      await assert.rejects(server.query("INSERT INTO child VALUES(30,3)"), {errno:1452});
      await server.query("DELETE FROM parent WHERE id=1");
    }, { dataDir });
  } finally { await rm(dataDir, {recursive:true,force:true}); }
});

test("dataDir restores UUID, tagged and sparse GTIDs, purged seeds and explicit resets", async () => {
  const { mkdtemp, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(), "mylitedb-gtid-"));
  const options = {dataDir, binlog:true, version:"8.4"};
  const source = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
  const read = async s => (await s.query("SELECT @@server_uuid AS uuid, @@global.gtid_executed AS ids, @@global.gtid_purged AS purged"))[0];
  let expected;
  try {
    await withServer(async server => {
      await server.query("CREATE TABLE log_rows(id INT PRIMARY KEY)");
      await server.query("SET GTID_NEXT='AUTOMATIC:blue'");
      await server.query("INSERT INTO log_rows VALUES(1)");
      await server.query("SET GTID_NEXT='AUTOMATIC'");
      await server.query("SET SESSION sql_log_bin=0");
      await server.query("INSERT INTO log_rows VALUES(2)");
      await server.query("SET SESSION sql_log_bin=1");
      await server.query("SET GTID_NEXT='"+source+":feed:7'");
      await server.query("INSERT INTO log_rows VALUES(3)");
      await server.query("SET GTID_NEXT='AUTOMATIC'");
      await server.query("SET GLOBAL gtid_purged='+"+source+":1-4'");
      expected = await read(server);
      assert.ok(expected.ids.includes(expected.uuid+":1:blue:1"), expected.ids);
      assert.ok(expected.ids.includes(source+":1-4:feed:7"), expected.ids);
    },options);
    await withServer(async server => {
      assert.deepEqual(await read(server), expected);
      await withServer(async replica => {
        await replica.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1', SOURCE_PORT=?, SOURCE_USER=?, SOURCE_PASSWORD=?, SOURCE_AUTO_POSITION=1", [server.port, server.connectionOptions.user, server.connectionOptions.password]);
        await replica.query("START REPLICA");
        const [status] = await replica.query("SHOW REPLICA STATUS");
        assert.equal(status.Last_IO_Errno, 13114);
        assert.equal(status.Replica_IO_Running, "No");
      }, {version:"8.4"});
      await server.query("SET GTID_NEXT='"+source+":feed:7'");
      await server.query("INSERT INTO log_rows VALUES(4)");
      await server.query("SET GTID_NEXT='AUTOMATIC'");
      await server.query("INSERT INTO log_rows VALUES(5)");
      assert.deepEqual(await server.query("SELECT id FROM log_rows ORDER BY id"), [{id:1},{id:2},{id:3},{id:5}]);
      const next = await read(server);
      assert.ok(next.ids.includes(expected.uuid+":1-2:blue:1"),next.ids);
      assert.equal(next.purged,expected.purged);
      await server.query("RESET BINARY LOGS AND GTIDS");
    },options);
    await withServer(async server => {
      assert.deepEqual(await read(server), {uuid:expected.uuid,ids:"",purged:""});
      await server.query("INSERT INTO log_rows VALUES(6)");
      assert.equal((await read(server)).ids,expected.uuid+":1");
    },options);
  } finally { await rm(dataDir,{recursive:true,force:true}); }
});

test("dataDir keeps SQL account policies, grants and nested roles across processes", async () => {
  const { mkdtemp, readFile, rename, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const parent = await mkdtemp(join(tmpdir(),"mylitedb-accounts-"));
  const dataDir = await mkdtemp(join(parent,"data-"));
  const options = {executable, dataDir, version:"8.4", database:"app",
    initSql:"CREATE TABLE notes(id INT PRIMARY KEY, private_value INT); INSERT INTO notes VALUES(1,9)"};
  const user = "worker";
  const password = randomBytes(16).toString("hex");
  const replacement = randomBytes(16).toString("hex");
  const grants = "SHOW GRANTS FOR 'worker'@'%'";
  let initial;
  try {
    await withServer(async server=>{
      await server.query("CREATE ROLE 'readers','team'");
      await server.query("CREATE USER 'worker'@'%' IDENTIFIED BY ? WITH MAX_USER_CONNECTIONS 1",[password]);
      await server.query("GRANT SELECT(id) ON app.notes TO 'readers'");
      await server.query("GRANT 'readers' TO 'team'");
      await server.query("GRANT 'team' TO 'worker'@'%' WITH ADMIN OPTION");
      await server.query("SET DEFAULT ROLE ALL TO 'worker'@'%'");
      await server.query("CREATE USER 'secure' IDENTIFIED BY ? REQUIRE SSL",[password]);
      await server.query("CREATE USER 'frozen' IDENTIFIED BY ? ACCOUNT LOCK",[password]);
      initial = await server.query(grants);
      await server.query("INSERT INTO notes VALUES(2,8)");
      assert.ok(!(await readFile(join(dataDir,"mylitedb-tables-v1.json"),"utf8")).includes(password));
    },options);
    await assert.rejects(withServer(async()=>{}, {...options,user:"worker"}), /Invalid table snapshot/);
    await withServer(async server=>{
      assert.deepEqual(await server.query(grants),initial);
      await assert.rejects(server.connect({user,password:"wrong"}),{errno:1045});
      await assert.rejects(server.connect({user:"secure",password}),{errno:1045});
      await assert.rejects(server.connect({user:"frozen",password}),{errno:3118});
      const conn=await server.connect({user,password});
      try {
        assert.deepEqual((await conn.query("SELECT id FROM notes ORDER BY id"))[0],[{id:1},{id:2}]);
        await assert.rejects(conn.query("SELECT private_value FROM notes"),{errno:1143});
        await assert.rejects(server.connect({user,password}),{errno:1226});
      } finally {await conn.end();}
      if(process.platform!=="win32"){
        const away=join(parent,"away");
        await rename(dataDir,away);
        try {
          await assert.rejects(server.query("DROP USER 'worker'@'%'"),/Failed to save/);
          assert.deepEqual(await server.query(grants),initial);
        } finally {await rename(away,dataDir);}
      }
      await server.query("SET SESSION sql_log_bin=0");
      await server.query("ALTER USER 'worker'@'%' IDENTIFIED BY ?",[replacement]);
      await server.query("REVOKE 'readers' FROM 'team'");
      await server.query("DROP USER 'frozen'");
    },options);
    await withServer(async server=>{
      await assert.rejects(server.connect({user,password}),{errno:1045});
      await assert.rejects(server.connect({user:"frozen",password}),{errno:1045});
      const conn=await server.connect({user,password:replacement,database:undefined});
      try {await assert.rejects(conn.query("SELECT id FROM app.notes"),{errno:1142});}
      finally {await conn.end();}
    },options);
  } finally {await rm(parent,{recursive:true,force:true});}
});

test("view definer diagnostics survive rename, drop and recreate", () =>
  withServer(async server => {
    const account = "'view_definer_diag'@'localhost'";
    const renamed = "'view_definer_diag_new'@'localhost'";
    const warning = [{
      Level: "Warning",
      Code: 4005,
      Message: "User 'view_definer_diag'@'localhost' is referenced as a definer account in a view.",
    }];
    const admin = await server.connect();
    try {
      await admin.query("CREATE TABLE definer_diag_base(id INT)");
      await admin.query("CREATE USER " + account);
      await admin.query("CREATE DEFINER=" + account + " VIEW definer_diag_a AS SELECT id FROM definer_diag_base");
      await admin.query("CREATE DEFINER=" + account + " VIEW definer_diag_b AS SELECT id FROM definer_diag_base");

      await admin.query("RENAME USER " + account + " TO " + renamed);
      assert.deepEqual((await admin.query("SHOW WARNINGS"))[0], warning);
      await admin.query("RENAME USER " + renamed + " TO " + account);
      assert.deepEqual((await admin.query("SHOW WARNINGS"))[0], warning);
      await admin.query("DROP USER " + account);
      assert.deepEqual((await admin.query("SHOW WARNINGS"))[0], warning);
      await admin.query("CREATE USER " + account);
      assert.deepEqual((await admin.query("SHOW WARNINGS"))[0], warning);

      await admin.query("DROP VIEW definer_diag_a");
      await admin.query("DROP VIEW definer_diag_b");
      await admin.query("DROP USER " + account);
      await admin.query("DROP TABLE definer_diag_base");
    } finally {
      await admin.end();
    }
  }));

test("dataDir restores nested view checks and definer permissions", async () => {
  const {mkdtemp,rm} = await import("node:fs/promises");
  const {tmpdir} = await import("node:os");
  const {join} = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(),"mylitedb-views-"));
  const opts = {executable, dataDir, database:"app"};
  try {
    await withServer(async server=>{
      await server.query("CREATE TABLE measurements(id INT PRIMARY KEY,n INT)");
      await server.query("CREATE VIEW positive AS SELECT * FROM measurements WHERE n>0");
      await server.query("CREATE VIEW bounded AS SELECT * FROM positive WHERE n<5 WITH LOCAL CHECK OPTION");
      await server.query("CREATE USER 'viewer'@'localhost'");
      await server.query("GRANT SELECT ON app.measurements TO 'viewer'@'localhost'");
      await server.query("CREATE DEFINER='viewer'@'localhost' VIEW exposed AS SELECT id FROM measurements");
      await server.query("REVOKE SELECT ON app.measurements FROM 'viewer'@'localhost'");
    },opts);
    await withServer(async server=>{
      await assert.rejects(server.query("SELECT * FROM exposed"),{errno:1356});
      await server.query("INSERT INTO bounded VALUES(1,-1)");
      await assert.rejects(server.query("INSERT INTO bounded VALUES(2,8)"),{errno:1369});
      await server.query("ALTER VIEW bounded AS SELECT * FROM positive WHERE n<5 WITH CASCADED CHECK OPTION");
      await server.query("ALTER SQL SECURITY INVOKER VIEW exposed AS SELECT id FROM measurements");
    },opts);
    await withServer(async server=>{
      await assert.rejects(server.query("INSERT INTO bounded VALUES(2,-1)"),{errno:1369});
      assert.deepEqual(await server.query("SELECT * FROM exposed"),[{id:1}]);
      await server.query("DROP VIEW exposed");
    },opts);
    await withServer(async server=>{
      await assert.rejects(server.query("SELECT * FROM exposed"),{errno:1146});
    },opts);
  } finally {await rm(dataDir,{recursive:true,force:true});}
});

test("dataDir saves a routine with its creator grants and prunes grants on drop", async () => {
  const {mkdtemp,rm} = await import("node:fs/promises");
  const {tmpdir} = await import("node:os");
  const {join} = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(),"mylitedb-routines-"));
  const opts = {executable, dataDir};
  const login = {user:"writer",password:""};
  const create = "CREATE PROCEDURE report_value() SELECT 12 AS n";
  try {
    await withServer(async server=>{
      await server.query("CREATE USER 'writer'@'localhost'");
      await server.query("GRANT CREATE ROUTINE ON ddl_test.* TO 'writer'@'localhost'");
      const writer = await server.connect(login);
      try {await writer.query(create);} finally {await writer.end();}
    },opts);
    await withServer(async server=>{
      const writer = await server.connect(login);
      try {
        assert.deepEqual((await writer.query("CALL report_value()"))[0][0],[{n:12}]);
        await writer.query("DROP PROCEDURE report_value");
      } finally {await writer.end();}
    },opts);
    await withServer(async server=>{
      await server.query(create);
      const writer = await server.connect(login);
      try {await assert.rejects(writer.query("CALL report_value()"),{errno:1370});}
      finally {await writer.end();}
    },opts);
  } finally {await rm(dataDir,{recursive:true,force:true});}
});

test("dataDir keeps compound routines, altered characteristics and surviving trigger order", async () => {
  const {mkdtemp,rm} = await import("node:fs/promises");
  const {tmpdir} = await import("node:os");
  const {join} = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(),"mylitedb-compound-"));
  const opts = {executable, dataDir, database:"app",initSql:`
    CREATE TABLE stages(n INT);
    SET sql_mode='NO_AUTO_VALUE_ON_ZERO';
    CREATE FUNCTION twice_qty(n INT) RETURNS INT DETERMINISTIC RETURN n*2;
    SET sql_mode=DEFAULT;
    CREATE PROCEDURE add_qty(q INT) BEGIN DECLARE v INT; SET v=q+1; INSERT INTO stages VALUES(v); END;
    CREATE TRIGGER z BEFORE INSERT ON stages FOR EACH ROW SET NEW.n=NEW.n*10;
    CREATE TRIGGER a BEFORE INSERT ON stages FOR EACH ROW SET NEW.n=NEW.n+1;
    CREATE TRIGGER m BEFORE INSERT ON stages FOR EACH ROW PRECEDES z SET NEW.n=NEW.n+2;
  `};
  const catalog = "SELECT ROUTINE_NAME, SECURITY_TYPE, ROUTINE_COMMENT, SQL_MODE FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA='app' ORDER BY ROUTINE_NAME";
  let before;
  try {
    await withServer(async server=>{
      await server.query("DROP TRIGGER a");
      await server.query("CREATE TRIGGER k BEFORE INSERT ON stages FOR EACH ROW FOLLOWS z SET NEW.n=NEW.n+3");
      await server.query("DROP TRIGGER z");
      await server.query("CREATE TRIGGER x BEFORE INSERT ON stages FOR EACH ROW PRECEDES k SET NEW.n=NEW.n*10");
      await server.query("ALTER PROCEDURE add_qty SQL SECURITY INVOKER COMMENT 'after; change'");
      await server.query("ALTER FUNCTION twice_qty COMMENT 'changed'");
      before = await server.query(catalog);
      assert.equal(before.length,2);
      assert.equal(before[1].SQL_MODE,"NO_AUTO_VALUE_ON_ZERO");
    },opts);
    await withServer(async server=>{
      assert.deepEqual(await server.query(catalog),before);
      assert.deepEqual(await server.query("SELECT twice_qty(3) AS n"),[{n:6}]);
      await server.query("CALL add_qty(1)");
      assert.deepEqual(await server.query("SELECT * FROM stages"),[{n:43}]);
      await server.query("DROP PROCEDURE add_qty");
      await server.query("DROP FUNCTION twice_qty");
      await server.query("ALTER TABLE stages RENAME TO renamed_stages");
    },opts);
    await withServer(async server=>{
      assert.deepEqual(await server.query(catalog),[]);
      await server.query("INSERT INTO renamed_stages VALUES(3)");
      assert.deepEqual(await server.query("SELECT * FROM renamed_stages ORDER BY n"),[{n:43},{n:53}]);
    },opts);
  } finally {await rm(dataDir,{recursive:true,force:true});}
});

test("dataDir restores EXECUTE checks for stored functions in prepared inserts", async () => {
  const {mkdtemp,rm} = await import("node:fs/promises");
  const {tmpdir} = await import("node:os");
  const {join} = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(),"mylitedb-function-"));
  const opts = {executable, dataDir};
  const login = {user:"function_client",password:""};
  const insert = "INSERT INTO result_rows VALUES(twice_qty(?))";
  try {
    await withServer(async server=>{
      await server.query("CREATE TABLE result_rows(n INT)");
      await server.query("CREATE FUNCTION twice_qty(n INT) RETURNS INT DETERMINISTIC RETURN n*2");
      await server.query("CREATE USER 'function_client'@'localhost'");
      await server.query("GRANT INSERT ON ddl_test.result_rows TO 'function_client'@'localhost'");
      const client = await server.connect(login);
      try {await assert.rejects(client.execute(insert,[4]),{errno:1370});}
      finally {await client.end();}
      await server.query("GRANT EXECUTE ON FUNCTION ddl_test.twice_qty TO 'function_client'@'localhost'");
    },opts);
    await withServer(async server=>{
      const client = await server.connect(login);
      try {await client.execute(insert,[6]);} finally {await client.end();}
      assert.deepEqual(await server.query("SELECT * FROM result_rows"),[{n:12}]);
    },opts);
  } finally {await rm(dataDir,{recursive:true,force:true});}
});

test("dataDir preserves scheduler claims, compound event bodies and expiration across restarts", async () => {
  const {mkdtemp,rename,rm} = await import("node:fs/promises");
  const {tmpdir} = await import("node:os");
  const {join} = await import("node:path");
  const parent = await mkdtemp(join(tmpdir(),"mylitedb-event-"));
  const dataDir = await mkdtemp(join(parent,"data-"));
  const opts = {executable,dataDir,binlog:true,database:"jobs"};
  const read = "SELECT n FROM ticks ORDER BY n";
  const catalog = "SELECT EVENT_NAME,STATUS,LAST_EXECUTED IS NOT NULL AS fired FROM information_schema.EVENTS WHERE EVENT_SCHEMA='jobs' ORDER BY EVENT_NAME";
  const enable = "SET GLOBAL event_scheduler=ON";
  const disable = "SET GLOBAL event_scheduler=OFF";
  const pause = ms=>new Promise(resolve=>setTimeout(resolve,ms));
  let initial,completed;
  try {
    await withServer(async server=>{
      await server.query(disable);
      await server.query("CREATE TABLE ticks(n INT)");
      await server.query("SET time_zone='+02:00'");
      await server.query("SET sql_mode='NO_AUTO_VALUE_ON_ZERO'");
      await server.query("CREATE EVENT original ON SCHEDULE EVERY 1 DAY ON COMPLETION PRESERVE COMMENT 'job''s name' DO BEGIN INSERT INTO ticks VALUES(1); INSERT INTO ticks VALUES(2); END");
      await server.query("ALTER EVENT original RENAME TO recurring");
      await server.query("CREATE EVENT once_only ON SCHEDULE AT CURRENT_TIMESTAMP DO INSERT INTO ticks VALUES(3)");
      const admin = await server.connect();
      try {
        const [created] = await admin.query("CREATE EVENT expired ON SCHEDULE EVERY 1 DAY STARTS '2015-01-01' ENDS '2015-01-02' DO INSERT INTO ticks VALUES(4)");
        assert.equal(created.warningStatus, 1);
        const [warnings] = await admin.query("SHOW WARNINGS");
        assert.deepEqual(warnings.map(w => [w.Level, w.Code]), [["Note", 1588]]);
        assert.deepEqual((await admin.query(catalog))[0].map(row => row.EVENT_NAME), ["once_only", "recurring"]);
      } finally {
        await admin.end();
      }
      initial = await server.query("SHOW CREATE EVENT recurring");
    },opts);
    await withServer(async server=>{
      await server.query(disable);
      assert.deepEqual(await server.query("SHOW CREATE EVENT recurring"),initial);
      const waiting = await server.query(catalog);
      assert.deepEqual(waiting, [
        {EVENT_NAME:"once_only",STATUS:"ENABLED",fired:0},
        {EVENT_NAME:"recurring",STATUS:"ENABLED",fired:0},
      ]);
      if (process.platform!=="win32") {
        const away = join(parent,"away");
        await rename(dataDir,away);
        try {
          await server.query(enable);
          await pause(350);
          await server.query(disable);
          assert.deepEqual(await server.query(catalog),waiting);
          assert.deepEqual(await server.query(read),[]);
        } finally {await rename(away,dataDir);}
      }
      await server.query(enable);
      const until=Date.now()+6000;
      while(Date.now()<until && (await server.query(read)).length<3) await pause(75);
      assert.deepEqual(await server.query(read),[{n:1},{n:2},{n:3}]);
      completed = await server.query(catalog);
      assert.deepEqual(completed,[{EVENT_NAME:"recurring",STATUS:"ENABLED",fired:1}]);
    },opts);
    await withServer(async server=>{
      await server.query(enable);
      await pause(350);
      assert.deepEqual(await server.query(catalog),completed);
      assert.deepEqual(await server.query(read),[{n:1},{n:2},{n:3}]);
      await server.query("DROP EVENT recurring");
    },opts);
    await withServer(async server=>assert.deepEqual(await server.query(catalog),[]),opts);
  } finally {await rm(parent,{recursive:true,force:true});}
});

test("dataDir preserves resolved event schedule expressions across reopen", async () => {
  const { mkdtemp, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(), "mylitedb-event-schedules-"));
  const options = { executable, dataDir, database: "jobs" };
  let initial;
  try {
    await withServer(async server => {
      await server.query("SET GLOBAL event_scheduler=OFF");
      await server.query("CREATE EVENT schedule_at ON SCHEDULE AT '2036-01-31' + INTERVAL 1 MONTH + INTERVAL 1 HOUR DISABLE DO SELECT 1");
      await server.query("CREATE EVENT schedule_range ON SCHEDULE EVERY 1 DAY STARTS '2036-01-31' + INTERVAL 1 MONTH + INTERVAL 1 HOUR ENDS '2036-03-31' - INTERVAL 1 DAY DISABLE DO SELECT 2");
      initial = await Promise.all([
        server.query("SHOW CREATE EVENT schedule_at"),
        server.query("SHOW CREATE EVENT schedule_range"),
      ]);
      assert.match(initial[0][0]["Create Event"], /2036-02-29 01:00:00/);
      assert.match(initial[1][0]["Create Event"], /2036-03-30 00:00:00/);
    }, options);
    await withServer(async server => {
      await server.query("SET GLOBAL event_scheduler=OFF");
      assert.deepEqual(await Promise.all([
        server.query("SHOW CREATE EVENT schedule_at"),
        server.query("SHOW CREATE EVENT schedule_range"),
      ]), initial);
      assert.deepEqual(await server.query("SELECT EVENT_NAME, STATUS FROM information_schema.EVENTS WHERE EVENT_SCHEMA='jobs' ORDER BY EVENT_NAME"), [
        { EVENT_NAME: "schedule_at", STATUS: "DISABLED" },
        { EVENT_NAME: "schedule_range", STATUS: "DISABLED" },
      ]);
      await server.query("DROP EVENT schedule_at");
      await server.query("DROP EVENT schedule_range");
    }, options);
  } finally {
    await rm(dataDir, { recursive: true, force: true });
  }
});


test("ALTER EVENT rejects oversized WEEK recurrence and accepts a valid update", async () => {
  await withServer(async server => {
    await server.query("SET GLOBAL event_scheduler=OFF");
    await server.query("CREATE EVENT week_limit ON SCHEDULE EVERY 1 WEEK DISABLE DO SELECT 1");
    await assert.rejects(
      server.query("ALTER EVENT week_limit ON SCHEDULE EVERY 306783379 WEEK"),
      { errno: 1542, sqlState: "HY000" },
    );
    assert.deepEqual(await server.query("SELECT INTERVAL_VALUE, INTERVAL_FIELD, STATUS FROM information_schema.EVENTS WHERE EVENT_NAME='week_limit'"), [
      { INTERVAL_VALUE: "1", INTERVAL_FIELD: "WEEK", STATUS: "DISABLED" },
    ]);
    await server.query("ALTER EVENT week_limit ON SCHEDULE EVERY 2 WEEK DISABLE");
    assert.deepEqual(await server.query("SELECT INTERVAL_VALUE, INTERVAL_FIELD, STATUS FROM information_schema.EVENTS WHERE EVENT_NAME='week_limit'"), [
      { INTERVAL_VALUE: "2", INTERVAL_FIELD: "WEEK", STATUS: "DISABLED" },
    ]);
    await server.query("DROP EVENT week_limit");
  });
});

test("ALTER EVENT replaces simple interval with compound and keeps it on failure", async () => {
  await withServer(async server => {
    await server.query("SET GLOBAL event_scheduler=OFF");
    await server.query("CREATE EVENT alter_compound ON SCHEDULE EVERY 2 DAY DISABLE DO SELECT 1");
    const create = () => server.query("SHOW CREATE EVENT alter_compound");
    const metadata = () => server.query("SELECT EVENT_NAME, INTERVAL_VALUE, INTERVAL_FIELD, STATUS FROM information_schema.EVENTS WHERE EVENT_NAME='alter_compound'");
    await server.query("ALTER EVENT alter_compound ON SCHEDULE EVERY '1 02:03:04' DAY_SECOND DISABLE");
    const compoundCreate = await create();
    const compoundMetadata = await metadata();
    assert.match(compoundCreate[0]["Create Event"], /'1 2:3:4' DAY_SECOND/);
    assert.deepEqual(compoundMetadata, [{
      EVENT_NAME: "alter_compound",
      INTERVAL_VALUE: "'1 2:3:4'",
      INTERVAL_FIELD: "DAY_SECOND",
      STATUS: "DISABLED",
    }]);
    await assert.rejects(server.query("ALTER EVENT alter_compound ON SCHEDULE EVERY '1:2:3:4' HOUR_SECOND"));
    assert.deepEqual(await create(), compoundCreate);
    assert.deepEqual(await metadata(), compoundMetadata);
    await server.query("DROP EVENT alter_compound");
  });
});

test("dataDir preserves compound event intervals across reopen", async () => {
  const { mkdtemp, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(), "mylitedb-event-compound-"));
  const options = { executable, dataDir, database: "jobs" };
  const expected = [
    { EVENT_NAME: "compound_day_second", INTERVAL_VALUE: "'1 2:3:4'", INTERVAL_FIELD: "DAY_SECOND", STATUS: "DISABLED" },
    { EVENT_NAME: "compound_year_month", INTERVAL_VALUE: "'1-2'", INTERVAL_FIELD: "YEAR_MONTH", STATUS: "DISABLED" },
  ];
  let definitions;
  try {
    await withServer(async server => {
      await server.query("SET GLOBAL event_scheduler=OFF");
      await server.query("CREATE EVENT compound_day_second ON SCHEDULE EVERY '1 02:03:04' DAY_SECOND DISABLE DO SELECT 1");
      await server.query("CREATE EVENT compound_year_month ON SCHEDULE EVERY '1-2' YEAR_MONTH DISABLE DO SELECT 2");
      definitions = await Promise.all([
        server.query("SHOW CREATE EVENT compound_day_second"),
        server.query("SHOW CREATE EVENT compound_year_month"),
      ]);
      const rows = await server.query("SELECT EVENT_NAME, INTERVAL_VALUE, INTERVAL_FIELD, STATUS FROM information_schema.EVENTS WHERE EVENT_SCHEMA='jobs' ORDER BY EVENT_NAME");
      assert.deepEqual(rows, expected);
    }, options);
    await withServer(async server => {
      await server.query("SET GLOBAL event_scheduler=OFF");
      assert.deepEqual(await Promise.all([
        server.query("SHOW CREATE EVENT compound_day_second"),
        server.query("SHOW CREATE EVENT compound_year_month"),
      ]), definitions);
      assert.deepEqual(await server.query("SELECT EVENT_NAME, INTERVAL_VALUE, INTERVAL_FIELD, STATUS FROM information_schema.EVENTS WHERE EVENT_SCHEMA='jobs' ORDER BY EVENT_NAME"), expected);
      await server.query("DROP EVENT compound_day_second");
      await server.query("DROP EVENT compound_year_month");
    }, options);
  } finally {
    await rm(dataDir, { recursive: true, force: true });
  }
});

test("dataDir keeps failed event attempts without depending on a row commit", async () => {
  const {mkdtemp,rm} = await import("node:fs/promises");
  const {tmpdir} = await import("node:os");
  const {join} = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(),"mylitedb-event-denied-"));
  const opts = {executable,dataDir,binlog:true};
  const status = "SELECT STATUS,LAST_EXECUTED FROM information_schema.EVENTS WHERE EVENT_NAME='denied_job'";
  const ids = "SELECT @@global.gtid_executed AS ids";
  let before,finished;
  try {
    await withServer(async server=>{
      await server.query("SET GLOBAL event_scheduler=OFF");
      await server.query("CREATE TABLE denied_log(n INT)");
      await server.query("CREATE USER 'job_runner'@'localhost'");
      await server.query("GRANT EVENT ON ddl_test.* TO 'job_runner'@'localhost'");
      await server.query("CREATE DEFINER='job_runner'@'localhost' EVENT denied_job ON SCHEDULE AT CURRENT_TIMESTAMP ON COMPLETION PRESERVE DO INSERT INTO denied_log VALUES(9)");
      before = await server.query(ids);
    },opts);
    await withServer(async server=>{
      await server.query("SET GLOBAL event_scheduler=ON");
      const until=Date.now()+6000;
      do {
        finished = await server.query(status);
        if(finished[0]?.STATUS==="DISABLED") break;
        await new Promise(resolve=>setTimeout(resolve,75));
      } while(Date.now()<until);
      assert.equal(finished[0].STATUS,"DISABLED");
      assert.ok(finished[0].LAST_EXECUTED);
      assert.deepEqual(await server.query("SELECT * FROM denied_log"),[]);
      assert.deepEqual(await server.query(ids),before);
      process.kill(server.pid,"SIGKILL");
    },opts);
    await withServer(async server=>{
      assert.deepEqual(await server.query(status),finished);
      assert.deepEqual(await server.query(ids),before);
      assert.deepEqual(await server.query("SELECT * FROM denied_log"),[]);
    },opts);
  } finally {await rm(dataDir,{recursive:true,force:true});}
});

test("hourly account quotas are shared and reset by FLUSH USER_RESOURCES and ALTER USER", () =>
  withServer(async server => {
    const account = "'quota_hourly'@'localhost'";
    let first,second;
    try {
      await server.query("CREATE TABLE quota_rows(n INT)");
      await server.query(`CREATE USER ${account} WITH MAX_QUERIES_PER_HOUR 2 MAX_UPDATES_PER_HOUR 0`);
      await server.query(`GRANT SELECT,INSERT ON ddl_test.quota_rows TO ${account}`);
      first = await server.connect({user:"quota_hourly",password:""});
      await first.query("SELECT 1");
      second = await server.connect({user:"quota_hourly",password:""});
      await second.query("SELECT 2");
      await assert.rejects(first.query("SELECT 3"), {errno:1226});
      assert.deepEqual((await first.execute("SELECT ? AS n", [3]))[0], [{n:3}]);
      await assert.rejects(first.query("SELECT 3"), {errno:1226});
      await server.query(`ALTER USER ${account} WITH MAX_QUERIES_PER_HOUR 1 MAX_UPDATES_PER_HOUR 0`);
      await first.query("SELECT 4");
      await assert.rejects(second.query("SELECT 5"), {errno:1226});
      await server.query("FLUSH USER_RESOURCES");
      await second.query("SELECT 6");
      await server.query(`ALTER USER ${account} WITH MAX_QUERIES_PER_HOUR 0 MAX_UPDATES_PER_HOUR 1`);
      await first.query("INSERT INTO quota_rows VALUES (1)");
      await assert.rejects(second.query("INSERT INTO quota_rows VALUES (2)"), {errno:1226});
      await server.query("FLUSH USER_RESOURCES");
      await second.query("INSERT INTO quota_rows VALUES (3)");
      assert.deepEqual(await server.query("SELECT * FROM quota_rows"), [{n:1},{n:3}]);
    } finally {
      if (second) await second.end();
      if (first) await first.end();
      await server.query(`DROP USER IF EXISTS ${account}`);
      await server.query("DROP TABLE IF EXISTS quota_rows");
    }
  }, {database:"ddl_test"}),
);

test("hourly connection quota denies login and dataDir keeps definitions but resets usage", async () => {
  const {mkdtemp,rm} = await import("node:fs/promises");
  const {tmpdir} = await import("node:os");
  const {join} = await import("node:path");
  const dataDir = await mkdtemp(join(tmpdir(),"mylitedb-hourly-"));
  const opts = {executable,dataDir,database:"ddl_test"};
  const account = "'quota_reopen'@'localhost'";
  try {
    await withServer(async server => {
      await server.query(`CREATE USER ${account} WITH MAX_CONNECTIONS_PER_HOUR 1 MAX_QUERIES_PER_HOUR 4 MAX_UPDATES_PER_HOUR 2`);
      await server.query(`GRANT SELECT ON ddl_test.* TO ${account}`);
      const c = await server.connect({user:"quota_reopen",password:""});
      await c.end();
      await assert.rejects(server.connect({user:"quota_reopen",password:""}), {errno:1226});
    },opts);
    await withServer(async server => {
      const [user] = await server.query("SELECT max_questions,max_updates,max_connections FROM mysql.user WHERE User='quota_reopen'");
      assert.deepEqual(user,{max_questions:4,max_updates:2,max_connections:1});
      const c = await server.connect({user:"quota_reopen",password:""});
      await c.end();
      await assert.rejects(server.connect({user:"quota_reopen",password:""}), {errno:1226});
      await server.query(`DROP USER ${account}`);
    },opts);
  } finally {await rm(dataDir,{recursive:true,force:true});}
});

test("column SELECT grants cover join aliases and are rechecked after revocation", async () => {
  await withServer(async server => {
    const account = "'join_reader'@'%'";
    await server.query(`CREATE USER ${account}`);
    await server.query("CREATE TABLE left_join_data (id INT PRIMARY KEY, allowed INT, secret INT)");
    await server.query("CREATE TABLE right_join_data (id INT PRIMARY KEY, amount INT, secret INT)");
    await server.query("INSERT INTO left_join_data VALUES (1, 10, 100)");
    await server.query("INSERT INTO right_join_data VALUES (1, 20, 200)");
    await server.query("GRANT SELECT (id, allowed) ON app.left_join_data TO " + account);
    await server.query("GRANT SELECT (id, amount) ON app.right_join_data TO " + account);
    const reader = await server.connect({user:"join_reader", password:""});
    try {
      assert.deepEqual((await reader.query("SELECT l.allowed FROM left_join_data AS l JOIN right_join_data AS r ON l.id = r.id"))[0], [{allowed:10}]);
      assert.deepEqual((await reader.query("SELECT allowed, amount FROM left_join_data JOIN right_join_data USING(id)"))[0], [{allowed:10,amount:20}]);
      assert.deepEqual((await reader.query("SELECT a.allowed AS left_value, b.allowed AS right_value FROM left_join_data AS a JOIN left_join_data AS b ON a.id = b.id"))[0], [{left_value:10, right_value:10}]);
      await assert.rejects(reader.query("SELECT l.secret FROM left_join_data AS l JOIN right_join_data AS r ON l.id = r.id"), {errno:1143});
      await assert.rejects(reader.query("SELECT l.allowed FROM left_join_data AS l JOIN right_join_data AS r ON l.secret = r.id"), {errno:1143});

      await assert.rejects(reader.query("SELECT l.id FROM left_join_data l JOIN right_join_data r USING(secret)"), {errno:1143});
      await assert.rejects(reader.query("SELECT l.* FROM left_join_data l JOIN right_join_data r USING(id)"), {errno:1142});
      const sql = "SELECT l.allowed FROM left_join_data l LEFT JOIN right_join_data r ON l.id=r.id WHERE l.id = ?";
      const statement = await reader.prepare(sql);
      try {
        assert.deepEqual((await statement.execute([1]))[0], [{allowed:10}]);
        await server.query("REVOKE SELECT (allowed) ON app.left_join_data FROM " + account);
        await assert.rejects(statement.execute([1]), {errno:1143});
      } finally {
        await statement.close();
      }
    } finally {
      await reader.end();
    }
  }, {database:"app", version:"8.4"});
});

test("joined reads combine table grants and active role columns without widening wildcard access", () =>
  withServer(async server => {
    const account = "'join_roles'@'localhost'";
    await server.query("CREATE TABLE items(id INT, internal_id INT)");
    await server.query("CREATE TABLE labels(item_id INT, label INT, private_note INT)");
    await server.query("INSERT INTO items VALUES (1, 7)");
    await server.query("INSERT INTO labels VALUES (1, 42, 99)");
    await server.query("CREATE USER " + account);
    await server.query("GRANT SELECT ON ddl_test.items TO " + account);
    await server.query("GRANT SELECT(item_id) ON ddl_test.labels TO " + account);
    await server.query("CREATE ROLE 'label_reader'");
    await server.query("GRANT SELECT(label) ON ddl_test.labels TO 'label_reader'");
    await server.query("GRANT 'label_reader' TO " + account);
    const reader = await server.connect({user:"join_roles", password:""});
    const sql = "SELECT i.*, label FROM items i JOIN labels l ON i.id=l.item_id";
    try {
      await assert.rejects(reader.query(sql), {errno:1143});
      await reader.query("SET ROLE ALL");
      assert.deepEqual((await reader.query(sql))[0], [{id:1,internal_id:7,label:42}]);
      await assert.rejects(reader.query("SELECT l.* FROM items i JOIN labels l ON i.id=l.item_id"), {errno:1142});
      await assert.rejects(reader.query("SELECT i.id FROM items i, labels l WHERE i.id=l.private_note"), {errno:1143});
      await reader.query("SET ROLE NONE");
      await assert.rejects(reader.query(sql), {errno:1143});
    } finally {
      await reader.end();
    }
  }, {database:"ddl_test"}),
);

test("view column SELECT grants filter metadata and honor roles and revocation", () =>
  withServer(async server => {
    const connect = user => server.connect({user, password:""});
    await viewColumnPrivileges(server, connect);

    const account = "'view_role_reader'@'localhost'";
    const role = "'view_qty_reader'@'%'";
    let reader;
    try {
      await server.query("CREATE TABLE role_view_stock(id INT, qty INT, secret INT)");
      await server.query("INSERT INTO role_view_stock VALUES(1,2,3)");
      await server.query("CREATE VIEW role_stock_public AS SELECT id AS item,qty,secret FROM role_view_stock");
      await server.query("CREATE USER " + account);
      await server.query("CREATE ROLE " + role);
      await server.query("GRANT SELECT(item) ON ddl_test.role_stock_public TO " + account);
      await server.query("GRANT SELECT(qty) ON ddl_test.role_stock_public TO " + role);
      await server.query("GRANT " + role + " TO " + account);
      await assert.rejects(server.query("GRANT SELECT(missing) ON ddl_test.role_stock_public TO " + account), {errno:1054});
      reader = await connect("view_role_reader");
      assert.deepEqual((await reader.query("SELECT item FROM role_stock_public"))[0], [{item:1}]);
      await assert.rejects(reader.query("SELECT qty FROM role_stock_public"), {errno:1143});
      const before = (await reader.query("SELECT COLUMN_NAME FROM information_schema.COLUMN_PRIVILEGES WHERE TABLE_SCHEMA='ddl_test' AND TABLE_NAME='role_stock_public' ORDER BY COLUMN_NAME"))[0];
      assert.deepEqual(before, [{COLUMN_NAME:"item"}]);
      await reader.query("SET ROLE ALL");
      assert.deepEqual((await reader.query("SELECT item,qty FROM role_stock_public"))[0], [{item:1,qty:2}]);
      await assert.rejects(reader.query("SELECT * FROM role_stock_public"), {errno:1142});
      await server.query("REVOKE SELECT(qty) ON ddl_test.role_stock_public FROM " + role);
      await assert.rejects(reader.query("SELECT qty FROM role_stock_public"), {errno:1143});
      const after = (await reader.query("SELECT COLUMN_NAME FROM information_schema.COLUMN_PRIVILEGES WHERE TABLE_SCHEMA='ddl_test' AND TABLE_NAME='role_stock_public' ORDER BY COLUMN_NAME"))[0];
      assert.deepEqual(after, [{COLUMN_NAME:"item"}]);
    } finally {
      await reader?.end();
      await server.query("DROP ROLE IF EXISTS " + role);
      await server.query("DROP USER IF EXISTS " + account);
      await server.query("DROP VIEW IF EXISTS role_stock_public");
      await server.query("DROP TABLE IF EXISTS role_view_stock");
    }
  }, {database:"ddl_test"}),
);

test("projected view privileges preserve metadata through nested, joined and computed views", () =>
  withServer(async server => {
    const connect = user => server.connect({user, password:""});
    const result = await projectedViewPrivileges(server, connect);
    assert.deepEqual(result.nested, [{sku:1,amount:2}]);
    assert.deepEqual(result.joined, [{item:1,label:"red"}]);
    assert.deepEqual(result.computed, [{next_qty:3}]);
    assert.deepEqual(result.fields, [
      {TABLE_NAME:"computed_v",COLUMN_NAME:"next_qty",ORDINAL_POSITION:2,DATA_TYPE:"bigint",IS_NULLABLE:"YES"},
      {TABLE_NAME:"joined_v",COLUMN_NAME:"item",ORDINAL_POSITION:1,DATA_TYPE:"int",IS_NULLABLE:"NO"},
      {TABLE_NAME:"joined_v",COLUMN_NAME:"label",ORDINAL_POSITION:2,DATA_TYPE:"varchar",IS_NULLABLE:"YES"},
      {TABLE_NAME:"nested_v",COLUMN_NAME:"sku",ORDINAL_POSITION:1,DATA_TYPE:"int",IS_NULLABLE:"NO"},
      {TABLE_NAME:"nested_v",COLUMN_NAME:"amount",ORDINAL_POSITION:2,DATA_TYPE:"int",IS_NULLABLE:"YES"},
    ]);
  }, {database:"ddl_test", version:"8.4"}),
);

test("projected LEFT JOIN view metadata marks right outputs nullable and revocation takes effect", () =>
  withServer(async server => {
    const account = "'projected_left_reader'@'localhost'";
    let reader;
    try {
      await server.query("CREATE TABLE projected_left(id INT PRIMARY KEY, left_value INT)");
      await server.query("CREATE TABLE projected_right(id INT PRIMARY KEY, right_value VARCHAR(12) NOT NULL, hidden INT)");
      await server.query("INSERT INTO projected_left VALUES (1,10),(2,20)");
      await server.query("INSERT INTO projected_right VALUES (1,'one',99)");
      await server.query("CREATE VIEW projected_left_v AS SELECT l.id AS left_id,l.left_value AS left_amount,r.right_value AS right_label FROM projected_left AS l LEFT JOIN projected_right AS r ON l.id=r.id");
      await server.query("CREATE USER " + account);
      await server.query("GRANT SELECT(left_id,right_label) ON ddl_test.projected_left_v TO " + account);
      reader = await server.connect({user:"projected_left_reader",password:""});
      assert.deepEqual((await reader.query("SELECT left_id,right_label FROM projected_left_v ORDER BY left_id"))[0], [
        {left_id:1,right_label:"one"},
        {left_id:2,right_label:null},
      ]);
      const columns = (await reader.query("SELECT COLUMN_NAME,ORDINAL_POSITION,IS_NULLABLE FROM information_schema.COLUMNS WHERE TABLE_SCHEMA='ddl_test' AND TABLE_NAME='projected_left_v' ORDER BY ORDINAL_POSITION"))[0];
      assert.deepEqual(columns, [
        {COLUMN_NAME:"left_id",ORDINAL_POSITION:1,IS_NULLABLE:"NO"},
        {COLUMN_NAME:"right_label",ORDINAL_POSITION:3,IS_NULLABLE:"YES"},
      ]);
      await assert.rejects(reader.query("SELECT left_amount FROM projected_left_v"), {errno:1143});
      await assert.rejects(reader.query("SELECT hidden FROM projected_right"), {errno:1142});
      await server.query("REVOKE SELECT(right_label) ON ddl_test.projected_left_v FROM " + account);
      await assert.rejects(reader.query("SELECT right_label FROM projected_left_v"), {errno:1143});
      assert.deepEqual((await reader.query("SELECT COLUMN_NAME FROM information_schema.COLUMNS WHERE TABLE_SCHEMA='ddl_test' AND TABLE_NAME='projected_left_v' ORDER BY ORDINAL_POSITION"))[0], [{COLUMN_NAME:"left_id"}]);
    } finally {
      await reader?.end();
      await server.query("DROP USER IF EXISTS " + account);
      await server.query("DROP VIEW IF EXISTS projected_left_v");
      await server.query("DROP TABLE IF EXISTS projected_right");
      await server.query("DROP TABLE IF EXISTS projected_left");
    }
  }, {database:"ddl_test", version:"8.4"}),
);

test("COLUMNS reports granted positions and hides base tables under a definer view", () =>
  withServer(async server => {
    const account = "'projection_reader'@'localhost'";
    await server.query("CREATE USER " + account);
    await server.query("CREATE TABLE source_rows(id INT PRIMARY KEY, qty INT, note VARCHAR(32))");
    await server.query("CREATE VIEW public_rows AS SELECT s.note AS label, s.id AS item, s.qty FROM source_rows AS s");
    await server.query("GRANT SELECT(item) ON ddl_test.public_rows TO " + account);
    await server.query("GRANT DELETE ON ddl_test.source_rows TO " + account);
    const reader = await server.connect({user:"projection_reader",password:""});
    try {
      const fields = "SELECT TABLE_NAME,COLUMN_NAME,ORDINAL_POSITION,DATA_TYPE FROM information_schema.COLUMNS WHERE TABLE_SCHEMA='ddl_test' ORDER BY TABLE_NAME,ORDINAL_POSITION";
      const item = {TABLE_NAME:"public_rows",COLUMN_NAME:"item",ORDINAL_POSITION:2,DATA_TYPE:"int"};
      assert.deepEqual((await reader.query(fields))[0], [item]);
      await server.query("GRANT SELECT(note) ON ddl_test.source_rows TO " + account);
      const note = {TABLE_NAME:"source_rows",COLUMN_NAME:"note",ORDINAL_POSITION:3,DATA_TYPE:"varchar"};
      assert.deepEqual((await reader.query(fields))[0], [item,note]);
      await server.query("REVOKE SELECT(item) ON ddl_test.public_rows FROM " + account);
      assert.deepEqual((await reader.query(fields))[0], [note]);
      await assert.rejects(reader.query("SELECT item FROM public_rows"), {errno:1142});
    } finally {
      await reader.end();
    }
  }, {database:"ddl_test"}),
);

test("writable view column grants distinguish assignments from reads of old values", () =>
  withServer(async server => {
    const admin = await server.connect();
    try {
      const result = await writableViewPrivileges(admin,user => server.connect({user,password:""}));
      assert.equal(result.insert,1);
      assert.equal(result.update,1);
      assert.deepEqual(result.visible,[{item:1},{item:2}]);
    } finally {
      await admin.end();
    }
  }, {database:"ddl_test"}),
);

test("definer view writes honor column grants and revocation", () =>
  withServer(async server => {
    const admin = await server.connect();
    try {
      const result = await viewDefinerWrites(admin,user => server.connect({user,password:""}));
      assert.equal(result.insert,1);
      assert.equal(result.update,1);
      assert.deepEqual(result.visible,[{item:1,amount:3},{item:2,amount:12}]);
      assert.deepEqual(result.rows,[{id:1,qty:3,secret:3},{id:2,qty:12,secret:3}]);
    } finally {
      await admin.end();
    }
  }, {database:"ddl_test"}),
);

test("definer view reads honor column grants and revocation", () =>
  withServer(async server => {
    const admin = await server.connect();
    try {
      const result = await viewDefinerReads(admin, user => server.connect({user,password:""}));
      assert.deepEqual(result.before,[{item:1,amount:2}]);
      assert.deepEqual(result.visible,[{item:1}]);
      assert.deepEqual(result.count,[{n:1}]);
    } finally {
      await admin.end();
    }
  }, {database:"ddl_test"}),
);

test("prepared updates through a definer view fail after base column revocation", () =>
  withServer(async server => {
    const owner = "'prepared_view_owner'@'localhost'";
    const writer = "'prepared_view_writer'@'localhost'";
    let client;
    try {
      await server.query("CREATE TABLE prepared_owner_stock(id INT PRIMARY KEY, qty INT)");
      await server.query("INSERT INTO prepared_owner_stock VALUES(1,2)");
      await server.query("CREATE USER " + owner);
      await server.query("GRANT SELECT(id,qty),UPDATE(qty) ON ddl_test.prepared_owner_stock TO " + owner);
      await server.query("CREATE DEFINER=" + owner + " VIEW prepared_owner_v AS SELECT id AS item,qty AS amount FROM prepared_owner_stock WHERE qty > 0");
      await server.query("CREATE USER " + writer);
      await server.query("GRANT SELECT,UPDATE ON ddl_test.prepared_owner_v TO " + writer);
      client = await server.connect({user:"prepared_view_writer",password:""});
      const update = "UPDATE prepared_owner_v SET amount=? WHERE item=?";
      await client.execute(update,[7,1]);
      assert.deepEqual(await server.query("SELECT * FROM prepared_owner_stock"),[{id:1,qty:7}]);

      await server.query("REVOKE UPDATE(qty) ON ddl_test.prepared_owner_stock FROM " + owner);
      await assert.rejects(client.execute(update,[9,1]),{errno:1356});
      assert.deepEqual(await server.query("SELECT * FROM prepared_owner_stock"),[{id:1,qty:7}]);
    } finally {
      await client?.end();
      await server.query("DROP VIEW IF EXISTS prepared_owner_v");
      await server.query("DROP USER IF EXISTS " + writer);
      await server.query("DROP USER IF EXISTS " + owner);
      await server.query("DROP TABLE IF EXISTS prepared_owner_stock");
    }
  }, {database:"ddl_test"}),
);

test("nested writable views check reordered aliases against each definer", () =>
  withServer(async server => {
    const inner = "'inner_owner'@'localhost'", outer = "'outer_owner'@'localhost'";
    await server.query("CREATE TABLE nested_base(id INT PRIMARY KEY, qty INT, private_id INT)");
    await server.query("INSERT INTO nested_base VALUES(1,4,99)");
    for (const user of [inner,outer]) await server.query("CREATE USER " + user);
    await server.query("GRANT SELECT(id,qty),UPDATE(qty) ON ddl_test.nested_base TO "+inner);
    await server.query("CREATE DEFINER="+inner+" VIEW inner_stock AS SELECT qty AS units,id AS sku FROM nested_base WHERE id>0");
    await server.query("GRANT SELECT(sku,units),UPDATE(units) ON ddl_test.inner_stock TO "+outer);
    await server.query("CREATE DEFINER="+outer+" VIEW outer_stock AS SELECT sku AS item,units AS amount FROM inner_stock WHERE units>0");
    const change = "UPDATE outer_stock SET amount=amount+1 WHERE item=1";
    await server.query(change);
    await server.query("REVOKE UPDATE(units) ON ddl_test.inner_stock FROM "+outer);
    await assert.rejects(server.query(change),{errno:1356});
    await server.query("GRANT UPDATE(units) ON ddl_test.inner_stock TO "+outer);
    await server.query("REVOKE SELECT(id) ON ddl_test.nested_base FROM "+inner);
    await assert.rejects(server.query("UPDATE outer_stock SET amount=20"),{errno:1356});
    assert.deepEqual(await server.query("SELECT * FROM nested_base"),[{id:1,qty:5,private_id:99}]);
  }, {database:"ddl_test"}),
);

test("nested definer reads recheck prepared aliases after partial revocation", () =>
  withServer(async server => {
    const inner = "'read_inner_owner'@'localhost'";
    const outer = "'read_outer_owner'@'localhost'";
    const reader = "'nested_read_user'@'localhost'";
    let client;
    try {
      await server.query("CREATE TABLE nested_read_base(id INT PRIMARY KEY, qty INT)");
      await server.query("INSERT INTO nested_read_base VALUES(1,4)");
      for (const user of [inner, outer, reader]) await server.query("CREATE USER " + user);
      await server.query("GRANT SELECT(id,qty) ON ddl_test.nested_read_base TO " + inner);
      await server.query("CREATE DEFINER=" + inner + " VIEW nested_read_inner AS SELECT id AS sku,qty AS units FROM nested_read_base");
      await server.query("GRANT SELECT(sku,units) ON ddl_test.nested_read_inner TO " + outer);
      await server.query("CREATE DEFINER=" + outer + " VIEW nested_read_outer AS SELECT sku AS item,units AS amount FROM nested_read_inner");
      await server.query("GRANT SELECT ON ddl_test.nested_read_outer TO " + reader);
      client = await server.connect({user:"nested_read_user",password:""});

      const permitted = "SELECT item FROM nested_read_outer";
      const revoked = "SELECT amount FROM nested_read_outer";
      const ordered = "SELECT item FROM nested_read_outer ORDER BY amount";
      await client.execute(permitted);
      await client.execute(revoked);
      await client.execute(ordered);

      await server.query("REVOKE SELECT(qty) ON ddl_test.nested_read_base FROM " + inner);
      assert.deepEqual((await client.execute(permitted))[0], [{item:1}]);
      await assert.rejects(client.execute(revoked), {errno:1356});
      await assert.rejects(client.execute(ordered), {errno:1356});

      await server.query("GRANT SELECT(qty) ON ddl_test.nested_read_base TO " + inner);
      assert.deepEqual((await client.execute(revoked))[0], [{amount:4}]);
      assert.deepEqual((await client.execute(ordered))[0], [{item:1}]);
    } finally {
      await client?.end();
      await server.query("DROP VIEW IF EXISTS nested_read_outer");
      await server.query("DROP VIEW IF EXISTS nested_read_inner");
      for (const user of [reader, outer, inner]) await server.query("DROP USER IF EXISTS " + user);
      await server.query("DROP TABLE IF EXISTS nested_read_base");
    }
  }, {database:"ddl_test"}),
);

test("view definer reads keep wildcard sources and implicit join predicates protected", () =>
  withServer(async server => {
    const owner = "'wild_owner'@'localhost'";
    await server.query("CREATE TABLE wild_base(id INT, qty INT)");
    await server.query("INSERT INTO wild_base VALUES(1,42)");
    await server.query("CREATE USER " + owner);
    await server.query("GRANT SELECT(id,qty) ON ddl_test.wild_base TO " + owner);
    await server.query("CREATE DEFINER=" + owner + " VIEW wild_v AS SELECT * FROM wild_base");
    await server.query("REVOKE SELECT(qty) ON ddl_test.wild_base FROM " + owner);
    assert.deepEqual(await server.query("SELECT id FROM wild_v"), [{id:1}]);
    await assert.rejects(server.query("SELECT v.* FROM wild_v v"), {errno:1356});
    await assert.rejects(server.query("SELECT x.id FROM wild_v x JOIN wild_v y USING(qty)"), {errno:1356});
    await assert.rejects(server.query("SELECT x.id FROM wild_v x JOIN wild_v y ON x.id=y.qty"), {errno:1356});
  }, {database:"ddl_test"}),
);

test("USER_ATTRIBUTES restricts ordinary readers to their own metadata", () =>
  withServer(async server => {
    const account = "'attr_reader'@'localhost'";
    const sql = "SELECT USER, ATTRIBUTE FROM information_schema.USER_ATTRIBUTES " +
      "WHERE USER IN ('attr_reader','attr_other') ORDER BY USER";
    await server.query("CREATE USER " + account + " COMMENT 'mine'");
    await server.query("CREATE USER 'attr_other'@'localhost' COMMENT 'other'");
    for (const scope of [null, "mysql.user", "mysql.*"]) {
      if (scope) await server.query("GRANT SELECT ON " + scope + " TO " + account);
      const client = await server.connect({ user: "attr_reader", password: "", database: undefined });
      try {
        const [rows] = await client.query(sql);
        const mine = { USER: "attr_reader", ATTRIBUTE: '{"comment": "mine"}' };
        const other = { USER: "attr_other", ATTRIBUTE: '{"comment": "other"}' };
        assert.deepEqual(rows, scope === "mysql.*" ? [other, mine] : [mine]);
      } finally {
        await client.end();
      }
    }
  }));

test("numeric bitwise results retain unsigned BIGINT metadata and high bits", async () => {
  await withServer(async server => {
    const client = await server.connect({ supportBigNumbers: true, bigNumberStrings: true });
    try {
      for (const method of ["query", "execute"]) {
        const [rows, fields] = await client[method]("SELECT ~0 AS all_bits, 1 << 63 AS high_bit, -8 >> 1 AS shifted, 5 ^ 3 AS toggled");
        assert.deepEqual(rows, [{ all_bits: "18446744073709551615", high_bit: "9223372036854775808", shifted: "9223372036854775804", toggled: "6" }]);
        for (const field of fields) {
          assert.deepEqual([field.columnType, field.columnLength, field.flags, field.decimals], [8, 21, 161, 0]);
        }
      }
    } finally {
      await client.end();
    }
  });
});

test("mixed MAKE_SET and DIV projections retain numeric bitwise results", async () => {
  await withServer(async server => {
    const client = await server.connect();
    try {
      for (const method of ["query", "execute"]) {
        const [rows, fields] = await client[method]("SELECT 1 << 4 AS shifted, MAKE_SET(3,'x','y') AS labels, 16 DIV 2 + 2 AS quotient");
        assert.deepEqual(rows, [{ shifted: 16, labels: 'x,y', quotient: 10 }]);
        assert.deepEqual(fields.map(f => [f.columnType, f.columnLength, f.flags]), [[8,21,161],[253,12,1],[8,4,128]]);
      }
    } finally {
      await client.end();
    }
  });
});

test("binary masks return raw bytes, declared lengths and equal-length errors", async () => {
  await withServer(async server => {
    const client = await server.connect();
    try {
      await client.query("CREATE TABLE masks(v VARBINARY(5) NOT NULL)");
      await client.query("INSERT INTO masks VALUES (X'00FF')");
      for (const method of ["query", "execute"]) {
        const [rows, fields] = await client[method]("SELECT ~v AS inverted, v << 2 AS shifted, v & UNHEX('0001') AS masked, BIT_COUNT(v) AS population FROM masks");
        assert.deepEqual(rows, [{ inverted: Buffer.from([255,0]), shifted: Buffer.from([3,252]), masked: Buffer.from([0,1]), population: 8 }]);
        assert.deepEqual(fields.map(f => [f.columnType, f.columnLength, f.flags, f.decimals]), [
          [253,5,129,31], [253,5,129,31], [253,8,128,31], [8,21,129,0],
        ]);
        await assert.rejects(client[method]("SELECT v ^ UNHEX('00') FROM masks"), { errno: 3513, sqlState: "HY000" });
      }
    } finally {
      await client.end();
    }
  });
});

test("prepared bit operations switch between byte strings and integers", async () => {
  await withServer(async server => {
    const client = await server.connect();
    try {
      const statement = await client.prepare("SELECT ? << 1 AS shifted");
      try {
        for (const [input, expected] of [
          ["12", Buffer.from([0x62,0x64])], [Buffer.from([1,2]), Buffer.from([2,4])],
          [Buffer.from([0xff,0]), Buffer.from([0xfe,0])],
          [12,24], [null,null], ["12",24], [Buffer.from([1,2]),0],
        ]) {
          const [rows, [field]] = await statement.execute([input]);
          assert.deepEqual(rows, [{ shifted: expected }]);
          if (expected === 0) {
            const [warnings] = await client.query("SHOW WARNINGS");
            assert.equal(warnings[0].Code, 1292);
          }
          assert.deepEqual([field.columnType, field.columnLength, field.flags, field.decimals],
            Buffer.isBuffer(expected) ? [253,65535,128,31] : [8,21,160,0]);
        }
      } finally {
        await statement.close();
      }
      for (const method of ["query","execute"]) {
        const [rows, fields] = await client[method]("SELECT _binary X'000F' AS raw_bytes, b'010111000' AS padded, ~_binary 'AB' AS inverted");
        assert.deepEqual(rows, [{ raw_bytes: Buffer.from([0,15]), padded: Buffer.from([0,184]), inverted: Buffer.from([190,189]) }]);
        assert.deepEqual(fields.map(f => [f.columnType, f.columnLength, f.flags, f.decimals]), [
          [253,2,129,31], [253,2,129,0], [253,2,129,31],
        ]);
      }
    } finally {
      await client.end();
    }
  });
});

test("introduced strings decode into the result charset for query and execute", async () => {
  await withServer(async server => {
    const client = await server.connect();
    try {
      const sql = "SELECT _utf8mb4 X'C3A9' AS accented, _latin1 X'80' AS currency_value, _ascii 'abc' AS simple, _utf16 X'D83DDE42' AS smile";
      for (const method of ["query", "execute"]) {
        const [rows, fields] = await client[method](sql);
        assert.deepEqual(rows, [{ accented: "é", currency_value: "€", simple: "abc", smile: "🙂" }]);
        assert.deepEqual(fields.map(f => f.columnLength), [4,4,12,4]);
        for (const f of fields) assert.deepEqual([f.columnType,f.flags,f.decimals],[253,1,31]);
        await assert.rejects(client[method]("SELECT _utf8mb4 X'FF' AS bad_value"), { errno: 1300, sqlState: "HY000" });
      }
    } finally {
      await client.end();
    }
  });
});

test("CONVERT USING preserves source bytes and reports result capacity", async () => {
  await withServer(async server => {
    const client = await server.connect();
    try {
      for (const method of ["query","execute"]) {
        const [rows, fields] = await client[method]("SELECT CONVERT('café' USING latin1) AS latin_text, CONVERT(X'C3A9' USING utf8mb4) AS decoded, CONVERT(_latin1 X'80' USING binary) AS original_bytes");
        assert.deepEqual(rows, [{ latin_text:"café", decoded:"é", original_bytes:Buffer.from([128]) }]);
        assert.deepEqual(fields.map(f => [f.columnType,f.columnLength,f.flags,f.decimals]), [
          [253,16,0,31],[253,8,0,31],[253,1,128,31],
        ]);
      }
      const [rows, fields] = await client.execute("SELECT CONVERT(? USING utf8mb4) AS decoded", ["café"]);
      assert.deepEqual(rows, [{ decoded:"café" }]);
      assert.equal(fields[0].columnLength,65532);
    } finally {
      await client.end();
    }
  });
});

test("UUID and IP functions preserve swapped and network-order bytes", async () => {
  await withServer(async server => {
    const client = await server.connect();
    const uuid = "6ccd780c-baba-1026-9564-5b8c656024db";
    try {
      for (const method of ["query","execute"]) {
        const [rows,fields] = await client[method](
          `SELECT UUID_TO_BIN('${uuid}',1) AS packed, BIN_TO_UUID(UUID_TO_BIN('${uuid}')) AS restored, INET6_ATON('192.0.2.9') AS addr, INET6_NTOA(INET6_ATON('::1')) AS loopback, IS_UUID('${uuid}') AS valid_id`);
        assert.deepEqual(rows,[{ packed:Buffer.from("1026baba6ccd780c95645b8c656024db","hex"), restored:uuid, addr:Buffer.from([192,0,2,9]), loopback:"::1", valid_id:1 }]);
        assert.deepEqual(fields.map(f=>[f.columnType,f.columnLength,f.flags,f.decimals]),[
          [253,16,128,31],[253,144,0,31],[253,16,128,31],[253,156,0,31],[8,1,128,0],
        ]);
        await assert.rejects(client[method]("SELECT UUID_TO_BIN('bad')"),{errno:1411,sqlState:"HY000"});
      }
    } finally {
      await client.end();
    }
  });
});

test("UUID generators return fresh values across sessions and prepared executions", async () => {
  await withServer(async server => {
    const clients = await Promise.all([1, 2].map(() =>
      server.connect({supportBigNumbers:true, bigNumberStrings:true})));
    const ids = new Set(), shorts = new Set();
    try {
      await Promise.all(clients.map(async client => {
        let last = 0n;
        for (const method of ["query", "execute", "execute"]) {
          const [[row], fields] = await client[method](
            "SELECT UUID() AS u, UUID_SHORT() AS s, @@server_id AS sid");
          assert.match(row.u, /^[0-9a-f]{8}-[0-9a-f]{4}-1[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
          const short = BigInt(row.s);
          assert.equal(short >> 56n, BigInt(row.sid) & 255n);
          assert.ok(short > last);
          last = short;
          ids.add(row.u);
          shorts.add(short);
          assert.deepEqual(fields.slice(0,2).map(f => [f.columnType,f.columnLength,f.flags,f.decimals]),
            [[253,144,0,31],[8,21,161,0]]);
        }
      }));
      assert.equal(ids.size, 6);
      assert.equal(shorts.size, 6);
    } finally {
      await Promise.all(clients.map(c => c.end()));
    }
  });
});

test("recursive CTE preparation describes the seed without executing the step", () =>
  withServer(async server => {
    const c = await server.connect();
    try {
      const sql = "WITH RECURSIVE seq(n) AS (SELECT 10 UNION ALL SELECT n+1 FROM seq WHERE n<2000) SELECT n AS step FROM seq";
      const prepared = await c.prepare(sql);
      const [field] = prepared.statement.columns;
      assert.deepEqual([field.name, field.orgName, field.table, field.columnType, field.columnLength, field.flags],
        ["step", "n", "seq", 8, 3, 0]);
      await assert.rejects(prepared.execute([]), { errno: 3636 });
      assert.deepEqual((await c.query("SELECT 1 AS ok"))[0], [{ok:1}]);
    } finally {
      await c.end();
    }
  }));
