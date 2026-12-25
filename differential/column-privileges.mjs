import assert from "node:assert/strict";

export async function columnPrivileges(admin, connect) {
  const account = "'column_editor'@'localhost'";
  const grant = rights => "GRANT " + rights + " ON ddl_test.column_stock TO " + account;
  const revoke = rights => "REVOKE " + rights + " ON ddl_test.column_stock FROM " + account;
  const metadata = `SELECT GRANTEE,COLUMN_NAME,PRIVILEGE_TYPE,IS_GRANTABLE
    FROM information_schema.COLUMN_PRIVILEGES WHERE TABLE_SCHEMA='ddl_test'
    AND TABLE_NAME='column_stock' ORDER BY COLUMN_NAME,PRIVILEGE_TYPE`;
  const results = [];
  let db;
  async function snapshot() {
    results.push((await db.query("SHOW GRANTS"))[0].map(row => Object.values(row)[0]).sort());
    results.push((await db.query(metadata))[0]);
  }
  async function denied(sql, errno, params) {
    await assert.rejects(params ? db.execute(sql,params) : db.query(sql), {errno,sqlState:"42000"}, sql);
    results.push(errno);
  }
  try {
    await admin.query("CREATE TABLE column_stock(id INT PRIMARY KEY, qty INT, secret INT DEFAULT 3)");
    await admin.query("INSERT INTO column_stock VALUES(1,5,42)");
    await admin.query("CREATE USER " + account);
    await admin.query(grant("SELECT (id), INSERT (qty,id), UPDATE (qty)"));
    await assert.rejects(admin.query(grant("SELECT (qty,missing)")),{errno:1054});
    db = await connect("column_editor");
    await snapshot();
    results.push((await db.query("SELECT id FROM column_stock"))[0]);
    results.push((await db.query("SELECT id AS item FROM column_stock ORDER BY item"))[0]);
    results.push((await db.query("SELECT a.id AS item FROM column_stock AS a JOIN column_stock AS b ON a.id=b.id ORDER BY item"))[0]);
    results.push((await db.query("SELECT a.id FROM column_stock AS a JOIN column_stock AS b USING (id) ORDER BY a.id"))[0]);
    await denied("SELECT a.* FROM column_stock AS a JOIN column_stock AS b USING(id)",1142);
    await denied("SELECT a.qty FROM column_stock AS a JOIN column_stock AS b ON a.id=b.id",1143);
    await denied("SELECT a.id FROM column_stock AS a JOIN column_stock AS b ON a.secret=b.id",1143);
    await denied("SELECT a.id FROM column_stock AS a JOIN column_stock AS b ON a.id=b.id WHERE b.secret=42",1143);
    await denied("SELECT id AS secret FROM column_stock WHERE secret=42 ORDER BY secret",1143);
    await admin.query("CREATE DEFINER=" + account + " VIEW column_public AS SELECT id FROM column_stock");
    results.push((await admin.query("SELECT id FROM column_public"))[0]);
    results.push((await db.query("SELECT COUNT(*) AS n FROM column_stock"))[0]);
    await denied("SELECT qty FROM column_stock",1143);
    await denied("SELECT * FROM column_stock",1142);
    await denied("SELECT id FROM column_stock WHERE secret=42",1143);
    await denied("SELECT id FROM column_stock ORDER BY secret",1143);
    await denied("UPDATE column_stock SET secret=0",1143);
    await denied("INSERT INTO column_stock VALUES(3,1,999)",1142);
    await denied("INSERT INTO column_stock(id,secret) VALUES(3,2)",1143);
    await denied("DELETE FROM column_stock",1142);
    await db.execute("INSERT INTO column_stock(id,qty) VALUES(?,?)",[2,4]);
    await db.query("UPDATE column_stock SET qty=0 WHERE id=2");
    const update = "UPDATE column_stock SET qty=qty+1 WHERE id=?";
    await denied(update,1143,[2]);
    await admin.query("CREATE ROLE 'column_extra'");
    await admin.query("GRANT SELECT(qty) ON ddl_test.column_stock TO 'column_extra'");
    await admin.query("GRANT 'column_extra' TO " + account);
    await db.query("SET ROLE ALL");
    results.push((await db.query("SELECT qty FROM column_stock ORDER BY id"))[0]);
    await admin.query("REVOKE SELECT(qty) ON ddl_test.column_stock FROM 'column_extra'");
    await denied("SELECT qty FROM column_stock",1143);
    await db.query("SET ROLE NONE");
    await admin.query("DROP ROLE 'column_extra'");
    await admin.query(grant("SELECT (qty)"));
    await db.execute(update,[2]);
    await snapshot();
    results.push((await db.query("SELECT s.id,s.qty FROM column_stock s ORDER BY s.id"))[0]);
    await assert.rejects(admin.query(revoke("SELECT(secret)")),{errno:1147});
    await admin.query(revoke("SELECT(qty)"));
    await denied(update,1143,[2]);
    await admin.query(grant("SELECT (qty,secret)"));
    results.push((await db.query("SELECT * FROM column_stock ORDER BY id"))[0]);
    assert.deepEqual(results.at(-1),[{id:1,qty:5,secret:42},{id:2,qty:1,secret:3}]);
    results.push((await db.query("SELECT s.* FROM column_stock AS s JOIN column_stock AS t USING(id) ORDER BY s.id"))[0]);
    await admin.query(grant("SELECT"));
    await admin.query(revoke("SELECT(id)"));
    await snapshot();
    await admin.query(revoke("SELECT"));
    await assert.rejects(admin.query("SELECT * FROM column_public"),{errno:1356});
    await denied("SELECT id FROM column_stock",1142);
    await admin.query(grant("DELETE, SELECT(id), REFERENCES (qty)"));
    await snapshot();
    await admin.query(revoke("INSERT (id,qty)"));
    await denied("INSERT INTO column_stock(id,qty) VALUES(3,2)",1142);
    await admin.query(revoke("SELECT(id)"));
    await admin.query(grant("UPDATE"));
    await admin.query(revoke("UPDATE(qty)"));
    await denied("UPDATE column_stock SET qty=qty+1",1143);
    await db.query("UPDATE column_stock SET qty=2");
    return results;
  } finally {
    await db?.end();
    await admin.query("DROP VIEW IF EXISTS column_public");
    await admin.query("DROP USER IF EXISTS " + account);
    await admin.query("DROP TABLE IF EXISTS column_stock");
  }
}

