import { MyLiteDB } from "./index.mjs";
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
const references = JSON.parse(
  readFileSync(new URL("./server-reference.json", import.meta.url)),
);
for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const ref = references[version];
  for (const ddl of [ref.original, ref.generated]) {
    const db = new MyLiteDB({ version });
    db.exec(ddl);
    for (const [i, sql] of ref.inventory.entries()) {
      const key = (row) => JSON.stringify(row, Object.keys(row).sort());
      const sort = (rows) => rows.sort((a, b) => key(a).localeCompare(key(b)));
      assert.deepEqual(sort(db.query(sql).rows), sort(ref.catalog[i]));
    }
    db.close();
  }
  const db = new MyLiteDB({ version });
  for (const expected of ref.keyRows) {
    const values = expected
      .flat()
      .map((n) => "(" + n + ")")
      .join(",");
    db.exec(
      "CREATE TABLE buckets(id INT PRIMARY KEY) PARTITION BY LINEAR KEY ALGORITHM=2 () PARTITIONS " +
        expected.length +
        "; INSERT INTO buckets VALUES " +
        values,
    );
    for (const [i, bucket] of expected.entries())
      assert.deepEqual(
        db
          .query("SELECT id FROM buckets PARTITION(p" + i + ") ORDER BY id")
          .rows.map((r) => r.id),
        bucket,
      );
    db.query("DROP TABLE buckets");
  }
  db.exec(
    "CREATE TABLE t(id INT PRIMARY KEY, amount INT NOT NULL, extra INT, KEY composite(amount,extra)); INSERT INTO t VALUES(5,100,1); ALTER TABLE t CHANGE COLUMN amount cents BIGINT NOT NULL FIRST; ALTER TABLE t ADD COLUMN iso CHAR(3) DEFAULT 'EUR' AFTER cents; ALTER TABLE t DROP COLUMN extra",
  );
  assert.deepEqual(db.query("SELECT * FROM t", [], { rowMode: "array" }).rows, [
    [100, "EUR", 5],
  ]);
  assert.throws(() => db.query("INSERT INTO t(id,cents) VALUES(5,1)"));
  db.close();
  console.log(
    version,
    "original and regenerated advanced migrations, catalog, row preservation and integer KEY buckets passed",
  );
}

