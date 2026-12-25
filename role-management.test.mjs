import { test } from "node:test";
import assert from "node:assert/strict";
import { withServer } from "mylitedb/testing";

const executable = process.env.MYLITEDB_TEST_BINARY;

test("default roles at creation grant membership, later changes only select granted roles", () =>
  withServer(async server => {
    await server.query("CREATE ROLE reader_role, other_role");
    await server.query("CREATE TABLE records (id INT)");
    await server.query("GRANT SELECT ON ddl_test.* TO reader_role");
    await assert.rejects(server.query("CREATE USER visitor, guest DEFAULT ROLE reader_role, missing_role"), { errno: 3162 });
    await server.query("CREATE USER visitor, guest DEFAULT ROLE reader_role");
    const visitor = await server.connect({ user: "visitor", password: "" });
    try {
      assert.deepEqual((await visitor.query("SELECT * FROM records"))[0], []);
      await assert.rejects(visitor.query("ALTER USER visitor DEFAULT ROLE other_role"), { errno: 3530 });
      await assert.rejects(visitor.query("ALTER USER guest DEFAULT ROLE NONE"), { errno: 1227 });
      await visitor.query("ALTER USER visitor DEFAULT ROLE NONE");
      await visitor.query("SET ROLE DEFAULT");
      await assert.rejects(visitor.query("SELECT * FROM records"), { errno: 1142 });
      await visitor.query("SET ROLE ALL EXCEPT other_role");
      assert.deepEqual((await visitor.query("SELECT * FROM records"))[0], []);
    } finally {
      await visitor.end();
    }
  }, { executable }));

test("account management, role creation and role delegation have distinct authority", () =>
  withServer(async server => {
    await server.query("CREATE USER manager, registrar, member1, protected1");
    for (const name of ["manager", "registrar"]) {
      await server.query("GRANT SELECT ON ddl_test.* TO " + name);
    }
    await server.query("GRANT CREATE ROLE, DROP ROLE, ROLE_ADMIN ON *.* TO manager");
    await server.query("GRANT CREATE USER ON *.* TO registrar");
    await server.query("GRANT SYSTEM_USER ON *.* TO protected1");
    await assert.rejects(server.query("GRANT CREATE ROLE ON ddl_test.* TO member1"), { errno: 1221 });
    const manager = await server.connect({ user: "manager", password: "" });
    const registrar = await server.connect({ user: "registrar", password: "" });
    try {
      await manager.query("CREATE ROLE audits");
      await assert.rejects(manager.query("CREATE USER test_user"), { errno: 1227 });
      await registrar.query("CREATE USER test_user");
      await assert.rejects(registrar.query("GRANT audits TO member1"), { errno: 1227 });
      await assert.rejects(registrar.query("CREATE USER new_user DEFAULT ROLE audits"), { errno: 1227 });
      await assert.rejects(registrar.query("ALTER USER protected1 ACCOUNT LOCK"), { errno: 1227 });
      await assert.rejects(registrar.query("RENAME USER protected1 TO renamed"), { errno: 1227 });
      await assert.rejects(manager.query("DROP ROLE protected1"), { errno: 1227 });
      await assert.rejects(manager.query("GRANT audits TO member1, protected1"), { errno: 1227 });
      await assert.rejects(server.query("SET DEFAULT ROLE audits TO member1"), { errno: 3530 });
      await manager.query("GRANT audits TO member1");
      await registrar.query("ALTER USER member1 DEFAULT ROLE audits");
      await manager.query("REVOKE audits FROM member1");
      await manager.query("DROP ROLE audits");
      await registrar.query("DROP USER test_user");
    } finally {
      await Promise.all([manager.end(), registrar.end()]);
    }
  }, { executable }));
