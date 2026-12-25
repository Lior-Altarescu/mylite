import assert from "node:assert/strict";

export async function accountNotes(admin) {
  const a = "'note_a'@'localhost'";
  const b = "'note_b'@'localhost'";
  const missing = "'note_missing'@'localhost'";
  const states = [];
  const read = async statement => {
    const [result] = await admin.query(statement);
    const [notes] = await admin.query("SHOW WARNINGS");
    const [accounts] = await admin.query(
      "SELECT User, account_locked FROM mysql.user WHERE User IN ('note_a','note_b') ORDER BY User"
    );
    states.push([result.warningStatus, notes, accounts]);
  };
  try {
    await assert.rejects(admin.query("CREATE USER " + a + ", " + a), {errno: 1396});
    await read("CREATE USER IF NOT EXISTS " + a + ", " + a);
    await read("CREATE USER IF NOT EXISTS " + a + ", " + b + " ACCOUNT LOCK");
    await read("ALTER USER IF EXISTS " + b + ", " + missing + " ACCOUNT UNLOCK");
    await assert.rejects(admin.query("DROP USER " + a + ", " + a), {errno: 1396});
    await read("DROP USER IF EXISTS " + missing + ", " + b);
    assert.deepEqual(states.at(-1)[2], [{User: "note_a", account_locked: "N"}]);
    return states;
  } finally {
    await admin.query("DROP USER IF EXISTS " + a + ", " + b);
  }
}
