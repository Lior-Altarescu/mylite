import { test } from "node:test";
import assert from "node:assert/strict";
import { withServer } from "./testing.mjs";
import { commandPacket, u32, rawCommand } from "./differential/command.mjs";

const executable = process.env.MYLITEDB_TEST_BINARY;

test("COM_STATISTICS returns one status string", () =>
  withServer(async (server) => {
    const connection = await server.connect({ user: "root" });
    try {
      const packets = await rawCommand(connection, commandPacket(0x09));
      assert.equal(packets.length, 1);
      const status = packets[0].toString("utf8");
      assert.match(status, /^Uptime: \d+  Threads: 1  Questions: \d+/);
      const peer = await server.connect();
      try {
        await peer.query("SELECT 1");
        const [next] = await rawCommand(connection, commandPacket(0x09));
        assert.match(next.toString(), /Threads: 2 /);
        const questions = line => Number(line.toString().match(/Questions: (\d+)/)[1]);
        assert.ok(questions(next) >= questions(status) + 2);
      } finally {
        await peer.end();
      }
    } finally {
      await connection.end();
    }
  }, { executable }),
);

test("COM_PROCESS_KILL is rejected without disconnecting a live target", () =>
  withServer(async (server) => {
    const killer = await server.connect({ user: "root" });
    const target = await server.connect();
    try {
      const [identity] = await target.query("SELECT CONNECTION_ID() AS id");
      await assert.rejects(
        rawCommand(killer, commandPacket(0x0c, u32(identity[0].id))),
        { errno: 1047 },
      );
      const [targetRows] = await target.query("SELECT 13 AS n");
      assert.equal(targetRows[0].n, 13);
      const [rows] = await killer.query("SELECT 17 AS n");
      assert.equal(rows[0].n, 17);
    } finally {
      await Promise.allSettled([killer.end(), target.end()]);
    }
  }, { executable }),
);

test("binary TIME parameters preserve sign, days, microseconds and zero", () =>
  withServer(async server => {
    const client = await server.connect();
    try {
      await client.query("CREATE TABLE durations (id INT PRIMARY KEY AUTO_INCREMENT, elapsed TIME(6))");
      const statement = await client.prepare("INSERT INTO durations (elapsed) VALUES (?)");
      const execute = bytes => rawCommand(client, commandPacket(0x17, [
        ...u32(statement.statement.id), 8, ...u32(1), 1,
        0, 1, 11, 0, 0, // no NULLs, new parameter type, MYSQL_TYPE_TIME, signed
        ...bytes,
      ]));
      await execute([12, 1, ...u32(1), 1, 2, 3, ...u32(123456)]);
      await execute([8, 0, ...u32(34), 22, 59, 59]);
      await execute([0]);
      await statement.close();
      const expected = ["-25:02:03.123456", "838:59:59.000000", "00:00:00.000000"];
      for (const method of ["query", "execute"]) {
        const [rows, fields] = await client[method]("SELECT elapsed FROM durations ORDER BY id");
        assert.deepEqual(rows.map(row => row.elapsed), expected);
        assert.equal(fields[0].columnType, 11);
        assert.equal(fields[0].decimals, 6);
      }
    } finally {
      await client.end();
    }
  }, { executable }),
);
