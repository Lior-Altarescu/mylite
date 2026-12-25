import { test } from "node:test";
import assert from "node:assert/strict";
import { Readable } from "node:stream";
import { withServer } from "./testing.mjs";

const executable = process.env.MYLITEDB_TEST_BINARY;

test("LOCAL INFILE streams synthetic TSV and CSV data with client and privilege checks", () =>
  withServer(async (server) => {
    await server.query("CREATE TABLE t (id INT PRIMARY KEY, v VARCHAR(60))");

    let factoryCalls = 0;
    const disabledByServer = await server.connect({
      infileStreamFactory: () => {
        factoryCalls++;
        return Readable.from([Buffer.from("1\\tunused\\n")]);
      },
    });
    try {
      await assert.rejects(
        disabledByServer.query("LOAD DATA LOCAL INFILE 'fixture.tsv' INTO TABLE t"),
        { errno: 3948 },
      );
      assert.equal(factoryCalls, 0);
    } finally {
      await disabledByServer.end();
    }

    await server.query("SET GLOBAL local_infile = ON");

    const disabledByClient = await server.connect({
      flags: ["-LOCAL_FILES"],
      infileStreamFactory: () => {
        factoryCalls++;
        return Readable.from([Buffer.from("1\\tunused\\n")]);
      },
    });
    try {
      await assert.rejects(
        disabledByClient.query("LOAD DATA LOCAL INFILE 'fixture.tsv' INTO TABLE t"),
        { errno: 3948 },
      );
      assert.equal(factoryCalls, 0);
    } finally {
      await disabledByClient.end();
    }

    const files = new Map([
      ["fixture.tsv", [
        Buffer.from("1\talpha\n2\twith\\t"),
        Buffer.from("tab\n3\t\\N\n1\tduplicate\n"),
      ]],
      ["fixture.csv", [
        Buffer.from("id,v\n4,\"quoted,"),
        Buffer.from("value\"\n5,plain\n"),
      ]],
    ]);
    const connection = await server.connect({
      infileStreamFactory: (filename) => {
        factoryCalls++;
        const chunks = files.get(filename);
        if (!chunks) throw Error(`Unexpected synthetic infile path: ${filename}`);
        return Readable.from(chunks);
      },
    });
    try {
      const [loadResult] = await connection.query(
        "LOAD DATA LOCAL INFILE 'fixture.tsv' INTO TABLE t",
      );
      assert.equal(loadResult.affectedRows, 3);
      assert.ok(loadResult.warningStatus > 0, "duplicate key is skipped with a warning");
      assert.deepEqual(
        (await connection.query("SELECT id, v FROM t ORDER BY id"))[0],
        [
          { id: 1, v: "alpha" },
          { id: 2, v: "with\ttab" },
          { id: 3, v: null },
        ],
      );

      await connection.query("CREATE TABLE csv_t (id INT PRIMARY KEY, v VARCHAR(60))");
      await connection.query("START TRANSACTION");
      await connection.query(
        `LOAD DATA LOCAL INFILE 'fixture.csv' INTO TABLE csv_t
         FIELDS TERMINATED BY ',' OPTIONALLY ENCLOSED BY '"'
         IGNORE 1 LINES (id, v)`,
      );
      assert.deepEqual(
        (await connection.query("SELECT id, v FROM csv_t ORDER BY id"))[0],
        [
          { id: 4, v: "quoted,value" },
          { id: 5, v: "plain" },
        ],
      );
      await connection.query("ROLLBACK");
      assert.deepEqual((await connection.query("SELECT id, v FROM csv_t"))[0], []);
      assert.equal(factoryCalls, 2);

      await server.query("CREATE USER 'no_insert'@'%' IDENTIFIED BY 'fixture-pass'");
      await server.query("GRANT SELECT ON ddl_test.* TO 'no_insert'@'%'");
      const restricted = await server.connect({
        user: "no_insert",
        password: "fixture-pass",
        infileStreamFactory: () => {
          factoryCalls++;
          return Readable.from([Buffer.from("6\\tdenied\\n")]);
        },
      });
      try {
        await assert.rejects(
          restricted.query("LOAD DATA LOCAL INFILE 'fixture.tsv' INTO TABLE t"),
          { errno: 1142 },
        );
        assert.equal(factoryCalls, 2, "privilege rejection must happen before stream request");
      } finally {
        await restricted.end();
      }
    } finally {
      await connection.end();
    }
  }, { executable }),
);

