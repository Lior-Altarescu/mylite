import { test } from "node:test";
import assert from "node:assert/strict";
import { withServer } from "./testing.mjs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";

const require = createRequire(import.meta.url);
const mysql2Root = dirname(require.resolve("mysql2"));
const Command = require(join(mysql2Root, "lib/commands/command.js"));
const Packet = require(join(mysql2Root, "lib/packets/packet.js"));

const executable = process.env.MYLITEDB_TEST_BINARY;

// Commands below are deliberately sent through an authenticated mysql2
// connection. This keeps the handshake and credentials in mysql2 while letting
// the test exercise commands which its public prepared statement API omits.
function commandPacket(command, fields = []) {
  const payload = Buffer.from([command, ...fields]);
  const packet = Buffer.alloc(payload.length + 4);
  packet.writeUIntLE(payload.length, 0, 3);
  packet[3] = 0;
  payload.copy(packet, 4);
  return packet;
}

function u32(value) {
  const b = Buffer.alloc(4); b.writeUInt32LE(value); return [...b];
}

async function rawCommand(connection, packet) {
  const command = packet[4];
  class RawCommand extends Command {
    constructor() { super(); this.packets = []; }
    start(_packet, mysql) {
      const wire = new Packet(0, Buffer.from(packet), 0, packet.length);
      mysql.writePacket(wire);
      return this.receive;
    }
    receive(reply) {
      const body = Buffer.from(reply.buffer.subarray(reply.offset, reply.end));
      this.packets.push(body);
      if (command === 0x1a && body[0] === 0x00) return null;
      if (body[0] === 0xfe && body.length < 13) return null;
      return this.receive;
    }
  }
  const raw = new RawCommand();
  const done = new Promise((resolve, reject) => {
    raw.once("end", () => resolve(raw.packets));
    raw.once("error", reject);
  });
  connection.connection.addCommand(raw);
  return done;
}

function statusFromEof(body) { return body.readUInt16LE(3); }

test("prepared read-only cursor execute, fetch, status and reset", async () =>
  withServer(async server => {
    const connection = await server.connect();
    try {
      await connection.query("CREATE TABLE cursor_rows (n INT)");
      await connection.query("INSERT INTO cursor_rows VALUES (1),(2),(3)");
      const statement = await connection.prepare("SELECT n FROM cursor_rows ORDER BY n");
      const id = statement.statement.id;
      // COM_STMT_EXECUTE id, READ_ONLY cursor flag, iteration count = 1.
      // The remainder is empty because the statement has no parameters.
      const execute = await rawCommand(connection, commandPacket(0x17, [...u32(id), 1, ...u32(1)]));
      const openStatus = statusFromEof(execute.at(-1));
      assert.ok(openStatus & 0x40, "execute response must advertise CURSOR_EXISTS");

      const fetch = await rawCommand(connection, commandPacket(0x1c, [...u32(id), ...u32(2)]));
      assert.equal(fetch.filter(p => p[0] !== 0xfe).length, 2, "fetch returns requested rows");
      const fetchStatus = statusFromEof(fetch.at(-1));
      assert.ok(fetchStatus & 0x40, "nonfinal fetch keeps CURSOR_EXISTS");
      assert.equal(fetchStatus & 0x80, 0, "nonfinal fetch does not set LAST_ROW_SENT");

      const last = await rawCommand(connection, commandPacket(0x1c, [...u32(id), ...u32(2)]));
      const lastStatus = statusFromEof(last.at(-1));
      assert.ok(lastStatus & 0x80, "exhaustion sets LAST_ROW_SENT");
      assert.equal(lastStatus & 0x40, 0, "exhaustion clears CURSOR_EXISTS");

      // Reopen, reset, then verify fetch reports the cursor is closed.
      await rawCommand(connection, commandPacket(0x17, [...u32(id), 1, ...u32(1)]));
      const reset = await rawCommand(connection, commandPacket(0x1a, u32(id)));
      assert.equal(reset[0][0], 0x00, "COM_STMT_RESET returns OK");
      await assert.rejects(rawCommand(connection, commandPacket(0x1c, [...u32(id), ...u32(1)])), {errno: 1421, sqlState: "HY000"});
      await statement.close();
    } finally { await connection.end(); }
  }, { executable }),
);

test("bad prepared statement id returns a protocol error", async () =>
  withServer(async server => {
    const connection = await server.connect();
    try {
      await assert.rejects(rawCommand(connection, commandPacket(0x17, [...u32(0xfffffff0), 1, ...u32(1)])), {errno: 1243});
    } finally { await connection.end(); }
  }, { executable }),
);

test("COM_SET_OPTION toggles text batches only on the requesting connection", () =>
  withServer(async server => {
    const connection = await server.connect();
    const sql = "SELECT 1 AS n; SELECT 2 AS n";
    try {
      await assert.rejects(connection.query(sql), { errno: 1064 });
      await rawCommand(connection, commandPacket(0x1b, [0, 0]));
      assert.deepEqual((await connection.query(sql))[0], [[{ n: 1 }], [{ n: 2 }]]);
      await assert.rejects(server.query(sql), { errno: 1064 });
      await assert.rejects(rawCommand(connection, commandPacket(0x1b, [2, 0])), { errno: 1047 });
      await rawCommand(connection, commandPacket(0x1b, [1, 0]));
      await assert.rejects(connection.query(sql), { errno: 1064 });
    } finally {
      await connection.end();
    }
  }, { executable }));
