import assert from "node:assert/strict";

export async function orphanNotes(admin) {
  const observations = [];
  try {
    await admin.query("CREATE TABLE missing_base(i INT)");
    for (const definition of [
      "EVENT missing_e ON SCHEDULE EVERY 1 DAY DISABLE DO SELECT 1",
      "TRIGGER missing_tr BEFORE INSERT ON missing_base FOR EACH ROW SET NEW.i=2",
      "PROCEDURE missing_p() SELECT 1",
      "FUNCTION missing_f() RETURNS INT DETERMINISTIC RETURN 1",
      "VIEW missing_v AS SELECT * FROM missing_base",
      "SQL SECURITY INVOKER VIEW missing_iv AS SELECT * FROM missing_base",
    ]) {
      const [result] = await admin.query("CREATE DEFINER='absent_owner'@'localhost' " + definition);
      observations.push([result.warningStatus, (await admin.query("SHOW WARNINGS"))[0]]);
    }
    for (const sql of ["CALL missing_p()", "SELECT missing_f()", "INSERT INTO missing_base VALUES(1)", "SELECT * FROM missing_v"]) {
      await assert.rejects(admin.query(sql), { errno: 1449, sqlState: "HY000" });
      observations.push((await admin.query("SHOW ERRORS"))[0]);
    }
    assert.deepEqual((await admin.query("SELECT * FROM missing_iv"))[0], []);
    return observations;
  } finally {
    for (const object of ["VIEW missing_iv", "VIEW missing_v", "FUNCTION missing_f", "PROCEDURE missing_p", "TRIGGER missing_tr", "EVENT missing_e", "TABLE missing_base"]) {
      const [type, name] = object.split(" ");
      await admin.query("DROP " + type + " IF EXISTS " + name);
    }
  }
}
