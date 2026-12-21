import assert from "node:assert/strict";
import { resolve } from "node:path";
import { randomUUID } from "node:crypto";
import { MyLiteDB } from "./index.mjs";
const { default: mysql } = await import(resolve(process.argv[3]));
async function compare(version) {
  const schema = "mylite_" + randomUUID().replaceAll("-", "");
  const profile = version.slice(0, version.lastIndexOf("."));
  const config = {
    socketPath: resolve(process.argv[2], version + ".s"),
    user: "root",
    flags: "-IGNORE_SPACE",
    dateStrings: true,
    charset: "utf8mb4",
  };
  const server = await mysql.createConnection(config);
  const db = new MyLiteDB({ version: profile });
  let count = 0;
  const run = async (sql, local = db, remote = server) => {
    let rows, error;
    try {
      [rows] = await remote.query(sql);
    } catch (e) {
      if (e.fatal || !e.errno) throw e;
      error = e;
    }
    if (error) {
      assert.throws(
        () => local.query(sql),
        { errno: error.errno, sqlState: error.sqlState },
        sql,
      );
    } else {
      const result = local.query(sql);
      if (Array.isArray(rows)) assert.deepEqual(result.rows, rows, sql);
      else if (/^(INSERT|UPDATE|DELETE)/.test(sql))
        assert.equal(result.affectedRows, rows.affectedRows, sql);
    }
    count++;
  };
  try {
    assert.equal((await server.query("SELECT VERSION() v"))[0][0].v, version);
    await server.query("CREATE DATABASE " + schema);
    await server.query("USE " + schema);
    for (const sql of [
      "CREATE TABLE inventory(id INT PRIMARY KEY AUTO_INCREMENT,qty INT DEFAULT 1)",
      "INSERT INTO inventory(qty) VALUES(3),(7)",
      "CREATE TABLE backup LIKE inventory",
      "ALTER TABLE backup ALTER COLUMN qty SET DEFAULT 5",
      "INSERT INTO backup(id) VALUES(NULL)",
      "SELECT * FROM backup",
      "ALTER TABLE backup ALTER COLUMN qty DROP DEFAULT",
      "RENAME TABLE backup TO archived",
      "ALTER TABLE archived RENAME TO history",
      "TRUNCATE TABLE history",
      "INSERT INTO history(id) VALUES(NULL)",
      "INSERT INTO history(qty) VALUES(NULL)",
      "SELECT * FROM history",
      "SELECT * FROM inventory ORDER BY id",
    ])
      await run(sql);
    for (const sql of [
      "CREATE TRIGGER positive_qty BEFORE INSERT ON inventory FOR EACH ROW SET NEW.qty=ABS(NEW.qty)",
      "INSERT INTO inventory(qty) VALUES(-8)",
      "CREATE TRIGGER adjust_qty BEFORE UPDATE ON inventory FOR EACH ROW SET NEW.qty=NEW.qty+OLD.qty",
      "CREATE PROCEDURE change_qty(IN delta INT) BEGIN UPDATE inventory SET qty=delta WHERE id=1; INSERT INTO history(qty) VALUES(delta); END",
      "CALL change_qty(4)",
      "SELECT * FROM inventory ORDER BY id",
      "SELECT * FROM history ORDER BY id",
      "CREATE VIEW large_stock AS SELECT * FROM inventory WHERE qty>7",
      "UPDATE large_stock SET qty=1",
      "INSERT INTO large_stock(qty) VALUES(22)",
      "DELETE FROM large_stock WHERE qty=22",
      "SELECT * FROM inventory ORDER BY id",
    ])
      await run(sql);
    await run(
      "CREATE FUNCTION double_qty(q INT) RETURNS INT DETERMINISTIC RETURN q*2",
    );
    await run("SELECT double_qty(qty) AS result FROM inventory ORDER BY id");
    await run("DROP FUNCTION double_qty");
    for (const sql of [
      "DESCRIBE inventory",
      "SHOW COLUMNS FROM inventory",
      "SHOW VARIABLES LIKE 'transaction_isolation'",
      "SELECT @@autocommit AS ac,@@session.sql_mode AS mode,@@character_set_server AS cs,@@collation_server AS coll",
      "SELECT COLUMN_NAME,COLUMN_KEY,COLUMN_DEFAULT,EXTRA FROM information_schema.columns WHERE table_schema=DATABASE() AND table_name='inventory' ORDER BY ORDINAL_POSITION",
      "CREATE TABLE movements(id INT PRIMARY KEY,item INT,CONSTRAINT item_fk FOREIGN KEY(item) REFERENCES inventory(id))",
      "SELECT COLUMN_NAME,CONSTRAINT_NAME,REFERENCED_TABLE_NAME,REFERENCED_COLUMN_NAME FROM information_schema.key_column_usage WHERE table_schema=DATABASE() AND table_name='movements' ORDER BY COLUMN_NAME",
    ])
      await run(sql);
    await run("CREATE TABLE balances(id INT PRIMARY KEY,n INT,INDEX idx(n))");
    await run("INSERT INTO balances VALUES(1,10),(2,20),(3,30)");
    const other = db.session(),
      conn = await mysql.createConnection({ ...config, database: schema });
    const second = (sql) => run(sql, other, conn);
    try {
      await run("BEGIN");
      await second("BEGIN");
      await run("UPDATE balances SET n=11 WHERE id=1");
      await second(
        "SELECT id FROM balances ORDER BY id FOR UPDATE SKIP LOCKED",
      );
      await second("UPDATE balances SET n=22 WHERE id=2");
      await second("COMMIT");
      await run("COMMIT");
      await run("SELECT * FROM balances ORDER BY id");
      await run("SELECT * FROM balances WHERE n=22");
      await run("SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED");
      await run("SELECT @@transaction_isolation AS lvl");
      await run("BEGIN");
      await run("SELECT * FROM balances ORDER BY id");
      await second("UPDATE balances SET n=33 WHERE id=3");
      await run("SELECT * FROM balances ORDER BY id");
      await run("COMMIT");
      await run("SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ");
      await run("BEGIN");
      await run("SELECT * FROM balances ORDER BY id");
      await second("UPDATE balances SET n=34 WHERE id=3");
      await run("SELECT * FROM balances ORDER BY id");
      await run("ROLLBACK");
    } finally {
      other.close();
      await conn.end();
    }
    await run("PREPARE find_item FROM 'SELECT qty FROM inventory WHERE id=?'");
    await run("SET @item=1");
    await run("EXECUTE find_item USING @item");
    await run("SET @item=2");
    await run("EXECUTE find_item USING @item");
    await run("DEALLOCATE PREPARE find_item");
    await run("EXECUTE find_item USING @item");
    const lookup = "SELECT '?' AS mark, qty FROM inventory WHERE id=?";
    const plan = db.prepare(lookup);
    assert.equal(plan.parameterCount, 1);
    for (const id of [1, 2, 3, 999]) {
      assert.deepEqual(
        plan.execute([id]).rows,
        (await server.execute(lookup, [id]))[0],
      );
      count++;
    }
    plan.close();
    assert.throws(() => plan.execute([1]), { errno: 1243 });
    for (const sql of [
      "INSERT INTO movements VALUES(1,1),(2,1),(3,2)",
      "SELECT i.id FROM inventory i WHERE EXISTS(SELECT 1 FROM movements m WHERE m.item=i.id) ORDER BY i.id",
      "SELECT i.id,(SELECT COUNT(*) FROM movements m WHERE m.item=i.id) AS n FROM inventory i ORDER BY i.id",
      "SELECT id,LAG(n) OVER(ORDER BY id) AS prev,LEAD(n) OVER(ORDER BY id) AS following_n FROM balances ORDER BY id",
      "SELECT id,SUM(n) OVER(ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS running,AVG(n) OVER() AS mean FROM balances ORDER BY id",
      "SELECT id,COUNT(*) OVER(PARTITION BY item) AS n FROM movements ORDER BY id",
    ])
      await run(sql);
    for (const sql of [
      `SELECT JSON_EXTRACT('[{"id":1},{"id":2}]','$[*].id') AS ids`,
      `SELECT JSON_EXTRACT('{"aa":2,"b":1}','$.*') AS vals`,
      `SELECT JSON_MERGE_PATCH('{"a":1,"b":2}','{"a":null,"c":3}') AS doc`,
      `SELECT JSON_ARRAY_APPEND('{"a":[1]}','$.a',2) AS doc`,
      `SELECT pos,id,title FROM JSON_TABLE('[{"id":1,"t":"hi"},{"id":2}]','$[*]' COLUMNS(pos FOR ORDINALITY,id INT PATH '$.id', title VARCHAR(20) PATH '$.t')) AS jt ORDER BY pos`,
    ])
      await run(sql);
    for (const sql of [
      "SET time_zone='+02:00'",
      "SELECT @@time_zone AS tz",
      "CREATE TABLE times(id INT PRIMARY KEY,ts TIMESTAMP(3),dt DATETIME(3))",
      "INSERT INTO times VALUES(1,'2024-03-01 00:10:00.456','2024-03-01 00:10:00.456')",
      "SET time_zone='-04:30'",
      "SELECT * FROM times",
      "SELECT HOUR(ts) AS hr FROM times WHERE ts='2024-02-29 17:40:00.456'",
      "SELECT CONVERT_TZ('2024-02-29 22:30:00','+00:00','+05:30') AS shift_time",
      "SET time_zone='SYSTEM'",
      "SELECT 'café' COLLATE utf8mb4_0900_ai_ci='CAFE' AS folded,'A' COLLATE utf8mb4_bin='a' AS exact_match",
    ])
      await run(sql);
    await run(
      "CREATE TABLE events(id INT PRIMARY KEY AUTO_INCREMENT, note VARCHAR(20))",
    );
    const peer = db.session(),
      connection = await mysql.createConnection({
        ...config,
        database: schema,
      });
    try {
      await run("BEGIN");
      await run("BEGIN", peer, connection);
      await run("INSERT INTO events(note) VALUES('left')");
      await run("INSERT INTO events(note) VALUES('right')", peer, connection);
      await run("COMMIT", peer, connection);
      await run("COMMIT");
      await run("SELECT * FROM events ORDER BY id");
    } finally {
      peer.close();
      await connection.end();
    }
    for (const sql of [
      "SELECT 1/2 AS half,1.00/4 AS quarter, 1/0 AS no_value",
      "SELECT '4.5'+2 AS v, '12xyz'=12 AS equal_prefix,'a'=0 AS zero_val",
      "SELECT * FROM inventory WHERE id='001'",
      "SELECT id FROM inventory WHERE qty BETWEEN 5 AND 10 ORDER BY id",
      "SELECT TRUNCATE(-12.345,2) AS amt,TRUNCATE(123,-1) AS tens",
      "SELECT SUBSTRING_INDEX('a.b.c','.',-2) AS part, BIT_COUNT(13) AS bits, BIN(12) AS binary_n, OCT(15) AS octal_n",
    ])
      await run(sql);
    // next
    console.log(version, count, "database checks passed");
  } finally {
    db.close();
    try {
      await server.query("DROP DATABASE IF EXISTS " + schema);
    } finally {
      await server.end();
    }
  }
}
await Promise.all(["8.4.10", "9.7.4", "26.7.0", "26.10.0"].map(compare));
