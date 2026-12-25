import { test } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { withServer } from "./testing.mjs";

const executable = process.env.MYLITEDB_TEST_BINARY;
const require = createRequire(import.meta.url);
const mysql2Root = dirname(require.resolve("mysql2"));
const Command = require(join(mysql2Root, "lib/commands/command.js"));
const Packet = require(join(mysql2Root, "lib/packets/packet.js"));

function sendLongData(connection, statementId, parameterIndex, chunk) {
  // COM_STMT_SEND_LONG_DATA has no reply. Each chunk is its own command
  // packet, with the command code, statement id, parameter index, then bytes.
  const packet = Buffer.allocUnsafe(4 + 7 + chunk.length);
  const payloadLength = 7 + chunk.length;
  packet[0] = payloadLength & 0xff;
  packet[1] = (payloadLength >>> 8) & 0xff;
  packet[2] = (payloadLength >>> 16) & 0xff;
  packet[3] = 0;
  packet[4] = 0x18;
  packet.writeUInt32LE(statementId, 5);
  packet.writeUInt16LE(parameterIndex, 9);
  chunk.copy(packet, 11);
  connection.write(packet);
}

async function prepare(connection, sql) {
  return connection.prepare(sql);
}

class ResetStatement extends Command {
  constructor(id) {
    super();
    this.id = id;
  }
  start(_packet, connection) {
    const packet = new Packet(0, Buffer.alloc(9), 0, 9);
    packet.offset = 4;
    packet.writeInt8(0x1a); // COM_STMT_RESET
    packet.writeInt32(this.id);
    connection.writePacket(packet);
    return () => null;
  }
}

function resetStatement(connection, id) {
  const command = new ResetStatement(id);
  const result = new Promise((resolve, reject) => {
    command.once("end", resolve);
    command.once("error", reject);
  });
  connection.connection.addCommand(command);
  return result;
}

test("COM_STMT_SEND_LONG_DATA accumulates chunks and clears them after execute", async () =>
  withServer(async (server) => {
    const connection = await server.connect();
    try {
      const statement = await prepare(connection, "SELECT ? AS payload");
      try {
        const wire = connection.connection;
        sendLongData(wire, statement.statement.id, 0, Buffer.from("first "));
        sendLongData(wire, statement.statement.id, 0, Buffer.from("chunk"));
        const [rows] = await statement.execute([""]);
        assert.equal(rows[0].payload, "first chunk");

        const [next] = await statement.execute(["ordinary"]);
        assert.equal(next[0].payload, "ordinary");
      } finally {
        await statement.close().catch(() => {});
      }
    } finally {
      await connection.end();
    }
  }, { executable }),
);

test("COM_STMT_SEND_LONG_DATA bad parameter index errors on execute", async () =>
  withServer(async (server) => {
    const connection = await server.connect();
    try {
      const statement = await prepare(connection, "SELECT ? AS payload");
      try {
        sendLongData(connection.connection, statement.statement.id, 1, Buffer.from("ignored"));
        await assert.rejects(statement.execute([""]), { errno: 1210 });
        const [rows] = await connection.execute("SELECT 19 AS n");
        assert.equal(rows[0].n, 19);
      } finally {
        await statement.close().catch(() => {});
      }
    } finally {
      await connection.end();
    }
  }, { executable }),
);

test("COM_STMT_SEND_LONG_DATA with a NULL execute parameter follows server NULL semantics", async () =>
  withServer(async (server) => {
    const connection = await server.connect();
    try {
      const statement = await prepare(connection, "SELECT ? AS payload");
      try {
        const [ordinaryNull] = await statement.execute([null]);
        assert.equal(ordinaryNull[0].payload, null);
        sendLongData(connection.connection, statement.statement.id, 0, Buffer.from("discarded"));
        await assert.rejects(statement.execute([null]), { errno: 1210 });
      } finally {
        await statement.close().catch(() => {});
      }
    } finally {
      await connection.end();
    }
  }, { executable }),
);

test("COM_STMT_RESET clears accumulated long data", async () =>
  withServer(async (server) => {
    const connection = await server.connect();
    try {
      const statement = await prepare(connection, "SELECT ? AS payload");
      try {
        sendLongData(connection.connection, statement.statement.id, 0, Buffer.from("discarded"));
        await resetStatement(connection, statement.statement.id);
        const [rows] = await statement.execute([""]);
        assert.equal(rows[0].payload, "");
      } finally {
        await statement.close().catch(() => {});
      }
    } finally {
      await connection.end();
    }
  }, { executable }),
);

test("KILL QUERY discards streamed data from an interrupted execute", async () =>
  withServer(async (server) => {
    const locker = await server.connect();
    const writer = await server.connect();
    try {
      await locker.query("CREATE TABLE streamed (id INT PRIMARY KEY, payload TEXT)");
      await locker.query("INSERT INTO streamed VALUES (1,'initial')");
      await locker.beginTransaction();
      await locker.query("UPDATE streamed SET payload='locked' WHERE id=1");
      const stmt = await writer.prepare("UPDATE streamed SET payload=? WHERE id=1");
      sendLongData(writer.connection, stmt.statement.id, 0, Buffer.from("discard"));
      const interrupted = assert.rejects(stmt.execute([""]), { errno: 1317 });
      await new Promise(resolve => setTimeout(resolve, 80));
      await locker.query(`KILL QUERY ${writer.threadId}`);
      await interrupted;
      await locker.rollback();
      await stmt.execute(["fresh"]);
      assert.deepEqual(await server.query("SELECT payload FROM streamed"), [{ payload: "fresh" }]);
      await stmt.close();
    } finally {
      await Promise.allSettled([locker.end(), writer.end()]);
    }
  }, { executable }),
);