// Changing trigger order in a fork must leave the original catalog intact.
for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  db.exec(`
    CREATE TABLE stages (state ENUM('new','active','done'), n INT);
    CREATE TRIGGER z BEFORE INSERT ON stages FOR EACH ROW SET NEW.n=NEW.n*10;
    CREATE TRIGGER a BEFORE INSERT ON stages FOR EACH ROW SET NEW.n=NEW.n+1;
  `);
  const fork = db.fork();
  fork.query("CREATE TRIGGER m BEFORE INSERT ON stages FOR EACH ROW PRECEDES z SET NEW.n=NEW.n+2");
  for (const [session, offset] of [[db, 0], [fork, 20]]) {
    session.query("INSERT INTO stages VALUES ('done',1),('active',2),('new',3)");
    assert.deepEqual(session.query("SELECT n FROM stages ORDER BY state").rows,
      [{ n: 31 + offset }, { n: 21 + offset }, { n: 11 + offset }]);
    session.close();
  }
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  db.exec(`
    CREATE TABLE amounts(v INT);
    CREATE USER 'qty_owner'@'localhost';
    GRANT TRIGGER, SELECT, UPDATE ON ddl_test.amounts TO 'qty_owner'@'localhost';
    CREATE DEFINER='qty_owner'@'localhost' TRIGGER adjust BEFORE INSERT ON amounts
      FOR EACH ROW SET NEW.v=NEW.v+2;
  `);
  const fork = db.fork();
  try {
    fork.query("DROP USER 'qty_owner'@'localhost'");
    assert.throws(() => fork.query("INSERT INTO amounts VALUES(1)"), /definer \('qty_owner'@'localhost'\) does not exist/);
    db.query("INSERT INTO amounts VALUES(1)");
    assert.deepEqual(db.query("SELECT v FROM amounts").rows, [{v:3}]);
    assert.deepEqual(fork.query("SELECT v FROM amounts").rows, []);
  } finally {
    fork.close();
    db.close();
  }
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  try {
    db.exec(`
      CREATE TABLE scores(v INT);
      CREATE TABLE changes(v INT);
      CREATE TRIGGER check_score BEFORE INSERT ON scores FOR EACH ROW BEGIN
        IF NEW.v < 0 THEN SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='negative score';
        ELSEIF NEW.v IS NULL THEN SET NEW.v=0;
        ELSE SET NEW.v=NEW.v+1;
        END IF;
      END;
      CREATE TRIGGER record_score AFTER INSERT ON scores FOR EACH ROW BEGIN
        INSERT INTO changes VALUES(NEW.v);
        INSERT INTO changes VALUES(NEW.v+10);
      END;
      INSERT INTO scores VALUES(NULL),(1)
    `);
    assert.throws(() => db.query("INSERT INTO scores VALUES(4),(-1)"), /negative score/);
    assert.deepEqual(db.query("SELECT v FROM scores ORDER BY v").rows, [{v:0},{v:2}]);
    assert.deepEqual(db.query("SELECT v FROM changes ORDER BY v").rows,
      [{v:0},{v:2},{v:10},{v:12}]);
  } finally {
    db.close();
  }
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  try {
    db.exec(`
      CREATE TABLE source_values(id INT PRIMARY KEY, amount INT);
      CREATE TABLE audit_values(id INT, amount INT);
      CREATE TRIGGER record_change AFTER UPDATE ON source_values FOR EACH ROW BEGIN
        DECLARE amount INT DEFAULT NEW.amount-OLD.amount;
        DECLARE adjustment INT;
        IF amount<0 THEN
          SIGNAL SQLSTATE '45003' SET MESSAGE_TEXT='cannot decrease';
        ELSEIF amount>5 THEN
          SET adjustment=amount;
        END IF;
        INSERT INTO audit_values(id,amount) VALUES(NEW.id,adjustment);
      END;
      INSERT INTO source_values VALUES(1,1),(2,9);
      UPDATE source_values SET amount=11;
    `);
    assert.throws(() => db.query("UPDATE source_values SET amount=0"), /cannot decrease/);
    assert.deepEqual(db.query("SELECT * FROM audit_values ORDER BY id").rows,
      [{id:1,amount:10},{id:2,amount:null}]);
    assert.deepEqual(db.query("SELECT amount FROM source_values ORDER BY id").rows,
      [{amount:11},{amount:11}]);
  } finally {
    db.close();
  }
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  try {
    db.exec(`
      CREATE USER 'owner'@'localhost';
      CREATE TABLE sink(v INT);
      CREATE DEFINER='owner'@'localhost' PROCEDURE record_value(n INT)
        SQL SECURITY DEFINER INSERT INTO sink VALUES(n);
      GRANT EXECUTE ON PROCEDURE record_value TO 'owner'@'localhost';
      GRANT INSERT ON ddl_test.sink TO 'owner'@'localhost';
      CALL record_value(1)
    `);
    const fork = db.fork();
    try {
      fork.exec("GRANT ALTER ROUTINE ON PROCEDURE record_value TO 'owner'@'localhost'");
      fork.exec("REVOKE EXECUTE ON PROCEDURE record_value FROM 'owner'@'localhost'");
      const grants = () => JSON.stringify(fork.query("SHOW GRANTS FOR 'owner'@'localhost'").rows);
      assert.match(grants(), /ALTER ROUTINE ON PROCEDURE/);
      assert.doesNotMatch(grants(), /EXECUTE ON PROCEDURE/);
      assert.throws(() => fork.query("CALL record_value(2)"), /Execute command denied/);
      fork.exec("DROP USER 'owner'@'localhost'");
      assert.throws(() => fork.query("CALL record_value(3)"), /definer \('owner'@'localhost'\) does not exist/);
      fork.exec("ALTER PROCEDURE record_value SQL SECURITY INVOKER COMMENT 'uses caller'");
      fork.query("CALL record_value(5)");
      assert.deepEqual(fork.query("SELECT v FROM sink ORDER BY v").rows, [{ v: 1 }, { v: 5 }]);
      assert.deepEqual(fork.query("SELECT SECURITY_TYPE,ROUTINE_COMMENT FROM information_schema.ROUTINES WHERE ROUTINE_NAME='RECORD_VALUE'").rows,
        [{SECURITY_TYPE:"INVOKER",ROUTINE_COMMENT:"uses caller"}]);
    } finally {
      fork.close();
    }
    db.query("CALL record_value(4)");
    assert.deepEqual(db.query("SELECT v FROM sink ORDER BY v").rows, [{ v: 1 }, { v: 4 }]);
  } finally {
    db.close();
  }
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  try {
    db.exec(`
      CREATE TABLE saved(n INT PRIMARY KEY);
      CREATE PROCEDURE save_then_fail(n1 INT) BEGIN
        INSERT INTO saved VALUES(n1);
        INSERT INTO saved VALUES(n1+1),(n1);
      END;
      CREATE PROCEDURE handle_failure() BEGIN
        DECLARE caught INT DEFAULT 0;
        DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SET caught=10;
        INSERT INTO saved VALUES(3),(1);
        INSERT INTO saved VALUES(caught);
      END
    `);
    assert.throws(() => db.query("CALL save_then_fail(1)"), /duplicate/i);
    db.query("CALL handle_failure()");
    const read = "SELECT n FROM saved ORDER BY n";
    assert.deepEqual(db.query(read).rows, [{ n: 1 }, { n: 10 }]);
    db.query("START TRANSACTION");
    assert.throws(() => db.query("CALL save_then_fail(5)"), /duplicate/i);
    assert.deepEqual(db.query(read).rows, [{ n: 1 }, { n: 5 }, { n: 10 }]);
    db.query("ROLLBACK");
    assert.deepEqual(db.query(read).rows, [{ n: 1 }, { n: 10 }]);
  } finally {
    db.close();
  }
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  try {
    db.exec(`
      CREATE PROCEDURE bump_small(INOUT n SMALLINT UNSIGNED) SET n=n+1;
      CREATE FUNCTION keep_byte(n MEDIUMINT) RETURNS TINYINT DETERMINISTIC RETURN n;
      SET @small=65534;
      CALL bump_small(@small)
    `);
    assert.throws(() => db.query("CALL bump_small(@small)"), /out of range/i);
    assert.deepEqual(db.query("SELECT @small AS v").rows, [{ v: 65535 }]);
    assert.deepEqual(db.query("SELECT keep_byte(-128) AS v").rows, [{ v: -128 }]);
    assert.throws(() => db.query("SELECT keep_byte(128) AS v"), /out of range/i);
  } finally {
    db.close();
  }
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  try {
    db.exec(`
      SET sql_mode='';
      CREATE FUNCTION short_label(s TEXT) RETURNS VARCHAR(2) DETERMINISTIC RETURN s;
      SET sql_mode='STRICT_TRANS_TABLES';
      CREATE PROCEDURE add_suffix(INOUT s VARCHAR(5)) SET s=CONCAT(s,'!');
      SET @label='😺é字a';
      CALL add_suffix(@label)
    `);
    assert.deepEqual(db.query("SELECT short_label('😺é字') AS v").rows, [{ v: "😺é" }]);
    assert.throws(() => db.query("CALL add_suffix(@label)"), /truncated/i);
    assert.deepEqual(db.query("SELECT @label AS v").rows, [{ v: "😺é字a!" }]);
  } finally {
    db.close();
  }
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  try {
    db.exec(`
      CREATE FUNCTION fee(n DECIMAL(12,2)) RETURNS DECIMAL(12,2) DETERMINISTIC RETURN n+0.005;
      CREATE FUNCTION wide_price(n DECIMAL(65,30)) RETURNS DECIMAL(65,30) DETERMINISTIC RETURN n;
      CREATE TABLE payments(v DECIMAL(8,3));
      CREATE TRIGGER round_payment BEFORE INSERT ON payments FOR EACH ROW BEGIN
        DECLARE amount DECIMAL(6,2) DEFAULT NEW.v;
        SET NEW.v=amount;
      END;
      INSERT INTO payments VALUES(-1.235)
    `);
    assert.deepEqual(db.query("SELECT fee(0.10) AS v").rows, [{ v: "0.11" }]);
    const exact = "12345678901234567890123456789012345.123456789012345678901234567890";
    assert.deepEqual(db.query(`SELECT wide_price(${exact}) AS v`).rows, [{ v: exact }]);
    assert.deepEqual(db.query("SELECT v FROM payments").rows, [{ v: "-1.240" }]);
    assert.throws(() => db.query("INSERT INTO payments VALUES(1),(9999.995)"), /out of range/i);
    assert.deepEqual(db.query("SELECT v FROM payments").rows, [{ v: "-1.240" }]);
  } finally {
    db.close();
  }
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  try {
    db.exec(`
      SET time_zone='+05:30';
      CREATE FUNCTION as_year(v YEAR) RETURNS YEAR DETERMINISTIC RETURN v;
      CREATE PROCEDURE convert_clock(n DATETIME(6), OUT result TIMESTAMP(3))
        BEGIN DECLARE stamp TIMESTAMP(3) DEFAULT n; SET result=stamp; END;
      CALL convert_clock('2024-02-29 23:59:59.9995',@stamp)
    `);
    assert.deepEqual(db.query("SELECT @stamp AS v").rows, [{ v: "2024-03-01 00:00:00.000" }]);
    assert.throws(() => db.query("CALL convert_clock('2023-02-29',@stamp)"), /incorrect datetime/i);
    assert.deepEqual(db.query("SELECT as_year(0) AS a, as_year('0') AS b").rows, [{ a: 0, b: 2000 }]);
  } finally {
    db.close();
  }
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  try {
    db.exec(`
      CREATE USER 'view_account'@'localhost';
      CREATE TABLE view_source(n INT);
      INSERT INTO view_source VALUES(1);
      GRANT SELECT ON ddl_test.view_source TO 'view_account'@'localhost';
      CREATE DEFINER='view_account'@'localhost' VIEW exposed AS SELECT n FROM view_source
    `);
    const fork = db.fork();
    try {
      fork.exec("REVOKE SELECT ON ddl_test.view_source FROM 'view_account'@'localhost'");
      assert.throws(() => fork.query("SELECT * FROM exposed"), /definer\/invoker lacks rights/);
      fork.exec("ALTER SQL SECURITY INVOKER VIEW exposed AS SELECT n+1 AS n FROM view_source");
      assert.deepEqual(fork.query("SELECT * FROM exposed").rows, [{n:2}]);
      assert.deepEqual(db.query("SELECT * FROM exposed").rows, [{n:1}]);
    } finally {
      fork.close();
    }
  } finally {
    db.close();
  }
}

