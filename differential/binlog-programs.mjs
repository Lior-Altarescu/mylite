import assert from "node:assert/strict";

async function verifyModes(sql) {
  const views = await sql("SELECT DEFINER,SECURITY_TYPE,CHECK_OPTION FROM information_schema.VIEWS WHERE TABLE_SCHEMA='ddl_test' AND TABLE_NAME='current_inventory'");
  assert.deepEqual(views, [{DEFINER:"qty_owner@localhost",SECURITY_TYPE:"INVOKER",CHECK_OPTION:"LOCAL"}]);
  const altered = await sql(`SELECT ROUTINE_NAME,SECURITY_TYPE,SQL_DATA_ACCESS,ROUTINE_COMMENT
    FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA='ddl_test'
    AND ROUTINE_NAME IN ('clip_qty','truncate_time') ORDER BY ROUTINE_NAME`);
  assert.deepEqual(altered, [
    {ROUTINE_NAME:"clip_qty",SECURITY_TYPE:"INVOKER",SQL_DATA_ACCESS:"CONTAINS SQL",ROUTINE_COMMENT:"clip"},
    {ROUTINE_NAME:"truncate_time",SECURITY_TYPE:"DEFINER",SQL_DATA_ACCESS:"NO SQL",ROUTINE_COMMENT:"truncate"},
  ]);
  const triggers = await sql("SELECT DEFINER,SQL_MODE FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA='ddl_test' AND TRIGGER_NAME='audit_qty'");
  assert.deepEqual(triggers, [{DEFINER:"qty_owner@localhost",SQL_MODE:"STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION"}]);
  const rows = await sql(`SELECT ROUTINE_NAME,SQL_MODE FROM information_schema.ROUTINES
    WHERE ROUTINE_SCHEMA='ddl_test' AND ROUTINE_NAME IN ('clip_qty','truncate_time','twice_qty')
    ORDER BY ROUTINE_NAME`);
  assert.deepEqual(rows, [
    {ROUTINE_NAME:"clip_qty",SQL_MODE:""},
    {ROUTINE_NAME:"truncate_time",SQL_MODE:"STRICT_ALL_TABLES,TIME_TRUNCATE_FRACTIONAL"},
    {ROUTINE_NAME:"twice_qty",SQL_MODE:"ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION"},
  ]);
}

// Run on the source, then verify the replica independently. A trigger that
// also fires while applying row images would produce duplicate audit entries.
export async function createPrograms(source) {
  for (const sql of [
    "CREATE TABLE inventory_log(id INT PRIMARY KEY, qty INT)",
    "CREATE TABLE inventory_audit(qty INT)",
    "CREATE TABLE inventory_history(previous_qty INT, next_qty INT)",
    "INSERT INTO inventory_log VALUES(1,4)",

    "SET sql_mode='STRICT_ALL_TABLES,TIME_TRUNCATE_FRACTIONAL'",
    "CREATE FUNCTION truncate_time(n DATETIME(6)) RETURNS DATETIME(3) DETERMINISTIC RETURN n",
    "SET sql_mode=''",
    "CREATE PROCEDURE clip_qty(n INT, OUT v TINYINT UNSIGNED) SET v=n",
    "SET sql_mode=DEFAULT",
    "ALTER PROCEDURE clip_qty SQL SECURITY INVOKER COMMENT 'clip'",
    "ALTER FUNCTION truncate_time NO SQL COMMENT 'truncate'",
    "CREATE FUNCTION twice_qty(n INT) RETURNS INT DETERMINISTIC RETURN n*2",
    "CREATE USER 'qty_owner'@'localhost' IDENTIFIED BY '' ACCOUNT LOCK",
    "GRANT TRIGGER, SELECT ON ddl_test.inventory_log TO 'qty_owner'@'localhost'",
    "CREATE DEFINER='qty_owner'@'localhost' SQL SECURITY INVOKER VIEW current_inventory AS SELECT * FROM inventory_log",
    "ALTER VIEW current_inventory AS SELECT * FROM inventory_log WHERE qty>0 WITH LOCAL CHECK OPTION",
    "GRANT INSERT ON ddl_test.inventory_audit TO 'qty_owner'@'localhost'",
    "GRANT INSERT ON ddl_test.inventory_history TO 'qty_owner'@'localhost'",
    "SET sql_mode='STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'",
    `CREATE DEFINER='qty_owner'@'localhost' TRIGGER audit_qty AFTER UPDATE ON inventory_log FOR EACH ROW BEGIN
      DECLARE gain INT DEFAULT NEW.qty-OLD.qty;
      DECLARE no_gain CONDITION FOR SQLSTATE '45005';
      INSERT INTO inventory_audit VALUES(NEW.qty);
      IF gain > 0 THEN
        BEGIN
          DECLARE prior_qty INT DEFAULT NEW.qty-gain;
          INSERT INTO inventory_history VALUES(prior_qty, NEW.qty);
        END;
      ELSE
        SIGNAL no_gain SET MESSAGE_TEXT='quantity must increase';
      END IF;
    END`,
    "SET sql_mode=DEFAULT",
    "CREATE USER 'proc_owner'@'localhost' IDENTIFIED BY '' ACCOUNT LOCK",
    "GRANT SELECT, UPDATE ON ddl_test.inventory_log TO 'proc_owner'@'localhost'",
    `CREATE DEFINER='proc_owner'@'localhost' PROCEDURE add_qty(IN delta INT) SQL SECURITY DEFINER BEGIN
      DECLARE amount INT DEFAULT 0;
      add_units: REPEAT
        SET amount=amount+1;
      UNTIL amount>delta END REPEAT add_units;
      UPDATE inventory_log SET qty=qty+amount WHERE id=1;
    END`,
    "GRANT EXECUTE ON PROCEDURE ddl_test.add_qty TO 'proc_owner'@'localhost'",
    "CALL add_qty(2)",
    "UPDATE inventory_log SET qty=qty+1 WHERE id=1",
  ]) await source.query(sql);
  await verifyModes(sql => source.query(sql));
  assert.deepEqual(await source.query("SELECT qty FROM inventory_audit ORDER BY qty"), [{qty:7},{qty:8}]);
}

export async function verifyPrograms(sql) {
  await verifyModes(sql);
  assert.deepEqual(await sql("SELECT MICROSECOND(truncate_time('2024-01-01 23:59:59.999900')) AS n"), [{n:999000}]);
  await sql("CALL clip_qty(-1,@clipped)");
  assert.deepEqual(await sql("SELECT @clipped AS n"), [{n:0}]);
  assert.deepEqual(await sql("SELECT qty FROM current_inventory"), [{qty:8}]);
  assert.deepEqual(await sql("SELECT twice_qty(8) AS n"), [{n:16}]);
  assert.deepEqual(await sql("SELECT qty FROM inventory_audit ORDER BY qty"), [{qty:7},{qty:8}]);
  assert.deepEqual(await sql("SELECT * FROM inventory_history ORDER BY previous_qty"),
    [{previous_qty:4,next_qty:7},{previous_qty:7,next_qty:8}]);
  const procedures = await sql("SELECT DEFINER,SECURITY_TYPE FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA='ddl_test' AND ROUTINE_NAME='add_qty'");
  assert.deepEqual(procedures, [{DEFINER:"proc_owner@localhost",SECURITY_TYPE:"DEFINER"}]);
}