test("LOCAL imports use fixture labels, preserve packet boundaries and recheck permissions", () =>
  withServer(async server => {
    await server.query("SET GLOBAL local_infile=ON");
    await server.query("CREATE TABLE imported (id INT PRIMARY KEY, v VARCHAR(100))");
    const connection = await server.connect({ compress: true, multipleStatements: true });
    try {
      const sql = "LOAD DATA LOCAL INFILE 'test.tsv' INTO TABLE imported";
      const upload = (query, data) => connection.query({
        sql: query,
        infileStreamFactory(name) {
          assert.equal(name, "test.tsv");
          return Readable.from(data.map(part => Buffer.from(part)));
        },
      });
      for (const label of ["../bad", "/bad", "a/b", ".hidden"]) {
        await assert.rejects(upload(sql.replace("test.tsv", label), []), {errno: 2068});
      }
      await connection.beginTransaction();
      const [wide] = await upload(sql, ["1\tone\n2\ttwo\tmore\n"]);
      assert.equal(wide.warningStatus, 1);
      assert.deepEqual((await connection.query("SHOW WARNINGS"))[0].map(w=>w.Code), [1262]);
      await connection.rollback();
      assert.deepEqual((await connection.query("SELECT * FROM imported"))[0], []);
      const [results] = await upload(sql + "; SELECT * FROM imported ORDER BY id", [
        "1\tsemi;colons ' are data\n", "2\t", "second\n",
      ]);
      assert.equal(results[0].affectedRows, 2);
      assert.deepEqual(results[1], [{id:1,v:"semi;colons ' are data"},{id:2,v:"second"}]);
      const [empty] = await upload(sql, []);
      assert.equal(empty.affectedRows, 0);
      await assert.rejects(connection.query({
        sql,
        infileStreamFactory() {
          return Readable.from((async function*() {
            await server.query("SET GLOBAL local_infile=OFF");
            yield Buffer.from("3\tdenied\n");
          })());
        },
      }), {errno:3948});
      assert.equal((await connection.query("SELECT COUNT(*) AS n FROM imported"))[0][0].n, 2);
    } finally {
      await connection.end();
    }
  }, { executable }),
);

test("LOCAL REPLACE checks DELETE before upload and rolls back with the transaction", () =>
  withServer(async server => {
    await server.query("SET GLOBAL local_infile=ON");
    await server.query("CREATE TABLE replace_import (id INT PRIMARY KEY, v VARCHAR(40))");
    await server.query("INSERT INTO replace_import VALUES (1, 'original')");
    await server.query("CREATE USER 'replace_no_delete'@'%' IDENTIFIED BY 'fixture-pass'");
    await server.query("GRANT INSERT ON ddl_test.* TO 'replace_no_delete'@'%'");

    let factoryCalls = 0;
    const denied = await server.connect({
      user: "replace_no_delete",
      password: "fixture-pass",
      infileStreamFactory() {
        factoryCalls++;
        return Readable.from([Buffer.from("1\tdenied\n")]);
      },
    });
    try {
      await assert.rejects(
        denied.query("LOAD DATA LOCAL INFILE 'replace.tsv' REPLACE INTO TABLE replace_import"),
        { errno: 1142 },
      );
      assert.equal(factoryCalls, 0, "DELETE privilege rejection must precede file request");
    } finally {
      await denied.end();
    }

    const connection = await server.connect({
      infileStreamFactory(name) {
        factoryCalls++;
        assert.equal(name, "replace.tsv");
        return Readable.from([Buffer.from("1\treplaced\n2\tadded\n")]);
      },
    });
    try {
      await connection.query("START TRANSACTION");
      const [result] = await connection.query(
        "LOAD DATA LOCAL INFILE 'replace.tsv' REPLACE INTO TABLE replace_import",
      );
      assert.equal(result.affectedRows, 3);
      assert.match(result.info, /Records: 2  Deleted: 1  Skipped: 0/);
      assert.deepEqual((await connection.query("SELECT * FROM replace_import ORDER BY id"))[0], [
        { id: 1, v: "replaced" },
        { id: 2, v: "added" },
      ]);
      await connection.query("ROLLBACK");
      assert.deepEqual((await connection.query("SELECT * FROM replace_import"))[0], [
        { id: 1, v: "original" },
      ]);
      assert.equal(factoryCalls, 1);
    } finally {
      await connection.end();
    }
  }, { executable }),
);