for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  try {
    db.exec(`
      CREATE TABLE measures(id INT PRIMARY KEY, n INT);
      CREATE VIEW positive AS SELECT * FROM measures WHERE n>0;
      CREATE VIEW limited AS SELECT * FROM positive WHERE n<5 WITH LOCAL CHECK OPTION;
      INSERT INTO limited VALUES(1,-1)
    `);
    assert.deepEqual(db.query("SELECT * FROM limited").rows, []);
    const fork = db.fork();
    try {
      fork.exec("ALTER VIEW limited AS SELECT * FROM positive WHERE n<5 WITH CASCADED CHECK OPTION");
      assert.throws(() => fork.exec("INSERT INTO limited VALUES(2,3),(3,-1)"), /CHECK OPTION failed/);
      assert.deepEqual(fork.query("SELECT * FROM measures").rows,[{id:1,n:-1}]);
      db.exec("INSERT INTO limited VALUES(2,-1)");
      assert.deepEqual(db.query("SELECT id FROM measures ORDER BY id").rows,[{id:1},{id:2}]);
    } finally {
      fork.close();
    }
  } finally {
    db.close();
  }
}

{
  const db = new MyLiteDB({version:"8.4"});
  try {
    db.exec("CREATE TABLE stock (id INT PRIMARY KEY, cost INT); CREATE USER 'reader'@'localhost'; GRANT SELECT(id,cost) ON ddl_test.stock TO 'reader'@'localhost'");
    const columns = "SELECT COLUMN_NAME FROM information_schema.COLUMN_PRIVILEGES WHERE TABLE_NAME='stock' ORDER BY COLUMN_NAME";
    const fork = db.fork();
    try {
      fork.exec("REVOKE SELECT(cost) ON ddl_test.stock FROM 'reader'@'localhost'");
      assert.deepEqual(fork.query(columns).rows,[{COLUMN_NAME:"id"}]);
      assert.deepEqual(db.query(columns).rows,[{COLUMN_NAME:"cost"},{COLUMN_NAME:"id"}]);
    } finally {
      fork.close();
    }
  } finally {
    db.close();
  }
}

