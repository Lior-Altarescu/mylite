import { MyLiteDB } from "./index.mjs";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
const reference = JSON.parse(
  readFileSync(new URL("./reference.json", import.meta.url)),
);
assert.throws(() => new MyLiteDB({ version: "5.7" }));
for (const [version, server] of Object.entries(reference.servers)) {
  const db = new MyLiteDB({ version });
  db.exec(reference.fixture);
  assert.deepEqual(db.query("SHOW TABLES").rows, []);
  const result = db
    .exec(reference.exercise, { rowMode: "array" })
    .flatMap((x) => x.rows ?? [])
    .map((row) => row.map((x) => x ?? "NULL").join("\t"))
    .join("\n");
  assert.equal(result, server.rows);
  db.exec(reference.fixture.split("ALTER TABLE")[0]);
  db.query("INSERT INTO accounts(email) VALUES ('a')");
  const child = db.fork();
  assert.equal(child.query("SELECT VERSION() AS v").rows[0].v, server.version);
  const q = (sql) => child.query(sql);
  assert.throws(() =>
    q("INSERT INTO accounts(email,status) VALUES ('b','bad')"),
  );
  assert.throws(() => q("INSERT INTO accounts(id,email) VALUES (-1,'other')"));
  assert.throws(() => q("INSERT INTO orders(id,account_id) VALUES (1,99)"));
  assert.throws(() =>
    q("INSERT INTO orders(id,account_id,amount) VALUES (1,1,-1)"),
  );
  assert.throws(() =>
    q("INSERT INTO orders(id,account_id,tax) VALUES (1,1,20)"),
  );
  q("INSERT INTO orders(id,account_id,amount) VALUES (1,1,12.325)");
  assert.deepEqual(q("SELECT amount,tax FROM orders").rows, [
    { amount: "12.33", tax: "2.47" },
  ]);
  q("CREATE UNIQUE INDEX u_amount ON orders(amount)");
  q("ALTER TABLE orders ADD COLUMN qty INT DEFAULT 2");
  q("ALTER TABLE orders RENAME COLUMN qty TO units");
  assert.throws(() =>
    q("ALTER TABLE orders ADD COLUMN foo INT, DROP COLUMN missing"),
  );
  assert.throws(() => q("SELECT foo FROM orders"));
  assert.throws(() =>
    q("INSERT INTO orders(id,account_id,amount) VALUES (2,1,12.33)"),
  );
  assert.match(
    q("SHOW CREATE TABLE orders").rows[0]["Create Table"],
    /u_amount/,
  );
  assert.equal(q("SELECT units FROM orders").rows[0].units, 2);
  assert.throws(() => db.query("SELECT units FROM orders"));
  assert.throws(() => q("DROP TABLE accounts"));
  q("BEGIN");
  q("DELETE FROM accounts");
  assert.deepEqual(q("SELECT * FROM orders").rows, []);
  q("ROLLBACK");
  assert.equal(q("SELECT * FROM orders").rows.length, 1);
  assert.equal(
    q(
      "SELECT COLUMN_NAME FROM information_schema.COLUMNS WHERE TABLE_NAME='orders' AND COLUMN_NAME='units'",
    ).rows.length,
    1,
  );
  child.exec(
    "CREATE TABLE p(id INT PRIMARY KEY); CREATE TABLE c(n INT REFERENCES p(id) ON UPDATE CASCADE ON DELETE SET NULL); INSERT INTO p VALUES(1); INSERT INTO c VALUES(1); UPDATE p SET id=2",
  );
  assert.deepEqual(q("SELECT n FROM c").rows, [{ n: version === "8.4" ? 1 : 2 }]);
  q("DELETE FROM p");
  assert.deepEqual(q("SELECT n FROM c").rows, [{ n: version === "8.4" ? 1 : null }]);
  child.exec(
    "CREATE TABLE strings(v VARCHAR(40), UNIQUE INDEX uk(v(3))); INSERT INTO strings VALUES ('abcdef')",
  );
  assert.throws(() => q("INSERT INTO strings VALUES ('abc0')"));
  assert.deepEqual(q("SELECT v FROM strings WHERE v='abc0'").rows, []);
  child.exec(
    "CREATE TABLE hidden (x INT, y INT AS (x+1) STORED INVISIBLE); INSERT INTO hidden VALUES (3)",
  );
  assert.deepEqual(q("SELECT * FROM hidden").rows, [{ x: 3 }]);
  assert.deepEqual(q("SELECT y FROM hidden").rows, [{ y: 4 }]);
  child.close();
  db.close();
  console.log(
    "DDL, referential integrity and branch checks passed for",
    version,
  );
}
