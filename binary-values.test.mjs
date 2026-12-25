import { test } from "node:test";
import assert from "node:assert/strict";
import { withServer } from "./testing.mjs";

const executable = process.env.MYLITEDB_TEST_BINARY;

function sendLongData(connection, statementId, parameterIndex, chunk) {
  const packet = Buffer.allocUnsafe(4 + 7 + chunk.length);
  const payloadLength = 7 + chunk.length;
  packet[0] = payloadLength & 0xff;
  packet[1] = (payloadLength >>> 8) & 0xff;
  packet[2] = (payloadLength >>> 16) & 0xff;
  packet[3] = 0;
  packet[4] = 0x18; // COM_STMT_SEND_LONG_DATA
  packet.writeUInt32LE(statementId, 5);
  packet.writeUInt16LE(parameterIndex, 9);
  chunk.copy(packet, 11);
  connection.write(packet);
}

test("prepared and text reads preserve arbitrary binary column bytes", () =>
  withServer(async (server) => {
    const connection = await server.connect();
    try {
      await connection.query(`CREATE TABLE binary_values (
        id INT PRIMARY KEY,
        blob_value BLOB,
        varbinary_value VARBINARY(16),
        binary_value BINARY(6)
      )`);
      const blob = Buffer.from([0x00, 0xff, 0x80, 0x3b, 0x01]);
      const variable = Buffer.from([0x00, 0xfe, 0x81, 0x3b]);
      const fixedInput = Buffer.from([0x00, 0xff, 0x80]);
      await connection.execute(
        "INSERT INTO binary_values VALUES (?, ?, ?, ?)",
        [1, blob, variable, fixedInput],
      );

      const [preparedRows] = await connection.execute(
        `SELECT blob_value, varbinary_value, binary_value,
                HEX(blob_value) AS blob_hex, LENGTH(blob_value) AS blob_length,
                HEX(varbinary_value) AS variable_hex, LENGTH(varbinary_value) AS variable_length,
                HEX(binary_value) AS fixed_hex, LENGTH(binary_value) AS fixed_length
         FROM binary_values WHERE id = ?`,
        [1],
      );
      const row = preparedRows[0];
      assert.ok(Buffer.isBuffer(row.blob_value));
      assert.ok(Buffer.isBuffer(row.varbinary_value));
      assert.ok(Buffer.isBuffer(row.binary_value));
      assert.deepEqual(row.blob_value, blob);
      assert.deepEqual(row.varbinary_value, variable);
      assert.deepEqual(row.binary_value, Buffer.from([0x00, 0xff, 0x80, 0, 0, 0]));
      assert.equal(row.blob_hex, "00FF803B01");
      assert.equal(row.blob_length, blob.length);
      assert.equal(row.variable_hex, "00FE813B");
      assert.equal(row.variable_length, variable.length);
      assert.equal(row.fixed_hex, "00FF80000000");
      assert.equal(row.fixed_length, 6);

      const [textRows] = await connection.query(
        "SELECT blob_value, varbinary_value, binary_value FROM binary_values WHERE id = 1",
      );
      assert.deepEqual(textRows[0].blob_value, blob);
      assert.deepEqual(textRows[0].varbinary_value, variable);
      assert.deepEqual(textRows[0].binary_value, Buffer.from([0x00, 0xff, 0x80, 0, 0, 0]));
    } finally {
      await connection.end();
    }
  }, { executable }),
);

test("invalid UTF-8 bytes are rejected for VARCHAR, including streamed data", () =>
  withServer(async (server) => {
    const connection = await server.connect();
    try {
      await connection.query("CREATE TABLE invalid_text (value VARCHAR(8))");
      await assert.rejects(
        connection.execute("INSERT INTO invalid_text VALUES (?)", [Buffer.from([0xff, 0x80])]),
        { errno: 1366 },
      );

      const statement = await connection.prepare("INSERT INTO invalid_text VALUES (?)");
      try {
        sendLongData(
          connection.connection,
          statement.statement.id,
          0,
          Buffer.from([0xf0, 0x28, 0x8c, 0x28]),
        );
        await assert.rejects(statement.execute([""]), { errno: 1366 });
      } finally {
        await statement.close().catch(() => {});
      }
    } finally {
      await connection.end();
    }
  }, { executable }),
);