export async function referencesPrivileges(admin, connect) {
  const account = "'reference_editor'@'localhost'";
  const grant = rights => "GRANT " + rights + " ON ddl_test.* TO " + account;
  const results = [];
  let db;
  async function status(sql) {
    try {
      await db.query(sql);
      results.push({status: "ok"});
    } catch (error) {
      results.push({status: "error", errno: error.errno, sqlState: error.sqlState});
    }
  }
  try {
    await admin.query("CREATE TABLE reference_parent(id INT PRIMARY KEY)");
    await admin.query("CREATE TABLE reference_alter(parent_id INT)");
    await admin.query("CREATE USER " + account);
    await admin.query(grant("CREATE, ALTER, INSERT"));
    db = await connect("reference_editor");

    // MySQL 8.4 ignores inline REFERENCES; newer releases enforce it.
    await status("CREATE TABLE reference_inline(parent_id INT REFERENCES reference_parent(id))");
    await status("ALTER TABLE reference_alter ADD CONSTRAINT fk_reference_parent FOREIGN KEY(parent_id) REFERENCES reference_parent(id)");
    await admin.query("GRANT REFERENCES (id) ON ddl_test.reference_parent TO " + account);
    await status("ALTER TABLE reference_alter ADD CONSTRAINT fk_reference_parent FOREIGN KEY(parent_id) REFERENCES reference_parent(id)");
    await admin.query("GRANT REFERENCES ON ddl_test.reference_parent TO " + account);
    await status("ALTER TABLE reference_alter ADD CONSTRAINT fk_reference_parent FOREIGN KEY(parent_id) REFERENCES reference_parent(id)");
    return results;
  } finally {
    await db?.end();
    await admin.query("DROP USER IF EXISTS " + account);
    for (const name of ["reference_inline", "reference_alter", "reference_parent"]) {
      await admin.query("DROP TABLE IF EXISTS " + name);
    }
  }
}