{
  const db = new MyLiteDB({version:"8.4"});
  try {
    db.exec(`
      CREATE TABLE loop_test(id INT PRIMARY KEY, n INT);
      CREATE TRIGGER count_up BEFORE INSERT ON loop_test FOR EACH ROW BEGIN
        DECLARE i INT DEFAULT 0;
        counter: WHILE i<NEW.id DO
          SET i=i+1;
          IF i=2 THEN ITERATE counter; END IF;
          SET NEW.n=NEW.n+i;
        END WHILE counter;
      END;
      INSERT INTO loop_test VALUES(3,0),(1,7);
    `);
    assert.deepEqual(db.query("SELECT * FROM loop_test ORDER BY id").rows,[{id:1,n:8},{id:3,n:4}]);
  } finally {
    db.close();
  }
}

{
  const db = new MyLiteDB({version:"8.4"});
  try {
    db.exec(`
      CREATE TABLE nested_input(n INT);
      CREATE TRIGGER nested_adjust BEFORE INSERT ON nested_input FOR EACH ROW BEGIN
        DECLARE amount INT DEFAULT NEW.n;
        IF amount>0 THEN
          BEGIN
            DECLARE amount INT DEFAULT amount+2;
            SET NEW.n=amount;
          END;
        END IF;
        SET NEW.n=NEW.n+amount;
      END;
      INSERT INTO nested_input VALUES(3),(-1);
    `);
    assert.deepEqual(db.query("SELECT n FROM nested_input ORDER BY n").rows,[{n:-2},{n:8}]);
  } finally {
    db.close();
  }
}

