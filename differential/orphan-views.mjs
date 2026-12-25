import assert from "node:assert/strict";

export async function orphanViews(admin) {
  const owner = "'orphan_view_owner'@'localhost'";
  const outcomes = [];
  const denied = async (db, sql, expected) => {
    await assert.rejects(db.query(sql), error => {
      assert.equal(error.errno, expected.errno);
      assert.equal(error.sqlState, expected.sqlState);
      outcomes.push([error.errno, error.sqlState, error.sqlMessage]);
      return true;
    }, sql);
  };
  try {
    await admin.query("CREATE TABLE orphan_base(id INT PRIMARY KEY)");
    await admin.query("INSERT INTO orphan_base VALUES(1)");
    await admin.query("CREATE USER " + owner);
    await admin.query("GRANT SELECT, INSERT, UPDATE ON ddl_test.orphan_base TO " + owner);
    await admin.query("CREATE DEFINER=" + owner + " SQL SECURITY DEFINER VIEW orphan_def AS SELECT id FROM orphan_base");
    await admin.query("CREATE DEFINER=" + owner + " SQL SECURITY INVOKER VIEW orphan_inv AS SELECT id FROM orphan_base");
    outcomes.push((await admin.query("SELECT * FROM orphan_def ORDER BY id"))[0]);
    outcomes.push((await admin.query("SELECT * FROM orphan_inv"))[0]);

    await admin.query("DROP USER " + owner);
    const orphaned = {
      errno: 1449,
      sqlState: "HY000",
    };
    await denied(admin, "SELECT * FROM orphan_def ORDER BY id", orphaned);
    await denied(admin, "INSERT INTO orphan_def VALUES(2)", orphaned);
    await denied(admin, "UPDATE orphan_def SET id=2 WHERE id=1", orphaned);
    outcomes.push((await admin.query("SELECT * FROM orphan_inv"))[0]);
    await admin.query("INSERT INTO orphan_inv VALUES(2)");
    outcomes.push((await admin.query("UPDATE orphan_inv SET id=3 WHERE id=2"))[0].affectedRows);

    await admin.query("CREATE USER " + owner);
    await admin.query("GRANT SELECT, INSERT, UPDATE ON ddl_test.orphan_base TO " + owner);
    outcomes.push((await admin.query("SELECT * FROM orphan_def ORDER BY id"))[0]);
    await admin.query("INSERT INTO orphan_def VALUES(4)");
    outcomes.push((await admin.query("SELECT * FROM orphan_base ORDER BY id"))[0]);
    return outcomes;
  } finally {
    await admin.query("DROP VIEW IF EXISTS orphan_inv");
    await admin.query("DROP VIEW IF EXISTS orphan_def");
    await admin.query("DROP USER IF EXISTS " + owner);
    await admin.query("DROP TABLE IF EXISTS orphan_base");
  }
}