// A grant on a definer view exposes its named output columns, never the
// underlying table or the other columns of the view.
export async function viewColumnPrivileges(admin, connect) {
  const account = "'view_columns'@'localhost'";
  let reader;
  try {
    await admin.query("CREATE TABLE view_stock(id INT, qty INT, secret INT)");
    await admin.query("INSERT INTO view_stock VALUES(1,2,3)");
    await admin.query("CREATE VIEW stock_public AS SELECT id AS item,qty,secret FROM view_stock");
    await admin.query("CREATE USER " + account);
    await admin.query("GRANT SELECT(item,qty) ON ddl_test.stock_public TO " + account);
    reader = await connect("view_columns");
    const read = async sql => (await reader.query(sql))[0];
    const visible = await read("SELECT item,qty FROM stock_public");
    assert.deepEqual(visible, [{item:1,qty:2}]);
    for (const [sql,errno] of [
      ["SELECT secret FROM stock_public",1143],
      ["SELECT * FROM stock_public",1142],
      ["SELECT item FROM stock_public WHERE secret>0",1143],
      ["SELECT id FROM view_stock",1142],
    ]) {
      await assert.rejects(read(sql), {errno,sqlState:"42000"},sql);
    }
    const views = await read("SELECT TABLE_NAME FROM information_schema.VIEWS WHERE TABLE_SCHEMA='ddl_test' AND TABLE_NAME='stock_public'");
    const columns = await read("SELECT TABLE_NAME,COLUMN_NAME FROM information_schema.COLUMNS WHERE TABLE_SCHEMA='ddl_test' AND TABLE_NAME IN ('stock_public','view_stock') ORDER BY COLUMN_NAME");
    assert.deepEqual(views, [{TABLE_NAME:"stock_public"}]);
    assert.deepEqual(columns, ["item","qty"].map(COLUMN_NAME => ({TABLE_NAME:"stock_public",COLUMN_NAME})));
    return {visible,views,columns};
  } finally {
    await reader?.end();
    await admin.query("DROP VIEW IF EXISTS stock_public");
    await admin.query("DROP USER IF EXISTS " + account);
    await admin.query("DROP TABLE IF EXISTS view_stock");
  }
}