{
  const db = new MyLiteDB({version:"8.4"});
  try {
    db.exec(`
      CREATE PROCEDURE fetch_once(OUT total INT) BEGIN
        BEGIN
          DECLARE c CURSOR FOR SELECT 5;
          DECLARE EXIT HANDLER FOR NOT FOUND SET total=total+10;
          OPEN c;
          FETCH c INTO total;
          FETCH c INTO total;
          SET total=0;
        END;
        SET total=total+1;
      END;
      CALL fetch_once(@total);
    `);
    assert.deepEqual(db.query("SELECT @total AS n").rows,[{n:16}]);
  } finally {
    db.close();
  }
}

{
  const db = new MyLiteDB({version:"8.4"});
  try {
    db.exec(`
      CREATE PROCEDURE named_errors(OUT total INT) BEGIN
        DECLARE rejected CONDITION FOR SQLSTATE '45001';
        DECLARE CONTINUE HANDLER FOR rejected,30002 SET total=total+1;
        SET total=0;
        SIGNAL rejected;
        SIGNAL SQLSTATE '45002' SET MYSQL_ERRNO=30002;
      END;
      CALL named_errors(@total);
    `);
    assert.deepEqual(db.query("SELECT @total AS n").rows,[{n:2}]);
  } finally {
    db.close();
  }
}

{
  const db = new MyLiteDB({version:"8.4"});
  try {
    db.exec(`
      CREATE PROCEDURE signal_warning(OUT n INT) BEGIN
        DECLARE CONTINUE HANDLER FOR SQLWARNING SET n=10;
        SIGNAL SQLSTATE '01000';
        SET n=n+1;
      END;
      CALL signal_warning(@n);
    `);
    assert.deepEqual(db.query("SHOW WARNINGS").rows,[]);
    assert.deepEqual(db.query("SELECT @n AS n").rows,[{n:11}]);
  } finally {
    db.close();
  }
}

{
  const db = new MyLiteDB({version:"8.4"});
  try {
    db.exec(`
      CREATE PROCEDURE recover_order(OUT n INT) BEGIN
        DECLARE CONTINUE HANDLER FOR SQLEXCEPTION BEGIN
          DECLARE code INT;
          GET STACKED DIAGNOSTICS CONDITION 1 code=MYSQL_ERRNO;
          SET n=code+1;
        END;
        SIGNAL SQLSTATE '45000';
        SET n=n+2;
      END;
      CALL recover_order(@n);
    `);
    assert.deepEqual(db.query("SELECT @n AS n").rows,[{n:1647}]);
  } finally {
    db.close();
  }
}

{
  const db = new MyLiteDB({version:"8.4"});
  try {
    db.exec(`
      CREATE PROCEDURE read_condition(OUT st TEXT, OUT msg TEXT) BEGIN
        DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN
          SET msg='initial';
          GET STACKED DIAGNOSTICS CONDITION 1 st=RETURNED_SQLSTATE,msg=MESSAGE_TEXT;
        END;
        SIGNAL SQLSTATE '45009' SET MESSAGE_TEXT='stock unavailable';
      END;
      CALL read_condition(@st,@msg);
    `);
    assert.deepEqual(db.query("SELECT @st AS st,@msg AS msg").rows,[{st:"45009",msg:"stock unavailable"}]);
  } finally {
    db.close();
  }
}

