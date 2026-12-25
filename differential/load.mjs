import { Readable } from "node:stream";

async function collect(client) {
  await client.query("CREATE TABLE load_fixture (id INT PRIMARY KEY, v VARCHAR(60))");
  const tsv = "LOAD DATA LOCAL INFILE 'fixture.tsv' INTO TABLE load_fixture";
  const replace = "LOAD DATA LOCAL INFILE 'fixture.replace' REPLACE INTO TABLE load_fixture";
  const csv = `LOAD DATA LOCAL INFILE 'fixture.csv' INTO TABLE load_fixture
    FIELDS TERMINATED BY ',' OPTIONALLY ENCLOSED BY '"' IGNORE 1 LINES (id, v)`;
  const uneven = `LOAD DATA LOCAL INFILE 'fixture.uneven' INTO TABLE load_uneven_fixture (a, b, c)`;
  const load = async (sql, name, chunks) => {
    const [result] = await client.query({
      sql,
      infileStreamFactory(label) {
        if (label !== name) throw Error("Unexpected fixture name");
        return Readable.from(chunks.map(chunk => Buffer.from(chunk)));
      },
    });
    const { affectedRows, insertId, warningStatus, info } = result;
    const [rows] = await client.query("SELECT * FROM load_fixture ORDER BY id");
    return { affectedRows, insertId, warningStatus, info, rows };
  };
  const loadUneven = async () => {
    await client.query(`CREATE TABLE load_uneven_fixture (
      a VARCHAR(60) DEFAULT 'default-a',
      b VARCHAR(60) DEFAULT 'default-b',
      c VARCHAR(60) DEFAULT 'default-c'
    )`);
    const [result] = await client.query({
      sql: uneven,
      infileStreamFactory(label) {
        if (label !== "fixture.uneven") throw Error("Unexpected fixture name");
        return Readable.from([
          "short\tshort-b\n",
          "exact\texact-b\texact-c\n",
          "long\tlong-b\tlong-c\textra\n",
          "short-two\n",
          "exact-two\texact-two-b\texact-two-c\n",
          "long-two\tlong-two-b\tlong-two-c\textra-two\n",
        ].map(chunk => Buffer.from(chunk)));
      },
    });
    const { affectedRows, warningStatus, info } = result;
    const [warnings] = await client.query("SHOW WARNINGS");
    const [rows] = await client.query("SELECT * FROM load_uneven_fixture ORDER BY a");
    return { affectedRows, warningStatus, info, warnings, rows };
  };
  const loadMixed = async () => {
    await client.query(`CREATE TABLE load_shape (
      id INT PRIMARY KEY, n INT DEFAULT 9, v VARCHAR(8), omitted INT DEFAULT 27
    )`);
    const [result] = await client.query({
      sql: "LOAD DATA LOCAL INFILE 'mixed.tsv' INTO TABLE load_shape IGNORE 1 LINES (id, n, v)",
      infileStreamFactory(label) {
        if (label !== "mixed.tsv") throw Error("Unexpected fixture name");
        return Readable.from([Buffer.from("head\n1\n1\t7\tduplicate\textra\n2\t9\t\n3\t8\tok\t\n")]);
      },
    });
    const { affectedRows, warningStatus, info } = result;
    const [warnings] = await client.query("SHOW WARNINGS");
    const [rows] = await client.query("SELECT * FROM load_shape ORDER BY id");
    return { affectedRows, warningStatus, info, warnings, rows };
  };
  const loadTransform = async () => {
    await client.query(`CREATE TABLE load_transform (
      id INT PRIMARY KEY, label VARCHAR(60), src VARCHAR(20)
    )`);
    await client.beginTransaction();
    const [result] = await client.query({
      sql: "LOAD DATA LOCAL INFILE 'transform.tsv' INTO TABLE load_transform (id, @raw, @discard) SET label=UPPER(@raw), src='import'",
      infileStreamFactory(label) {
        if (label !== "transform.tsv") throw Error("Unexpected fixture name");
        return Readable.from([Buffer.from("1\talpha\tignored-one\n2\t\\N\tignored-null\n3\tomega\tfinal-skip\n")]);
      },
    });
    const { affectedRows, insertId, warningStatus, info } = result;
    const [rowsBeforeRollback] = await client.query("SELECT * FROM load_transform ORDER BY id");
    const [varsBeforeRollback] = await client.query("SELECT @raw AS final_raw, @discard AS last_skip");
    await client.rollback();
    const [rowsAfterRollback] = await client.query("SELECT * FROM load_transform ORDER BY id");
    const [varsAfterRollback] = await client.query("SELECT @raw AS final_raw, @discard AS last_skip");
    return {
      affectedRows, insertId, warningStatus, info,
      rowsBeforeRollback, varsBeforeRollback, rowsAfterRollback, varsAfterRollback,
    };
  };
  const mappedRows = async () => {
    const observations = [];
    await client.query("SET @load_prefix='ref-'");
    for (const [columns, data] of [
      ["(id,@raw,@other) SET label=UPPER(@raw), src=CONCAT(label,'!')", "4\tabc\n5\n"],
      ["(id,label) SET label=CONCAT('A',label),src=label", "6\tvalue\n"],
      ["(id,@raw) SET label=CONCAT(@load_prefix, @raw),src=COALESCE(@unset_load_var, 'none')", "8\tref\n"],
      ["(id,@raw) SET label=UPPER(@raw)", "9\tword\n9\tdup\n"],
    ]) {
      const [result] = await client.query({
        sql: "LOAD DATA LOCAL INFILE 'rows.tsv' INTO TABLE load_transform " + columns,
        infileStreamFactory(label) {
          if (label !== "rows.tsv") throw Error("Unexpected fixture name");
          return Readable.from([Buffer.from(data)]);
        },
      });
      const [warnings] = await client.query("SHOW WARNINGS");
      const [vars] = await client.query("SELECT @raw AS last_raw, @other AS other_value");
      const [rows] = await client.query("SELECT * FROM load_transform ORDER BY id");
      observations.push({info:result.info,affected:result.affectedRows,warnings,vars,rows});
    }
    return observations;
  };
  let disabled;
  try {
    await load(tsv, "fixture.tsv", []);
    throw Error("Expected disabled LOCAL INFILE");
  } catch (error) {
    if (error.errno !== 3948) throw error;
    disabled = [error.errno, error.sqlState];
  }
  await client.query("SET GLOBAL local_infile=ON");
  try {
    const tabs = await load(tsv, "fixture.tsv", ["1\tfirst\n2\t\\", "N\n3\twith\\ttab\n2\tdup\n"]);
    await client.beginTransaction();
    const quoted = await load(csv, "fixture.csv", ['id,v\n4,"a,', 'b"\n5,"double""quote"\n6,plain']);
    await client.rollback();
    const [rollback] = await client.query("SELECT * FROM load_fixture ORDER BY id");
    const replaced = await load(replace, "fixture.replace", ["2\tupdated\n7\tseven\n"]);
    if (replaced.affectedRows !== 3 || !replaced.info.includes("Deleted: 1  Skipped: 0")) {
      throw Error(`Unexpected LOAD DATA REPLACE metadata: ${JSON.stringify(replaced)}`);
    }
    const unevenRows = await loadUneven();
    const prefixed = await load(
      tsv + " LINES STARTING BY 'payload:' TERMINATED BY '\\r\\n' IGNORE 2 LINES", "fixture.tsv",
      ["ignored header\r\npayload:99\\tignored\r\nnoise\r\njunk pay",
       "load:8\tfirst\r\nno match\r\npayload:9\tsecond\r", "\nnoise payload:10\tlast"],
    );
    return { disabled, tabs, quoted, rollback, replaced, unevenRows, mixedRows: await loadMixed(), prefixed, transform: await loadTransform(), mapped: await mappedRows() };
  } finally {
    await client.query("SET GLOBAL local_infile=OFF");
  }
}

export async function loadCases(reference, candidate) {
  const expected = await collect(reference);
  const actual = await collect(candidate);
  return Object.keys(expected).map(key => ({
    name: "LOCAL INFILE " + key, expected: expected[key], actual: actual[key],
  }));
}
