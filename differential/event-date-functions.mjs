import assert from "node:assert/strict";

export async function eventDateFunctions(admin) {
  const specs = [
    ["date_add_literal", "DATE_ADD('2036-01-01', INTERVAL 2 DAY)", "2036-01-03 00:00:00"],
    ["date_sub_literal", "DATE_SUB('2036-01-10', INTERVAL 3 DAY)", "2036-01-07 00:00:00"],
    ["current_date_interval", "CURRENT_DATE + INTERVAL 2 DAY", 2],
    ["curdate_interval", "CURDATE() + INTERVAL 3 DAY", 3],
    ["current_timestamp_interval", "CURRENT_TIMESTAMP - INTERVAL 1 DAY", -1],
  ];
  const clock = async () => Date.parse((await admin.query("SELECT NOW() AS t"))[0][0].t.replace(" ", "T") + "Z");
  const observations = [];
  try {
    for (const [name, expression, expected] of specs) {
      const before = await clock();
      await admin.query(`CREATE EVENT ${name} ON SCHEDULE AT ${expression} ON COMPLETION PRESERVE DISABLE DO SELECT 1`);
      const [[row]] = await admin.query(
        "SELECT EXECUTE_AT, STATUS FROM information_schema.EVENTS WHERE EVENT_SCHEMA='ddl_test' AND EVENT_NAME=?", [name]);
      assert.equal(row.STATUS, "DISABLED");
      if (typeof expected === "string") {
        assert.equal(row.EXECUTE_AT, expected);
      } else {
        const after = await clock();
        const day = 86400000;
        const resolved = Date.parse(row.EXECUTE_AT.replace(" ", "T") + "Z") - expected * day;
        if (expected > 0) {
          assert.equal(resolved % day, 0);
          assert.ok(resolved <= after && resolved + day > before);
        } else {
          assert.ok(resolved >= before && resolved <= after);
        }
      }
      observations.push([name, row.STATUS, expected]);
    }
    return observations;
  } finally {
    for (const [name] of specs) await admin.query(`DROP EVENT IF EXISTS ${name}`);
  }
}