{
  const db = new MyLiteDB({version:"8.4"});
  try {
    db.exec(`
      SIGNAL SQLSTATE '01003' SET MYSQL_ERRNO=31003, MESSAGE_TEXT='check stock';
      GET DIAGNOSTICS @n=NUMBER,@rc=ROW_COUNT;
      GET DIAGNOSTICS CONDITION @n @err=MYSQL_ERRNO,@st=RETURNED_SQLSTATE,@msg=MESSAGE_TEXT;
    `);
    assert.deepEqual(db.query("SELECT @err AS err,@st AS st,@msg AS msg,@rc AS rc").rows,
      [{err:31003,st:"01003",msg:"check stock",rc:0}]);
  } finally {
    db.close();
  }
}

{
  const db = new MyLiteDB({version:"8.4"});
  try {
    db.exec(`
      SIGNAL SQLSTATE '01001' SET TABLE_NAME='stock',COLUMN_NAME='units',CLASS_ORIGIN='app';
      GET DIAGNOSTICS CONDITION 1 @t=TABLE_NAME,@c=COLUMN_NAME,@o=CLASS_ORIGIN;
    `);
    assert.deepEqual(db.query("SELECT @t AS t,@c AS c,@o AS o").rows,
      [{t:"stock",c:"units",o:"app"}]);
  } finally {
    db.close();
  }
}

{
  const db = new MyLiteDB({version:"8.4"});
  try {
    db.exec(`
      CREATE TABLE guarded_rows(id INT PRIMARY KEY, qty INT);
      CREATE TRIGGER guard BEFORE INSERT ON guarded_rows FOR EACH ROW BEGIN
        DECLARE CONTINUE HANDLER FOR SQLSTATE '45001' SET NEW.qty=0;
        IF NEW.qty<0 THEN SIGNAL SQLSTATE '45001'; END IF;
        SET NEW.qty=NEW.qty+1;
      END;
      INSERT INTO guarded_rows VALUES(1,-1),(2,4);
    `);
    assert.deepEqual(db.query("SELECT * FROM guarded_rows ORDER BY id").rows,
      [{id:1,qty:1},{id:2,qty:5}]);
  } finally {
    db.close();
  }
}

{
  const db = new MyLiteDB({version:"8.4"});
  try {
    db.exec(`
      CREATE EVENT stock_check ON SCHEDULE EVERY 2 HOUR STARTS '2036-01-01'
        DISABLE DO SELECT 'can''t';
      ALTER EVENT stock_check RENAME TO check_units;
    `);
    assert.deepEqual(db.query("SELECT EVENT_NAME,EVENT_DEFINITION,STATUS FROM information_schema.EVENTS").rows,
      [{EVENT_NAME:"check_units",EVENT_DEFINITION:"SELECT 'can't'",STATUS:"DISABLED"}]);
    db.exec("DROP EVENT check_units");
    assert.deepEqual(db.query("SHOW EVENTS").rows, []);
  } finally {
    db.close();
  }
}

{
  const db = new MyLiteDB({version:"8.4"});
  try {
    db.exec(`
      CREATE EVENT check_batch ON SCHEDULE AT '2036-01-01' DISABLE DO BEGIN
        DECLARE n INT DEFAULT 1;
        IF n=1 THEN SELECT 'a;b'; END IF;
      END;
      ALTER EVENT check_batch DO BEGIN SELECT 2; SELECT 3; END;
    `);
    assert.deepEqual(db.query("SELECT EVENT_DEFINITION FROM information_schema.EVENTS").rows,
      [{EVENT_DEFINITION:"BEGIN SELECT 2; SELECT 3; END"}]);
  } finally {
    db.close();
  }
}

{
  const db = new MyLiteDB({ version: "8.4" });
  assert.equal(db.query("SHOW CHARACTER SET").rows.length, 41);
  assert.equal(db.query("SHOW COLLATION").rows.length, 286);
  assert.deepEqual(db.query("SHOW COLLATION WHERE Charset='utf8mb4' AND `Default`='Yes'").rows, [{
    Collation: "utf8mb4_0900_ai_ci", Charset: "utf8mb4", Id: 255,
    Default: "Yes", Compiled: "Yes", Sortlen: 0, Pad_attribute: "NO PAD",
  }]);
  assert.deepEqual(db.query("SHOW CHARSET LIKE 'missing%'").rows, []);
}