test("LOCAL INFILE handles uneven rows, defaults, warnings, and transaction rollback", () =>
  withServer(async server => {
    await server.query("SET GLOBAL local_infile=ON");
    await server.query("CREATE TABLE uneven_import (id INT PRIMARY KEY, value VARCHAR(40) DEFAULT 'fallback')");
    const connection = await server.connect({
      infileStreamFactory(name) {
        assert.equal(name, "uneven.tsv");
        return Readable.from([Buffer.from(
          "id\tvalue\n1\talpha\n2\n3\t\n4\tgamma\textra\n",
        )]);
      },
    });
    try {
      await connection.query("START TRANSACTION");
      const [result] = await connection.query(
        "LOAD DATA LOCAL INFILE 'uneven.tsv' INTO TABLE uneven_import IGNORE 1 LINES",
      );
      assert.equal(result.affectedRows, 4);
      const warnings = (await connection.query("SHOW WARNINGS"))[0];
      assert.deepEqual(warnings.map(row => row.Code), [1261, 1262]);
      assert.deepEqual(
        (await connection.query("SELECT id, value FROM uneven_import ORDER BY id"))[0],
        [
          { id: 1, value: "alpha" },
          { id: 2, value: "" },
          { id: 3, value: "" },
          { id: 4, value: "gamma" },
        ],
      );
      await connection.query("ROLLBACK");
      assert.deepEqual((await connection.query("SELECT * FROM uneven_import"))[0], []);
    } finally {
      await connection.end();
    }
  }, { executable }),
);

test("LOCAL INFILE distinguishes missing selected fields and omitted columns in warning order", () =>
  withServer(async server => {
    await server.query("SET GLOBAL local_infile=ON");
    await server.query(`CREATE TABLE load_shape (
      id INT PRIMARY KEY, n INT DEFAULT 9, v VARCHAR(8), omitted INT DEFAULT 27
    )`);
    const db = await server.connect();
    try {
      const [result] = await db.query({
        sql: "LOAD DATA LOCAL INFILE 'mixed.tsv' INTO TABLE load_shape (id, n, v)",
        infileStreamFactory: () => Readable.from([
          Buffer.from("1\n1\t7\tduplicate\textra\n2\t9\t\n3\t8\tok\t\n"),
        ]),
      });
      assert.equal(result.affectedRows, 3);
      assert.deepEqual((await db.query("SHOW WARNINGS"))[0].map(w=>w.Code), [1261,1261,1265,1062,1262]);
      assert.deepEqual((await db.query("SELECT * FROM load_shape ORDER BY id"))[0], [
        {id:1,n:0,v:null,omitted:27},
        {id:2,n:9,v:"",omitted:27},
        {id:3,n:8,v:"ok",omitted:27},
      ]);
    } finally {
      await db.end();
    }
  }, {executable}),
);

test("LOCAL INFILE locates a split line marker after skipping headers", () =>
  withServer(async server => {
    await server.query("SET GLOBAL local_infile=ON");
    await server.query("CREATE TABLE marked(id INT PRIMARY KEY, v VARCHAR(20))");
    const db = await server.connect();
    try {
      const [result] = await db.query({
        sql: "LOAD DATA LOCAL INFILE 'tagged.tsv' INTO TABLE marked LINES STARTING BY 'data:' IGNORE 2 LINES",
        infileStreamFactory: () => Readable.from([
          Buffer.from("heading\ndata:9\tignored\nno marker\nprefix da"),
          Buffer.from("ta:1\tfirst\ndata:2\tsecond\nno marker"),
        ]),
      });
      assert.equal(result.affectedRows, 2);
      assert.equal(result.warningStatus, 0);
      assert.deepEqual((await db.query("SELECT * FROM marked ORDER BY id"))[0], [
        {id:1,v:"first"}, {id:2,v:"second"},
      ]);
    } finally {
      await db.end();
    }
  }, {executable}),
);

