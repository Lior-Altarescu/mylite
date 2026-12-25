import { commandPacket, rawCommand, u32 } from "./command.mjs";

async function collect(client) {
  const [stats] = await rawCommand(client, commandPacket(9));
  // Volatile counters are per-process. Compare the labels and number formats.
  const labels = stats.toString().replace(/\d/g, "#").replace(/#+/g, "#");
  await client.query("CREATE TABLE raw_time (id INT PRIMARY KEY AUTO_INCREMENT, elapsed TIME(6))");
  // CLIENT_QUERY_ATTRIBUTES adds a count and a name for each bound value.
  const transport = client.connection;
  const attributes = transport.config.clientFlags & transport.serverCapabilityFlags & 0x08000000;
  const statement = await client.prepare("INSERT INTO raw_time (elapsed) VALUES (?)");
  try {
    for (const time of [
      [12, 1, ...u32(1), 1, 2, 3, ...u32(123456)],
      [8, 0, ...u32(34), 22, 59, 59],
      [0],
    ]) {
      await rawCommand(client, commandPacket(23, [
        ...u32(statement.statement.id), attributes ? 8 : 0, ...u32(1),
        ...(attributes ? [1] : []), 0, 1, 11, 0, ...(attributes ? [0] : []), ...time,
      ]));
    }
  } finally {
    await statement.close();
  }
  const [rows] = await client.execute("SELECT elapsed FROM raw_time ORDER BY id");
  if (!attributes) throw Error("CLIENT_QUERY_ATTRIBUTES was not negotiated");
  const tags = {
    label: "a; SELECT 999", trace: 42, nullable: null, flag: true,
    source: "metadata", v1: 1, v2: 2, v3: 3, v4: null, v5: "last",
  };
  const [batch] = await client.query({
    sql: "SELECT 4 AS n; SELECT 5 AS n", attributes: tags,
  });
  const prepared = [];
  for (const [value, attributes] of [[27, tags], [41, { source: "other" }], [9, {}]]) {
    const [result] = await client.execute({ sql: "SELECT ? AS bound_value", attributes }, [value]);
    prepared.push(result);
  }
  const [unbound] = await client.execute({ sql: "SELECT 6 AS n", attributes: tags });
  return { labels, rows, batch, prepared, unbound };
}

export async function classicCases(reference, candidate) {
  const expected = await collect(reference);
  const actual = await collect(candidate);
  return [
    { name: "COM_STATISTICS counter formats", expected: expected.labels, actual: actual.labels },
    { name: "batch with query attributes", expected: expected.batch, actual: actual.batch },
    { name: "cached prepared query with attributes", expected: expected.prepared, actual: actual.prepared },
    { name: "attributes without placeholders", expected: expected.unbound, actual: actual.unbound },
    { name: "binary TIME parameters", expected: expected.rows, actual: actual.rows },
  ];
}
