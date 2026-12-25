import assert from "node:assert/strict";

export async function orphanRoutines(admin) {
  const owner = "'orphan_owner'@'localhost'";
  const observations = [];
  const invocations = [
    ["definer_procedure", async () => (await admin.query("CALL orphan_definer_proc()"))[0][0][0].n],
    ["definer_function", async () => (await admin.query("SELECT orphan_definer_fn() AS n"))[0][0].n],
    ["invoker_procedure", async () => (await admin.query("CALL orphan_invoker_proc()"))[0][0][0].n],
    ["invoker_function", async () => (await admin.query("SELECT orphan_invoker_fn() AS n"))[0][0].n],
  ];
  const captureAll = async phase => {
    for (const [name, run] of invocations) {
      try {
        observations.push({ phase, name, result: await run() });
      } catch (error) {
        assert.equal(phase, "after_drop");
        assert.ok(name.startsWith("definer_"));
        assert.equal(error.errno, 1449);
        observations.push({ phase, name, error: { errno: error.errno, sqlState: error.sqlState, message: error.message } });
      }
    }
  };
  try {
    await admin.query("CREATE USER " + owner);
    await admin.query("CREATE DEFINER=" + owner + " PROCEDURE orphan_definer_proc() SQL SECURITY DEFINER SELECT 11 AS n");
    await admin.query("CREATE DEFINER=" + owner + " FUNCTION orphan_definer_fn() RETURNS INT DETERMINISTIC SQL SECURITY DEFINER RETURN 12");
    await admin.query("CREATE DEFINER=" + owner + " PROCEDURE orphan_invoker_proc() SQL SECURITY INVOKER SELECT 21 AS n");
    await admin.query("CREATE DEFINER=" + owner + " FUNCTION orphan_invoker_fn() RETURNS INT DETERMINISTIC SQL SECURITY INVOKER RETURN 22");
    await admin.query("GRANT EXECUTE ON PROCEDURE orphan_definer_proc TO " + owner);
    await admin.query("GRANT EXECUTE ON FUNCTION orphan_definer_fn TO " + owner);
    await captureAll("before_drop");
    await admin.query("DROP USER " + owner);
    await captureAll("after_drop");
    await admin.query("CREATE USER " + owner);
    await admin.query("GRANT EXECUTE ON PROCEDURE orphan_definer_proc TO " + owner);
    await admin.query("GRANT EXECUTE ON FUNCTION orphan_definer_fn TO " + owner);
    await captureAll("after_recreate");
    return observations;
  } finally {
    await admin.query("DROP PROCEDURE IF EXISTS orphan_definer_proc");
    await admin.query("DROP FUNCTION IF EXISTS orphan_definer_fn");
    await admin.query("DROP PROCEDURE IF EXISTS orphan_invoker_proc");
    await admin.query("DROP FUNCTION IF EXISTS orphan_invoker_fn");
    await admin.query("DROP USER IF EXISTS " + owner);
  }
}
