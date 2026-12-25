export async function definerLifecycle(admin) {
  const owner = "'definer_lifecycle'@'localhost'";
  const renamed = "'definer_replacement'@'localhost'";
  const results = [];
  const capture = async sql => {
    const [result] = await admin.query(sql);
    const [warnings] = await admin.query("SHOW WARNINGS");
    results.push([result.warningStatus, warnings]);
  };
  try {
    await admin.query("CREATE TABLE definer_src (i INT)");
    await admin.query("CREATE USER " + owner);
    for (const body of [
      "TRIGGER definer_tr BEFORE INSERT ON definer_src FOR EACH ROW SET NEW.i=2",
      "EVENT definer_event ON SCHEDULE EVERY 1 DAY DISABLE DO SELECT 1",
      "VIEW definer_v AS SELECT i FROM definer_src",
      "PROCEDURE definer_p() SELECT 1",
    ]) {
      await admin.query("CREATE DEFINER=" + owner + " " + body);
      await capture("RENAME USER " + owner + " TO " + renamed);
      await capture("RENAME USER " + renamed + " TO " + owner);
      await capture("DROP USER " + owner);
      await capture("CREATE USER " + owner);
    }
    await capture("CREATE USER IF NOT EXISTS " + owner);
    await capture("ALTER USER " + owner + " ACCOUNT LOCK");
    await capture("DROP USER " + owner);
    await capture("DROP USER IF EXISTS " + owner);
  } finally {
    await admin.query("DROP PROCEDURE IF EXISTS definer_p");
    await admin.query("DROP VIEW IF EXISTS definer_v");
    await admin.query("DROP EVENT IF EXISTS definer_event");
    await admin.query("DROP TRIGGER IF EXISTS definer_tr");
    await admin.query("DROP TABLE IF EXISTS definer_src");
    await admin.query("DROP USER IF EXISTS " + owner + ", " + renamed);
  }
  return results;
}
