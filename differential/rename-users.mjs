import assert from "node:assert/strict";

export async function renameUsers(admin) {
  const a = "'rename_a'@'localhost'";
  const b = "'rename_b'@'localhost'";
  const c = "'rename_c'@'localhost'";
  const d = "'rename_d'@'localhost'";
  const occupied = "'rename_occupied'@'localhost'";
  const missing = "'rename_missing'@'localhost'";
  const read = async () => (await admin.query(
    "SELECT User, Host, account_locked, max_questions, User_attributes FROM mysql.user " +
    "WHERE User IN ('rename_a','rename_b','rename_c','rename_d','rename_occupied','renamed_a','renamed_b','renamed_c','free_a','free_missing','unused') ORDER BY User"
  ))[0];
  const conflict = { errno: 1396, sqlState: "HY000" };
  try {
    await admin.query("CREATE USER " + a + " FAILED_LOGIN_ATTEMPTS 2 COMMENT 'alpha'");
    await admin.query("CREATE USER " + b + " WITH MAX_QUERIES_PER_HOUR 17 ACCOUNT LOCK COMMENT 'beta'");
    await admin.query("CREATE USER " + c + ", " + d);
    await admin.query("CREATE USER " + occupied);
    const before = await read();
    await admin.query("RENAME USER " + a + " TO 'renamed_a'@'localhost'");
    const single = await read();
    await admin.query("RENAME USER " + b + " TO 'renamed_b'@'localhost', " + c + " TO 'renamed_c'@'localhost'");
    const multiple = await read();

    await assert.rejects(admin.query("RENAME USER " + missing + " TO 'unused'@'localhost'"), conflict);
    const missingSource = await read();
    assert.deepEqual(missingSource, multiple);
    await assert.rejects(admin.query("RENAME USER 'renamed_a'@'localhost' TO " + occupied), conflict);
    const occupiedDestination = await read();
    assert.deepEqual(occupiedDestination, multiple);

    await assert.rejects(admin.query("RENAME USER 'renamed_a'@'localhost' TO 'free_a'@'localhost', " + missing + " TO 'free_missing'@'localhost'"), conflict);
    const atomic = await read();
    assert.deepEqual(atomic, multiple);
    await admin.query("RENAME USER 'renamed_a'@'localhost' TO " + a + ", 'renamed_b'@'localhost' TO " + b + ", 'renamed_c'@'localhost' TO " + c);
    const restored = await read();
    assert.deepEqual(restored, before);
    await assert.rejects(admin.query("RENAME USER " + a + " TO " + a), conflict);
    await admin.query("RENAME USER " + a + " TO 'free_a'@'localhost', 'free_a'@'localhost' TO " + a);
    assert.deepEqual(await read(), before);
    await admin.query("GRANT " + d + " TO " + c);
    await assert.rejects(admin.query("RENAME USER " + d + " TO 'free_a'@'localhost'"),
      { errno: 3532, sqlState: "HY000" });
    return { before, single, multiple, missingSource, occupiedDestination, atomic, restored };
  } finally {
    await admin.query("DROP USER IF EXISTS " + a + ", " + b + ", " + c + ", " + d + ", " + occupied + ", 'renamed_a'@'localhost', 'renamed_b'@'localhost', 'renamed_c'@'localhost', 'unused'@'localhost', 'free_a'@'localhost', 'free_missing'@'localhost'");
  }
}

export async function renameRoutineOwner(admin) {
  const owner = "'rename_routine_owner'@'localhost'";
  const renamed = "'renamed_routine_owner'@'localhost'";
  const observations = [];
  const capture = async ([result]) => {
    const [warnings] = await admin.query("SHOW WARNINGS");
    observations.push({ warningStatus: result.warningStatus, warnings });
  };
  try {
    await admin.query("CREATE USER " + owner);
    await admin.query("CREATE DEFINER=" + owner + " PROCEDURE rename_owner_proc() SELECT 1");
    await admin.query("CREATE DEFINER=" + owner + " FUNCTION rename_owner_fn() RETURNS INT DETERMINISTIC RETURN 1");
    await capture(await admin.query("RENAME USER " + owner + " TO " + renamed));
    await capture(await admin.query("RENAME USER " + renamed + " TO " + owner));
    await capture(await admin.query("DROP USER " + owner));
    await capture(await admin.query("CREATE USER " + owner));
    return observations;
  } finally {
    await admin.query("DROP PROCEDURE IF EXISTS rename_owner_proc");
    await admin.query("DROP FUNCTION IF EXISTS rename_owner_fn");
    await admin.query("DROP USER IF EXISTS " + owner + ", " + renamed);
  }
}

export async function renameViewOwner(admin) {
  const owner = "'rename_view_owner'@'localhost'";
  const replacement = "'new_view_owner'@'localhost'";
  try {
    await admin.query("CREATE USER " + owner);
    await admin.query("CREATE TABLE rename_src(id INT)");
    await admin.query("GRANT SELECT ON rename_src TO " + owner);
    await admin.query("CREATE DEFINER=" + owner + " VIEW rename_v AS SELECT id FROM rename_src");
    const [result] = await admin.query("RENAME USER " + owner + " TO " + replacement);
    const [warnings] = await admin.query("SHOW WARNINGS");
    const [views] = await admin.query("SELECT DEFINER FROM information_schema.VIEWS WHERE TABLE_NAME='rename_v'");
    return [result.warningStatus, warnings, views];
  } finally {
    await admin.query("DROP VIEW IF EXISTS rename_v");
    await admin.query("DROP TABLE IF EXISTS rename_src");
    await admin.query("DROP USER IF EXISTS " + owner + ", " + replacement);
  }
}