export async function projectedViewPrivileges(admin, connect) {
  const account = "'stack_reader'@'localhost'";
  let reader;
  try {
    await admin.query("CREATE TABLE projection_stock(id INT PRIMARY KEY, qty INT, secret INT)");
    await admin.query("CREATE TABLE projection_labels(id INT PRIMARY KEY, label VARCHAR(10))");
    await admin.query("INSERT INTO projection_stock VALUES(1,2,3)");
    await admin.query("INSERT INTO projection_labels VALUES(1,'red')");
    await admin.query("CREATE VIEW stock_v AS SELECT id AS item,qty,secret FROM projection_stock");
    await admin.query("CREATE VIEW nested_v AS SELECT item AS sku,qty AS amount,secret FROM stock_v");
    await admin.query("CREATE VIEW joined_v AS SELECT s.id AS item,l.label,s.secret FROM projection_stock s JOIN projection_labels l ON s.id=l.id");
    await admin.query("CREATE VIEW computed_v AS SELECT id,qty+1 AS next_qty,secret FROM projection_stock");
    await admin.query("CREATE USER " + account);
    await admin.query("GRANT SELECT(sku,amount) ON ddl_test.nested_v TO " + account);
    await admin.query("GRANT SELECT(item,label) ON ddl_test.joined_v TO " + account);
    await admin.query("GRANT SELECT(next_qty) ON ddl_test.computed_v TO " + account);
    reader = await connect("stack_reader");
    const read = async sql => (await reader.query(sql))[0];
    const nested = await read("SELECT sku,amount FROM nested_v");
    const joined = await read("SELECT item,label FROM joined_v");
    const computed = await read("SELECT next_qty FROM computed_v");
    assert.deepEqual(nested, [{sku:1,amount:2}]);
    assert.deepEqual(joined, [{item:1,label:"red"}]);
    assert.deepEqual(computed, [{next_qty:3}]);
    await assert.rejects(read("SELECT item FROM stock_v"), {errno:1142});
    for (const view of ["computed_v","joined_v","nested_v"]) {
      await assert.rejects(read("SELECT secret FROM " + view), {errno:1143});
    }
    const fields = await read("SELECT TABLE_NAME,COLUMN_NAME,ORDINAL_POSITION,DATA_TYPE,IS_NULLABLE FROM information_schema.COLUMNS WHERE TABLE_SCHEMA='ddl_test' ORDER BY TABLE_NAME,ORDINAL_POSITION");
    assert.equal(fields.length, 5);
    return {nested, joined, computed, fields};
  } finally {
    await reader?.end();
    await admin.query("DROP USER IF EXISTS " + account);
    for (const name of ["computed_v","joined_v","nested_v","stock_v"]) {
      await admin.query("DROP VIEW IF EXISTS " + name);
    }
    await admin.query("DROP TABLE IF EXISTS projection_labels");
    await admin.query("DROP TABLE IF EXISTS projection_stock");
  }
}

// Metadata must also be available when the view has no rows.
export async function arithmeticViewFields(admin) {
  try {
    await admin.query("CREATE TABLE view_amounts(id INT PRIMARY KEY,qty INT,price DECIMAL(9,2) NOT NULL,units INT UNSIGNED NOT NULL)");
    await admin.query("CREATE TABLE view_names(id INT PRIMARY KEY,name VARCHAR(18) NOT NULL)");
    await admin.query(`CREATE VIEW view_totals AS SELECT s.id,s.qty+1 AS inc,
        s.units*2 AS double_units,s.price*s.qty AS cost,s.price+1 AS markup,l.name,l.id AS label_id
      FROM view_amounts s LEFT JOIN view_names l USING(id)`);
    const [fields] = await admin.query(`SELECT COLUMN_NAME,DATA_TYPE,COLUMN_TYPE,IS_NULLABLE,NUMERIC_PRECISION,NUMERIC_SCALE
      FROM information_schema.COLUMNS WHERE TABLE_SCHEMA='ddl_test' AND TABLE_NAME='view_totals'
      ORDER BY ORDINAL_POSITION`);
    assert.equal(fields.length,7);
    return fields;
  } finally {
    await admin.query("DROP VIEW IF EXISTS view_totals");
    await admin.query("DROP TABLE IF EXISTS view_names");
    await admin.query("DROP TABLE IF EXISTS view_amounts");
  }
}