test("LOCAL INFILE supports user variables in SET expressions without leaking state", () =>
  withServer(async server => {
    await server.query("SET GLOBAL local_infile=ON");
    await server.query("CREATE TABLE variables_import (id INT PRIMARY KEY, label VARCHAR(80))");
    let factoryCalls = 0;
    const db = await server.connect({
      infileStreamFactory(name) {
        factoryCalls++;
        assert.equal(name, "variables.tsv");
        return Readable.from([Buffer.from("1\tO'Reilly\tunused\n")]);
      },
    });
    const other = await server.connect();
    try {
      await db.query("START TRANSACTION");
      await db.query(
        "LOAD DATA LOCAL INFILE 'variables.tsv' INTO TABLE variables_import (id, @raw, @ignored) SET label=CONCAT('item-', @raw)",
      );
      assert.deepEqual((await db.query("SELECT * FROM variables_import"))[0], [
        { id: 1, label: "item-O'Reilly" },
      ]);
      await db.query("ROLLBACK");
      assert.deepEqual((await db.query("SELECT * FROM variables_import"))[0], []);

      await db.query(
        "LOAD DATA LOCAL INFILE 'variables.tsv' INTO TABLE variables_import (id, @raw, @ignored) SET label=CONCAT('item-', @raw)",
      );
      assert.deepEqual((await db.query("SELECT * FROM variables_import"))[0], [
        { id: 1, label: "item-O'Reilly" },
      ]);
      assert.deepEqual((await other.query("SELECT @raw AS raw"))[0], [{ raw: null }]);

      await db.query("TRUNCATE TABLE variables_import");
      await db.query(
        "LOAD DATA LOCAL INFILE 'variables.tsv' INTO TABLE variables_import (id, @raw, @ignored) SET label='fixed label'",
      );
      assert.deepEqual((await db.query("SELECT * FROM variables_import"))[0], [
        { id: 1, label: "fixed label" },
      ]);

      await assert.rejects(
        db.query(
          "LOAD DATA LOCAL INFILE 'variables.tsv' INTO TABLE variables_import (id, @raw, @ignored) SET missing='x'",
        ),
        { errno: 1054 },
      );
      assert.equal(factoryCalls, 3, "unknown SET targets are rejected before requesting the file");
    } finally {
      await db.end();
      await other.end();
    }
  }, { executable }),
);

test("LOCAL INFILE assignments see prior targets, session values and skipped duplicate rows", () =>
  withServer(async server => {
    await server.query("SET GLOBAL local_infile=ON");
    await server.query("CREATE TABLE mapped_import (id INT PRIMARY KEY, label VARCHAR(30), tag VARCHAR(40))");
    const db = await server.connect();
    try {
      await db.query("SET @source='feed-'");
      await db.beginTransaction();
      const [result] = await db.query({
        sql: "LOAD DATA LOCAL INFILE 'rows.tsv' INTO TABLE mapped_import (id, @word) " +
             "SET label=UPPER(@word), tag=CONCAT(@source, label)",
        infileStreamFactory: () => Readable.from([Buffer.from("1\talpha\n2\n1\tskipped\n")]),
      });
      assert.equal(result.affectedRows, 2);
      assert.equal(result.warningStatus, 1);
      assert.deepEqual((await db.query("SELECT * FROM mapped_import ORDER BY id"))[0], [
        {id:1,label:"ALPHA",tag:"feed-ALPHA"},
        {id:2,label:null,tag:null},
      ]);
      await db.rollback();
      assert.deepEqual((await db.query("SELECT @word AS w, @source AS s"))[0], [{w:"skipped",s:"feed-"}]);
      assert.deepEqual((await db.query("SELECT * FROM mapped_import"))[0], []);
    } finally {
      await db.end();
    }
  }, {executable}),
);
