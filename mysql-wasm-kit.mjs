// Optional full MySQL backend. The caller supplies mysql-wasm's MySQL class.
export async function openKitMySQL(MySQL, schema = 'ddl_test') {
  if (!/^[A-Za-z_][A-Za-z0-9_]{0,63}$/.test(schema)) throw new Error('Invalid schema');
  const db = await MySQL.create();
  try {
    const quoted = "`" + schema + "`";
    await db.exec("CREATE DATABASE IF NOT EXISTS " + quoted + "; USE " + quoted);
    const query = async sql => (await db.query(sql)).rows;
    const [{ version }] = await query("SELECT SUBSTRING_INDEX(VERSION(), '.', 2) AS version");
    return {
      schema, target: { dialect: 'mysql', version },
      query,
      exec: sql => db.exec(sql),
      close: () => db.close()
    };
  } catch (err) {
    await db.close();
    throw err;
  }
}
