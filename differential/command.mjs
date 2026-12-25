import { createRequire } from "node:module";
import { dirname, join } from "node:path";

// Authentication stays in mysql2. Multi-packet commands supply a termination predicate.
const require = createRequire(import.meta.url);
const mysql2Root = dirname(require.resolve("mysql2"));
const Command = require(join(mysql2Root, "lib/commands/command.js"));
const Packet = require(join(mysql2Root, "lib/packets/packet.js"));


export function commandPacket(command, fields = []) {
  const payload = Buffer.from([command, ...fields]);
  const packet = Buffer.alloc(payload.length + 4);
  packet.writeUIntLE(payload.length, 0, 3);
  packet[3] = 0;
  payload.copy(packet, 4);
  return packet;
}

export function u32(value) {
  const bytes = Buffer.alloc(4);
  bytes.writeUInt32LE(value);
  return [...bytes];
}

export async function rawCommand(connection, packet, done = () => true) {
  class RawCommand extends Command {
    constructor() {
      super();
      this.packets = [];
    }
    start(_packet, mysql) {
      mysql.writePacket(new Packet(0, Buffer.from(packet), 0, packet.length));
      return this.receive;
    }
    receive(reply) {
      this.packets.push(Buffer.from(reply.buffer.subarray(reply.offset, reply.end)));
      return done(this.packets.at(-1)) ? null : this.receive;
    }
  }
  const command = new RawCommand();
  const result = new Promise((resolve, reject) => {
    command.once("end", () => resolve(command.packets));
    command.once("error", reject);
  });
  connection.connection.addCommand(command);
  return result;
}