export async function writableViewPrivileges(admin, connect) {
  const account = "'vw_writer'@'localhost'";
  let writer;
  try {
    await admin.query("CREATE TABLE write_stock(id INT PRIMARY KEY, qty INT, secret INT DEFAULT 3)");
    await admin.query("INSERT INTO write_stock VALUES(1,2,3)");
    await admin.query("CREATE VIEW write_stock_v AS SELECT id AS item,qty AS amount,secret FROM write_stock");
    await admin.query("CREATE USER " + account);
    await admin.query("GRANT SELECT(item),INSERT(item,amount),UPDATE(amount) ON ddl_test.write_stock_v TO " + account);
    writer = await connect("vw_writer");
    const denied = (sql,errno) => assert.rejects(writer.query(sql), {errno,sqlState:"42000"},sql);
    const insert = (await writer.query("INSERT INTO write_stock_v(item,amount) VALUES(2,12)"))[0].affectedRows;
    await denied("INSERT INTO write_stock_v(item,secret) VALUES(3,99)",1143);
    const update = (await writer.query("UPDATE write_stock_v SET amount=10 WHERE item=1"))[0].affectedRows;
    await denied("UPDATE write_stock_v SET amount=amount+1 WHERE item=1",1143);
    await denied("UPDATE write_stock_v SET secret=77 WHERE item=2",1143);
    await denied("UPDATE write_stock_v SET amount=4 WHERE secret=3",1143);
    await denied("SELECT * FROM write_stock",1142);
    await denied("DELETE FROM write_stock_v WHERE item=1",1142);
    const visible = (await writer.query("SELECT item FROM write_stock_v ORDER BY item"))[0];
    const rows = (await admin.query("SELECT * FROM write_stock ORDER BY id"))[0];
    assert.deepEqual(rows,[{id:1,qty:10,secret:3},{id:2,qty:12,secret:3}]);
    return {insert,update,visible,rows};
  } finally {
    await writer?.end();
    await admin.query("DROP USER IF EXISTS " + account);
    await admin.query("DROP VIEW IF EXISTS write_stock_v");
    await admin.query("DROP TABLE IF EXISTS write_stock");
  }
}

export async function viewDefinerWrites(admin, connect) {
  const writer = "'vw_writer'@'localhost'", owner = "'vw_owner'@'localhost'";
  let db;
  try {
    await admin.query("CREATE TABLE owner_stock(id INT PRIMARY KEY, qty INT, secret INT DEFAULT 3)");
    await admin.query("INSERT INTO owner_stock VALUES(1,2,3)");
    await admin.query("CREATE USER " + owner);
    await admin.query("GRANT SELECT(id,qty),INSERT(id,qty),UPDATE(qty) ON ddl_test.owner_stock TO " + owner);
    await admin.query("CREATE DEFINER=" + owner + " VIEW owner_v AS SELECT id AS item,qty AS amount FROM owner_stock");
    await admin.query("CREATE USER " + writer);
    await admin.query("GRANT SELECT,INSERT,UPDATE ON ddl_test.owner_v TO " + writer);
    db = await connect("vw_writer");
    const insert = (await db.query("INSERT INTO owner_v(item,amount) VALUES(2,12)"))[0].affectedRows;
    const update = (await db.query("UPDATE owner_v SET amount=amount+1 WHERE item=1"))[0].affectedRows;
    const denied = sql => assert.rejects(db.query(sql),{errno:1356,sqlState:"HY000"});
    await denied("UPDATE owner_v SET item=3 WHERE item=2");
    const visible = (await db.query("SELECT * FROM owner_v ORDER BY item"))[0];
    await admin.query("REVOKE SELECT(qty) ON ddl_test.owner_stock FROM " + owner);
    await denied("UPDATE owner_v SET amount=amount+1 WHERE item=1");
    assert.equal((await db.query("UPDATE owner_v SET amount=4 WHERE item=1"))[0].affectedRows,1);
    await admin.query("REVOKE SELECT(id) ON ddl_test.owner_stock FROM " + owner);
    await denied("UPDATE owner_v SET amount=8 WHERE item=1");
    await admin.query("GRANT SELECT(id,qty) ON ddl_test.owner_stock TO " + owner);
    await db.query("UPDATE owner_v SET amount=3 WHERE item=1");
    await admin.query("REVOKE INSERT(qty) ON ddl_test.owner_stock FROM " + owner);
    await denied("INSERT INTO owner_v(item,amount) VALUES(3,42)");
    await denied("INSERT INTO owner_v VALUES(3,42)");
    await db.query("INSERT INTO owner_v(item) VALUES(3)");
    assert.deepEqual((await admin.query("SELECT * FROM owner_stock WHERE id=3"))[0],[{id:3,qty:null,secret:3}]);
    await admin.query("DELETE FROM owner_stock WHERE id=3");
    await admin.query("REVOKE UPDATE(qty) ON ddl_test.owner_stock FROM " + owner);
    await denied("UPDATE owner_v SET amount=4 WHERE item=1");
    const rows = (await admin.query("SELECT * FROM owner_stock ORDER BY id"))[0];
    assert.deepEqual(rows,[{id:1,qty:3,secret:3},{id:2,qty:12,secret:3}]);
    return {insert,update,visible,rows};
  } finally {
    await db?.end();
    await admin.query("DROP VIEW IF EXISTS owner_v");
    await admin.query("DROP USER IF EXISTS " + writer);
    await admin.query("DROP USER IF EXISTS " + owner);
    await admin.query("DROP TABLE IF EXISTS owner_stock");
  }
}

