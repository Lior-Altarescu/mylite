import { commandPacket, u32 } from "./command.mjs";

async function collect(client) {
  await client.query(`CREATE TABLE payloads (
    id INT PRIMARY KEY,
    payload BLOB,
    token VARBINARY(16) UNIQUE,
    fixed_value BINARY(6),
    label VARCHAR(32)
  )`);
  const inputs = [
    Buffer.from([0, 0xff, 0x80, 0x3b, 0x27]),
    Buffer.from("aé"),
    Buffer.alloc(0),
    Buffer.from("A"),
    Buffer.from("a"),
    null,
  ];
  for (const [index, bytes] of inputs.entries()) {
    await client.execute("INSERT INTO payloads VALUES (?, ?, ?, ?, ?)",
      [index + 1, bytes, bytes, bytes, "row"]);
  }
  const [plain] = await client.query("SELECT * FROM payloads ORDER BY id");
  const [prepared] = await client.execute(`SELECT payload, token, fixed_value,
    HEX(payload) AS h, LENGTH(payload) AS n, HEX(fixed_value) AS padded,
    OCTET_LENGTH(fixed_value) AS width FROM payloads ORDER BY id`);
  const indexed = [];
  for (const bytes of inputs.slice(0, -1)) {
    const [rows] = await client.execute("SELECT id FROM payloads WHERE token = ?", [bytes]);
    indexed.push(rows);
  }
  const [literal] = await client.query("SELECT X'00FE01' AS raw_value, UNHEX('0fF') AS odd_value, UNHEX('xyz') AS invalid_hex");
  const errors = [];
  for (const [column, value] of [["label", inputs[0]], ["token", Buffer.alloc(17)]]) {
    try {
      await client.execute(`UPDATE payloads SET ${column} = ? WHERE id = 1`, [value]);
      throw Error("Expected invalid update to fail");
    } catch (error) {
      if (!error.errno) throw error;
      errors.push([error.errno, error.sqlState]);
    }
  }
  const stmt = await client.prepare("UPDATE payloads SET payload = ? WHERE id = 1");
  try {
    for (const chunk of [Buffer.from([0, 0xff]), Buffer.from([0x80, 1])]) {
      client.connection.write(commandPacket(24, [...u32(stmt.statement.id), 0, 0, ...chunk]));
    }
    await stmt.execute([""]);
  } finally {
    await stmt.close();
  }
  const [streamed] = await client.query("SELECT payload FROM payloads WHERE id = 1");
  await client.query(`CREATE TABLE binary_widths (
    a TINYBLOB, b BLOB, c MEDIUMBLOB, d LONGBLOB, e BLOB(10), f BLOB(70000),
    g BINARY, h BINARY(5), i VARBINARY(16), j CHAR(2), k VARCHAR(12),
    l TEXT, m LONGTEXT, n MEDIUMTEXT, o TINYTEXT
  )`);
  const [, fields] = await client.execute("SELECT * FROM binary_widths");
  const metadata = fields.map(({name, columnType, columnLength, flags, characterSet}) =>
    [name, columnType, columnLength, flags, characterSet]);
  const [catalog] = await client.query(`SELECT COLUMN_NAME, COLUMN_TYPE, CHARACTER_MAXIMUM_LENGTH,
    CHARACTER_OCTET_LENGTH FROM information_schema.COLUMNS WHERE TABLE_SCHEMA='ddl_test'
    AND TABLE_NAME='binary_widths' ORDER BY ORDINAL_POSITION`);
  const sample = Buffer.alloc(70000, 0xff);
  await client.execute("INSERT INTO binary_widths (c,d,f) VALUES (?,?,?)", [sample, sample, sample]);
  const [sizes] = await client.query("SELECT LENGTH(c) AS c, LENGTH(d) AS d, LENGTH(f) AS f FROM binary_widths");
  return { plain, prepared, indexed, literal, errors, streamed, metadata, catalog, sizes };
}

export async function binaryCases(reference, candidate) {
  const expected = await collect(reference);
  const actual = await collect(candidate);
  return Object.keys(expected).map(key => ({
    name: "binary values " + key, expected: expected[key], actual: actual[key],
  }));
}