{
  const db = new MyLiteDB({version:"8.4"});
  db.exec("CREATE TABLE nullable_names(name VARCHAR(20) COLLATE utf8mb4_bin); INSERT INTO nullable_names VALUES(NULL), ('a')");
  assert.deepEqual(db.query("SELECT CHARSET(name) AS cs, COLLATION(name) AS co, COERCIBILITY(name) AS n FROM nullable_names WHERE name IS NULL").rows,
    [{cs:"utf8mb4",co:"utf8mb4_bin",n:2}]);
  assert.deepEqual(db.query("SELECT name FROM nullable_names WHERE name=('A' COLLATE utf8mb4_unicode_ci)").rows, [{name:"a"}]);
  assert.throws(()=>db.query("SELECT COLLATION('a' COLLATE latin1_bin)"), {errno:1253, sqlState:"42000"});
}

{
  const db = new MyLiteDB({version:"8.4"});
  db.exec("SET time_zone='+5:45'");
  assert.deepEqual(db.query("SELECT FROM_UNIXTIME(1.25) AS local_time, UNIX_TIMESTAMP('1970-01-01 05:45:01.25') AS seconds_value").rows,
    [{local_time:"1970-01-01 05:45:01.25",seconds_value:"1.25"}]);
  assert.throws(()=>db.query("SET time_zone='-14:00'"), {errno:1298,sqlState:"HY000"});
  assert.deepEqual(db.query("SELECT @@time_zone AS tz,CONVERT_TZ('2038-01-19 03:14:08.1234','+00:00','-03:30') AS shifted").rows,
    [{tz:"+05:45",shifted:"2038-01-18 23:44:08.1234"}]);
}

{
  const db = new MyLiteDB({version:"8.4"});
  db.exec("SET GLOBAL time_zone='+2:30'; SET PERSIST_ONLY time_zone='-5:00'");
  const zones = "SELECT @@global.time_zone AS g, @@session.time_zone AS s";
  assert.deepEqual(db.query(zones).rows,[{g:"+02:30",s:"SYSTEM"}]);
  assert.deepEqual(db.query("SELECT VARIABLE_VALUE FROM performance_schema.persisted_variables WHERE VARIABLE_NAME='time_zone'").rows,
    [{VARIABLE_VALUE:"-5:00"}]);
  db.exec("SET time_zone=DEFAULT; RESET PERSIST time_zone; SET GLOBAL time_zone=DEFAULT");
  assert.deepEqual(db.query(zones).rows,[{g:"SYSTEM",s:"+02:30"}]);
}

{
  const db = new MyLiteDB({version:"8.4"});
  db.exec("SET time_zone='Europe/Berlin'");
  assert.deepEqual(db.query("SELECT FROM_UNIXTIME(1704067200) AS winter, FROM_UNIXTIME(1719792000) AS summer").rows,
    [{winter:"2024-01-01 01:00:00",summer:"2024-07-01 02:00:00"}]);
  assert.deepEqual(db.query("SELECT CONVERT_TZ('2024-03-31 02:45:00.123','Europe/Berlin','UTC') AS transition_time").rows,
    [{transition_time:"2024-03-31 01:00:00.123"}]);
}

for (const version of ["8.4","9.7","26.7","26.10"]) {
  const db = new MyLiteDB({version});
  try {
    db.exec(`
      CREATE TABLE function_rows(id INT PRIMARY KEY, qty INT DEFAULT 7);
      CREATE FUNCTION twice_qty(n INT) RETURNS INT DETERMINISTIC RETURN n*2;
      CREATE PROCEDURE add_qty(n INT) BEGIN INSERT INTO function_rows VALUES(3,twice_qty(n)); END;
    `);
    db.query("INSERT INTO function_rows VALUES(?,twice_qty(?)),(?,DEFAULT)",[1,4,2]);
    db.query("CALL add_qty(5)");
    assert.deepEqual(db.query("SELECT * FROM function_rows ORDER BY id").rows,
      [{id:1,qty:8},{id:2,qty:7},{id:3,qty:10}]);
    assert.throws(()=>db.query("INSERT INTO function_rows VALUES(4,twice_qty())"), /incorrect argument count/);
  } finally {db.close();}
}