// A definer can lose access to one projected column without losing access to
// every query on the view. Filters inside the view are always dependencies.
export async function viewDefinerReads(admin, connect) {
  const reader = "'vw_reader'@'localhost'", owner = "'vw_owner'@'localhost'";
  let db;
  try {
    await admin.query("CREATE TABLE read_stock(id INT PRIMARY KEY, qty INT, secret INT)");
    await admin.query("INSERT INTO read_stock VALUES(1,2,3)");
    await admin.query("CREATE USER " + owner);
    await admin.query("GRANT SELECT(id,qty) ON ddl_test.read_stock TO " + owner);
    await admin.query("CREATE DEFINER=" + owner + " VIEW read_v AS SELECT id AS item,qty AS amount FROM read_stock");
    await admin.query("CREATE DEFINER=" + owner + " VIEW filtered_v AS SELECT id AS item,qty AS amount FROM read_stock WHERE qty>0");
    await admin.query("CREATE DEFINER=" + owner + " VIEW amount_v AS SELECT id AS item,qty+1 AS total FROM read_stock");
    await admin.query("CREATE USER " + reader);
    for (const v of ["read_v","filtered_v","amount_v"]) await admin.query("GRANT SELECT ON ddl_test." + v + " TO " + reader);
    db = await connect("vw_reader");
    const denied = sql => assert.rejects(db.query(sql), {errno:1356,sqlState:"HY000"},sql);
    const before = (await db.query("SELECT * FROM read_v"))[0];
    await admin.query("REVOKE SELECT(qty) ON ddl_test.read_stock FROM " + owner);
    const visible = (await db.query("SELECT item FROM read_v"))[0];
    assert.deepEqual((await db.query("SELECT item FROM amount_v"))[0],visible);
    await denied("SELECT total FROM amount_v");
    assert.deepEqual((await db.query("SELECT item AS amount FROM read_v ORDER BY amount"))[0],[{amount:1}]);
    assert.deepEqual((await db.query("SELECT x.item FROM read_v x JOIN read_v y ON x.item=y.item"))[0],visible);
    assert.deepEqual((await db.query("SELECT item FROM read_v GROUP BY item"))[0],visible);
    await denied("SELECT amount FROM read_v");
    await denied("SELECT * FROM read_v");
    await denied("SELECT item FROM read_v WHERE amount>0");
    await denied("SELECT item FROM read_v ORDER BY amount");
    await denied("SELECT item FROM filtered_v");
    const count = (await db.query("SELECT COUNT(*) AS n FROM read_v"))[0];
    await admin.query("REVOKE SELECT(id) ON ddl_test.read_stock FROM " + owner);
    await denied("SELECT COUNT(*) AS n FROM read_v");
    return {before,visible,count};
  } finally {
    await db?.end();
    for (const v of ["read_v","filtered_v","amount_v"]) await admin.query("DROP VIEW IF EXISTS " + v);
    await admin.query("DROP USER IF EXISTS " + reader);
    await admin.query("DROP USER IF EXISTS " + owner);
    await admin.query("DROP TABLE IF EXISTS read_stock");
  }
}
