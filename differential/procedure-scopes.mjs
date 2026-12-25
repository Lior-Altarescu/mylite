const steps = (...queries) => queries.map(sql => ({sql}));
export const scopeCases = [];
export const scopeErrors = [];
function procedure(name, body) {
  scopeCases.push([name,steps(
    `CREATE PROCEDURE scope_test(OUT total INT) BEGIN ${body}; END`,
    "CALL scope_test(@scope_total)", "SELECT @scope_total AS total", "DROP PROCEDURE scope_test"
  )]);
}

procedure("nearest handler beats outer exact match",`
  DECLARE CONTINUE HANDLER FOR 1644 SET total=total+100;
  SET total=0;
  BEGIN
    DECLARE EXIT HANDLER FOR SQLEXCEPTION SET total=total+1;
    SIGNAL SQLSTATE '45000';
    SET total=999;
  END;
  SIGNAL SQLSTATE '45000'`);

procedure("handler specificity within one block",`
  SET total=0;
  BEGIN
    DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SET total=total+1;
    DECLARE CONTINUE HANDLER FOR SQLSTATE '45000' SET total=total+10;
    DECLARE CONTINUE HANDLER FOR 1644 SET total=total+100;
    SIGNAL SQLSTATE '45000';
  END;
  BEGIN
    DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SET total=total+1;
    DECLARE CONTINUE HANDLER FOR SQLSTATE '45000' SET total=total+10;
    SIGNAL SQLSTATE '45000';
  END`);

procedure("inner exit resignal reaches outer continue",`
  DECLARE CONTINUE HANDLER FOR 1644 SET total=total+100;
  SET total=0;
  BEGIN
    DECLARE EXIT HANDLER FOR SQLEXCEPTION RESIGNAL;
    SIGNAL SQLSTATE '45000';
    SET total=total+1;
  END;
  SET total=total+5`);

procedure("scoped cursor shadow and implicit close on leave",`
  DECLARE i INT DEFAULT 0;
  DECLARE n INT;
  DECLARE c CURSOR FOR SELECT 20;
  OPEN c;
  SET total=0;
  WHILE i<3 DO
    row_block: BEGIN
      DECLARE c CURSOR FOR SELECT i+1;
      OPEN c;
      FETCH c INTO n;
      SET total=total+n;
      SET i=i+1;
      IF i=2 THEN LEAVE row_block; END IF;
    END row_block;
  END WHILE;
  FETCH c INTO n;
  SET total=total+n;
  CLOSE c`);

procedure("nested not found exits loop block and closes cursor",`
  DECLARE i INT DEFAULT 0;
  DECLARE n INT;
  DECLARE CONTINUE HANDLER FOR NOT FOUND SET total=999;
  SET total=0;
  WHILE i<3 DO
    SET i=i+1;
    BEGIN
      DECLARE c CURSOR FOR SELECT i;
      DECLARE EXIT HANDLER FOR NOT FOUND SET total=total+10;
      OPEN c;
      FETCH c INTO n;
      SET total=total+n;
      FETCH c INTO n;
      SET total=999;
    END;
  END WHILE`);

for (const [name,body,errno] of [
  ["cursor outside block","BEGIN DECLARE c CURSOR FOR SELECT 1; END; OPEN c",1324],
  ["duplicate nested cursor","DECLARE c CURSOR FOR SELECT 1; DECLARE c CURSOR FOR SELECT 2",1333],
  ["variable after cursor","DECLARE c CURSOR FOR SELECT 1; DECLARE n INT",1337],
  ["variable after handler","DECLARE CONTINUE HANDLER FOR 1644 SET x=1; DECLARE n INT",1337],
  ["cursor after handler","DECLARE EXIT HANDLER FOR NOT FOUND SET x=1; DECLARE c CURSOR FOR SELECT 2",1338],
  ["duplicate nested handler","DECLARE EXIT HANDLER FOR 1644 SET x=1; DECLARE CONTINUE HANDLER FOR 1644 SET x=2",1413],
  ["handler invalid condition number","DECLARE EXIT HANDLER FOR 0 SET x=1",1525],
  ["handler invalid state","DECLARE EXIT HANDLER FOR SQLSTATE '00000' SET x=1",1407],
]) {
  scopeCases.push([name,steps(`CREATE PROCEDURE scope_bad(OUT x INT) BEGIN BEGIN ${body}; END; END`)]);
  scopeErrors.push([name,errno]);
}

procedure("condition aliases and multiple handler values",`
  DECLARE bad_qty CONDITION FOR SQLSTATE VALUE '45001';
  DECLARE custom_error CONDITION FOR 30002;
  DECLARE CONTINUE HANDLER FOR bad_qty,custom_error,SQLSTATE '45003' SET total=total+1;
  SET total=0;
  SIGNAL BAD_QTY;
  SIGNAL SQLSTATE '45002' SET MYSQL_ERRNO=30002, MESSAGE_TEXT='test';
  SIGNAL SQLSTATE VALUE '45003'`);

procedure("inner condition hides then restores outer name",`
  DECLARE rejected CONDITION FOR SQLSTATE '45001';
  DECLARE CONTINUE HANDLER FOR rejected SET total=total+10;
  SET total=0;
  BEGIN
    DECLARE rejected CONDITION FOR SQLSTATE '45002';
    DECLARE CONTINUE HANDLER FOR SQLSTATE '45002' SET total=total+1;
    SIGNAL rejected;
  END;
  SIGNAL rejected`);

procedure("multi condition handler uses strongest match",`
  DECLARE rejected CONDITION FOR SQLSTATE '45011';
  DECLARE CONTINUE HANDLER FOR rejected SET total=100;
  DECLARE CONTINUE HANDLER FOR SQLEXCEPTION,30011 GET DIAGNOSTICS CONDITION 1 total=MYSQL_ERRNO;
  SIGNAL rejected SET MESSAGE_TEXT='example',MYSQL_ERRNO=30011`);

procedure("invalid signal number checked only on execution",`
  DECLARE CONTINUE HANDLER FOR 1231 SET total=total+1;
  SET total=0;
  SIGNAL SQLSTATE '45000' SET MYSQL_ERRNO=0;
  SIGNAL SQLSTATE '45000' SET MYSQL_ERRNO=65536`);

for (const [name,body,errno] of [
  ["duplicate condition name","DECLARE bad CONDITION FOR 1062; DECLARE BAD CONDITION FOR SQLSTATE '45001'",1332],
  ["condition hidden after end","BEGIN DECLARE bad CONDITION FOR SQLSTATE '45000'; END; SIGNAL bad",1319],
  ["unknown condition handler","DECLARE CONTINUE HANDLER FOR unknown_err SET x=1",1319],
  ["numeric signal alias","DECLARE bad CONDITION FOR 1062; SIGNAL bad",1646],
  ["duplicate alias in handler","DECLARE bad CONDITION FOR 1062; DECLARE CONTINUE HANDLER FOR bad,1062 SET x=1",1413],
  ["duplicate alias across handlers","DECLARE bad CONDITION FOR SQLSTATE '45001'; DECLARE CONTINUE HANDLER FOR bad SET x=1; DECLARE EXIT HANDLER FOR SQLSTATE '45001' SET x=2",1413],
  ["duplicate signal message","SIGNAL SQLSTATE '45001' SET MESSAGE_TEXT='x',MESSAGE_TEXT='y'",1641],
  ["condition after cursor","DECLARE c CURSOR FOR SELECT 1; DECLARE bad CONDITION FOR 1062",1337],
]) {
  scopeCases.push([name,steps(`CREATE PROCEDURE scope_bad(OUT x INT) BEGIN ${body}; END`)]);
  scopeErrors.push([name,errno]);
}

scopeCases.push(["named trigger signal",steps(
  "CREATE TABLE guarded_stock(qty INT)",
  `CREATE TRIGGER guard_qty BEFORE INSERT ON guarded_stock FOR EACH ROW BEGIN
     DECLARE bad_qty CONDITION FOR SQLSTATE '45015';
     IF NEW.qty<0 THEN SIGNAL bad_qty SET MYSQL_ERRNO=30015,MESSAGE_TEXT='negative stock'; END IF;
   END`,
  "INSERT INTO guarded_stock VALUES(1),(-2)"
)],["named trigger rollback",steps("SELECT qty FROM guarded_stock","DROP TABLE guarded_stock")]);
scopeErrors.push(["named trigger signal",30015]);

for (const code of ["45001","02000"]) {
  const name = "explicit error 1329 with state " + code;
  scopeCases.push([name,steps(
    `CREATE PROCEDURE explicit_error_${code}() BEGIN SIGNAL SQLSTATE '${code}' SET MYSQL_ERRNO=1329; END`,
    `CALL explicit_error_${code}()`
  )]);
  scopeErrors.push([name,1329]);
}
scopeCases.push(["explicit signal cleanup",steps("DROP PROCEDURE explicit_error_45001","DROP PROCEDURE explicit_error_02000")]);

function warning(name, body) {
  scopeCases.push([name, steps(
    `CREATE PROCEDURE warning_test(OUT n INT) BEGIN ${body}; END`,
    "CALL warning_test(@warn_n)", "SHOW WARNINGS", "SELECT @warn_n AS n",
    "DROP PROCEDURE warning_test"
  )]);
}
warning("default user warning","SIGNAL SQLSTATE '01000'");
warning("last warning replaces previous warning",`
  SIGNAL SQLSTATE '01000';
  SIGNAL SQLSTATE '01001' SET MYSQL_ERRNO=31111,MESSAGE_TEXT='check quantity'`);
warning("assignment clears previous warning",`
  SIGNAL SQLSTATE '01001'; SET n=5`);
warning("branch jump retains final warning",`
  IF 1 THEN SIGNAL SQLSTATE '01002'; ELSE SET n=0; END IF`);
warning("named warning continue handler",`
  DECLARE check_qty CONDITION FOR SQLSTATE '01001';
  DECLARE CONTINUE HANDLER FOR SQLWARNING SET n=10;
  SIGNAL check_qty; SET n=n+1`);
warning("exit warning handler reads diagnostics",`
  DECLARE EXIT HANDLER FOR SQLWARNING GET DIAGNOSTICS CONDITION 1 n=MYSQL_ERRNO;
  SIGNAL SQLSTATE '01000'; SET n=5`);
warning("warning escapes exception handler",`
  DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SET n=9;
  SIGNAL SQLSTATE '01001' SET MESSAGE_TEXT='note'`);
warning("warning resignal",`
  DECLARE EXIT HANDLER FOR SQLWARNING RESIGNAL;
  SIGNAL SQLSTATE '01000' SET MYSQL_ERRNO=29990,MESSAGE_TEXT='note'; SET n=12`);
warning("warning state outranks class",`
  DECLARE CONTINUE HANDLER FOR SQLWARNING SET n=1;
  DECLARE CONTINUE HANDLER FOR SQLSTATE '01003' SET n=2;
  SIGNAL SQLSTATE '01003' SET MYSQL_ERRNO=1062`);
scopeCases.push(["trigger warning stays local",steps(
  "CREATE TABLE warning_stock(id INT PRIMARY KEY)",
  `CREATE TRIGGER warning_before BEFORE INSERT ON warning_stock FOR EACH ROW BEGIN
     SIGNAL SQLSTATE '01001' SET MESSAGE_TEXT='before';
     SET NEW.id=NEW.id+1;
   END`,
  `CREATE TRIGGER warning_after AFTER INSERT ON warning_stock FOR EACH ROW
     SIGNAL SQLSTATE '01000' SET MESSAGE_TEXT='after'`,
  "INSERT INTO warning_stock VALUES(1),(2)", "SHOW WARNINGS",
  "SELECT id FROM warning_stock ORDER BY id",
  "DROP TRIGGER warning_before", "DROP TRIGGER warning_after"
)]);
warning("ignored duplicate matches warning severity",`
  DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SET n=1;
  DECLARE CONTINUE HANDLER FOR SQLWARNING SET n=2;
  INSERT IGNORE INTO warning_stock VALUES(2)`);
warning("ignored duplicate matches exact state",`
  DECLARE CONTINUE HANDLER FOR SQLSTATE '23000' SET n=5;
  INSERT IGNORE INTO warning_stock VALUES(2)`);
scopeCases.push(["permissive warning setup",steps("DROP TABLE warning_stock","SET sql_mode=''")]);
warning("permissive assignment warning",`
  DECLARE v TINYINT;
  DECLARE CONTINUE HANDLER FOR SQLWARNING SET n=12;
  SET v=260`);
scopeCases.push(["argument warnings escape body handler",steps(
  `CREATE PROCEDURE arg_warning(IN v TINYINT, OUT n INT) BEGIN
    DECLARE CONTINUE HANDLER FOR SQLWARNING SET n=1;
    SET n=v;
   END`,
  "CALL arg_warning(256,@arg_n)", "SELECT @arg_n AS n",
  "DROP PROCEDURE arg_warning","SET sql_mode=DEFAULT"
)]);

procedure("compound handler gets stacked diagnostics and returns",`
  DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN
    DECLARE n INT;
    GET STACKED DIAGNOSTICS CONDITION 1 n=MYSQL_ERRNO;
    IF n=1644 THEN SET total=n+1; ELSE SET total=0; END IF;
  END;
  SIGNAL SQLSTATE '45000';
  SET total=999`);

procedure("compound continue handler resets locals on reentry",`
  DECLARE CONTINUE HANDLER FOR SQLSTATE '45001' BEGIN
    DECLARE n INT DEFAULT 3;
    SET total=total+n;
    SET n=100;
  END;
  DECLARE EXIT HANDLER FOR SQLSTATE '45002' BEGIN SET total=total+10; END;
  SET total=0;
  SIGNAL SQLSTATE '45001';
  SIGNAL SQLSTATE '45001';
  SIGNAL SQLSTATE '45002';
  SET total=999`);

for (const kind of ["EXIT","CONTINUE"]) {
  for (const action of ["RESIGNAL","SIGNAL SQLSTATE '45002'"]) {
    procedure(`outer continue resumes inside ${kind} handler after ${action}`,`
      DECLARE CONTINUE HANDLER FOR SQLEXCEPTION BEGIN SET total=total+100; END;
      SET total=0;
      BEGIN
        DECLARE ${kind} HANDLER FOR SQLSTATE '45001' BEGIN
          SET total=total+1;
          ${action};
          SET total=total+2;
        END;
        SIGNAL SQLSTATE '45001';
        SET total=total+4;
      END;
      SET total=total+8`);
  }
}
procedure("handler with a nested handler",`
  DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN
    DECLARE CONTINUE HANDLER FOR SQLSTATE '45001' SET total=10;
    SIGNAL SQLSTATE '45001';
    SET total=total+1;
  END;
  SIGNAL SQLSTATE '45002'`);

procedure("empty handler suppresses exception",`
  DECLARE CONTINUE HANDLER FOR SQLEXCEPTION BEGIN END;
  SIGNAL SQLSTATE '45000'; SET total=5`);

scopeCases.push(["compound handler writes audit and resumes",steps(
  "CREATE TABLE handler_log(n INT)",
  `CREATE PROCEDURE log_failure() BEGIN
     DECLARE CONTINUE HANDLER FOR SQLEXCEPTION BEGIN
       DECLARE err INT;
       GET STACKED DIAGNOSTICS CONDITION 1 err=MYSQL_ERRNO;
       INSERT INTO handler_log VALUES(err);
       INSERT INTO handler_log VALUES(err+1);
     END;
     SIGNAL SQLSTATE '45000';
     INSERT INTO handler_log VALUES(99);
   END`,
  "CALL log_failure()","SELECT n FROM handler_log ORDER BY n",
  "DROP PROCEDURE log_failure","DROP TABLE handler_log"
)]);

for (const [name, body, errno] of [
  ["sibling handler cannot catch handler signal",`
    DECLARE EXIT HANDLER FOR SQLSTATE '45002' SET total=1;
    DECLARE CONTINUE HANDLER FOR SQLSTATE '45001' BEGIN SIGNAL SQLSTATE '45002'; END;
    SIGNAL SQLSTATE '45001'`,1644],
  ["resignal outside handler","RESIGNAL",1645],
]) {
  scopeCases.push([name, steps(
    `CREATE PROCEDURE handler_error(OUT total INT) BEGIN ${body}; END`,
    "CALL handler_error(@handler_error)"
  )], [name+" cleanup",steps("DROP PROCEDURE handler_error")]);
  scopeErrors.push([name,errno]);
}
scopeCases.push(["handler cannot leave declaring block",steps(
  `CREATE PROCEDURE bad_handler() BEGIN
     enclosing: BEGIN
       DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN LEAVE enclosing; END;
       SIGNAL SQLSTATE '45000';
     END enclosing;
   END`
)]);
scopeErrors.push(["handler cannot leave declaring block",1308]);

const summary = "GET CURRENT DIAGNOSTICS n=NUMBER,rc=ROW_COUNT";
const fields = "CONDITION 1 err=MYSQL_ERRNO,st=RETURNED_SQLSTATE,msg=MESSAGE_TEXT";
const failure = "SIGNAL SQLSTATE '45008' SET MYSQL_ERRNO=30033,MESSAGE_TEXT='hi there'";
function diagnostics(name,body) {
  scopeCases.push([name,steps(
    `CREATE PROCEDURE diagnostic_test(OUT n INT,OUT rc INT,OUT err INT,OUT st TEXT,OUT msg TEXT) BEGIN ${body}; END`,
    "CALL diagnostic_test(@d_n,@d_rc,@d_err,@d_st,@d_msg)",
    "SHOW WARNINGS",
    "SELECT @d_n AS n,@d_rc AS rc,@d_err AS err,@d_st AS st,@d_msg AS msg",
    "DROP PROCEDURE diagnostic_test"
  )]);
}
scopeCases.push(["diagnostics table",steps("CREATE TABLE diagnostic_rows(id INT PRIMARY KEY)")]);
diagnostics("diagnostic row count after insert","INSERT INTO diagnostic_rows VALUES(1),(2); "+summary);
diagnostics("multiple conditions by local index",`
  INSERT IGNORE INTO diagnostic_rows VALUES(1),(2),(3);
  ${summary};
  GET DIAGNOSTICS CONDITION n err=MYSQL_ERRNO,st=RETURNED_SQLSTATE,msg=MESSAGE_TEXT`);
diagnostics("handler current area on entry",`
  DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN
    ${summary}; GET DIAGNOSTICS ${fields};
  END;
  ${failure}`);
diagnostics("assignment clears current but preserves stacked condition",`
  DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN
    SET err=44;
    ${summary}; GET STACKED DIAGNOSTICS ${fields};
  END;
  ${failure}`);
diagnostics("stacked diagnostics after handler writes",`
  DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN
    INSERT INTO diagnostic_rows VALUES(4),(5);
    GET STACKED DIAGNOSTICS n=NUMBER,rc=ROW_COUNT;
    GET STACKED DIAGNOSTICS ${fields};
  END;
  ${failure}`);
diagnostics("duplicate key stacked diagnostics",`
  DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN
    GET STACKED DIAGNOSTICS n=NUMBER,rc=ROW_COUNT;
    GET STACKED DIAGNOSTICS ${fields};
  END;
  INSERT INTO diagnostic_rows VALUES(1)`);
diagnostics("signal warning diagnostic area",`
  SIGNAL SQLSTATE '01004';
  ${summary}; GET DIAGNOSTICS ${fields}`);
diagnostics("invalid condition preserves target and appends diagnostic",`
  SET err=33; GET DIAGNOSTICS ${fields}; ${summary}`);
diagnostics("diagnostics following empty SELECT INTO",`
  SELECT id INTO err FROM diagnostic_rows WHERE id=42;
  ${summary}; GET DIAGNOSTICS ${fields}`);
scopeCases.push(["stacked diagnostics without handler",steps(
  "CREATE PROCEDURE diagnostic_bad(OUT n INT) BEGIN GET STACKED DIAGNOSTICS n=NUMBER; END",
  "CALL diagnostic_bad(@n)"
)],["diagnostics cleanup",steps("DROP PROCEDURE diagnostic_bad","DROP TABLE diagnostic_rows")]);
scopeErrors.push(["stacked diagnostics without handler",3004]);

const sessionSummary = "GET DIAGNOSTICS @dn=NUMBER,@dr=ROW_COUNT";
const sessionCondition = "GET CURRENT DIAGNOSTICS CONDITION @dn @de=MYSQL_ERRNO,@ds=RETURNED_SQLSTATE,@dm=MESSAGE_TEXT";
const sessionRead = "SELECT @dn AS n,@dr AS rc,@de AS err,@ds AS state_code,@dm AS detail";
scopeCases.push(
  ["session row counts", steps("CREATE TABLE session_diag(id INT PRIMARY KEY)",
    "INSERT INTO session_diag VALUES(1),(2)", sessionSummary, "SELECT @dn AS n,@dr AS rc",
    sessionSummary, "SELECT @dn AS n,@dr AS rc")],
  ["session warnings survive diagnostic reads", steps(
    "INSERT IGNORE INTO session_diag VALUES(1),(2),(3)", sessionSummary, sessionCondition,
    sessionSummary, "SHOW WARNINGS", sessionRead)],
  ["session duplicate error", steps("INSERT INTO session_diag VALUES(2)")],
  ["session reads previous error", steps(sessionSummary, sessionCondition, "SHOW ERRORS", sessionRead)],
  ["session custom warning", steps("SIGNAL SQLSTATE '01002' SET MYSQL_ERRNO=31002,MESSAGE_TEXT='notice'",
    sessionSummary, sessionCondition, sessionRead)],
  ["session custom exception", steps("SIGNAL SQLSTATE '45001' SET MYSQL_ERRNO=31001,MESSAGE_TEXT='oops'")],
  ["session reads custom exception", steps(sessionSummary, sessionCondition, sessionRead)],
  ["session invalid condition", steps("SET @de=44","GET DIAGNOSTICS CONDITION 0 @de=MYSQL_ERRNO",
    sessionSummary,"SHOW ERRORS","SELECT @de AS err,@dn AS n,@dr AS rc")],
  ["handler mixed diagnostic targets", steps(`CREATE PROCEDURE session_handler(OUT num INT) BEGIN
    DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN
      GET STACKED DIAGNOSTICS @dn=NUMBER;
      GET STACKED DIAGNOSTICS CONDITION @dn num=MYSQL_ERRNO, @ds=RETURNED_SQLSTATE;
    END;
    INSERT INTO session_diag VALUES(1);
  END`, "CALL session_handler(@de)", "SELECT @de AS err,@dn AS n,@ds AS state_code",
    "DROP PROCEDURE session_handler","DROP TABLE session_diag")],
  ["session stacked without handler", steps("GET STACKED DIAGNOSTICS @dn=NUMBER")],
  ["session undeclared diagnostic variable", steps("GET DIAGNOSTICS missing=NUMBER")],
  ["session resignal outside handler", steps("RESIGNAL")],
  ["session prepared diagnostics", [{sql:sessionSummary,params:[] }]]
);
scopeErrors.push(["session duplicate error",1062],["session custom exception",31001],
  ["session stacked without handler",3004],["session undeclared diagnostic variable",1327],
  ["session resignal outside handler",1645],["session prepared diagnostics",1295]);

const conditionFields = [
  "CLASS_ORIGIN","SUBCLASS_ORIGIN","CONSTRAINT_CATALOG","CONSTRAINT_SCHEMA",
  "CONSTRAINT_NAME","CATALOG_NAME","SCHEMA_NAME","TABLE_NAME","COLUMN_NAME","CURSOR_NAME"
];
const metadataRead = "DIAGNOSTICS CONDITION 1 " +
  conditionFields.map((field,i) => `@meta${i}=${field}`).join(",");
const metadataSelect = "SELECT " + conditionFields.map((_,i) => `@meta${i} AS f${i}`).join(",");
const customSignal = "SIGNAL SQLSTATE '45001' SET " +
  conditionFields.map((field,i) => `${field}='custom${i}'`).join(",");
scopeCases.push(
  ["server condition origins",steps("CREATE TABLE meta_test(id INT PRIMARY KEY)",
    "INSERT IGNORE INTO meta_test VALUES(1),(1)", "GET "+metadataRead,metadataSelect,
    "DROP TABLE meta_test")],
  ["signal condition default origins",steps("SIGNAL SQLSTATE '01001'", "GET "+metadataRead,metadataSelect)],
  ["signal all condition fields",steps(customSignal)],
  ["session retrieves custom fields",steps("GET "+metadataRead,metadataSelect)],
  ["nested handler preserves condition fields",steps(`CREATE PROCEDURE meta_nested() BEGIN
      DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN GET STACKED ${metadataRead}; END;
      BEGIN
        DECLARE EXIT HANDLER FOR SQLSTATE '45001' BEGIN RESIGNAL; END;
        ${customSignal};
      END;
    END`,"CALL meta_nested()",metadataSelect,"DROP PROCEDURE meta_nested")],
  ["procedure resignal to session",steps(`CREATE PROCEDURE meta_outer() BEGIN
      DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN RESIGNAL; END;
      SIGNAL SQLSTATE '45001' SET TABLE_NAME='stock',COLUMN_NAME='id';
    END`,"CALL meta_outer()")],
  ["session retrieves procedure fields",steps("GET "+metadataRead,metadataSelect,"DROP PROCEDURE meta_outer")],
  ["procedure warning metadata",steps(`CREATE PROCEDURE meta_warning() BEGIN
      SIGNAL SQLSTATE '01002' SET CONSTRAINT_NAME='stock_positive';
    END`,"CALL meta_warning()", "GET "+metadataRead,"GET DIAGNOSTICS CONDITION 1 @meta_state=RETURNED_SQLSTATE",metadataSelect+",@meta_state AS st", "DROP PROCEDURE meta_warning")],
  ["duplicate condition item",steps("SIGNAL SQLSTATE '45000' SET TABLE_NAME='a',table_name='b'")],
  ["null condition item",steps("SIGNAL SQLSTATE '45000' SET TABLE_NAME=NULL")],
  ["long condition message",steps(`SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='${"x".repeat(129)}'`)],
  ["handler catches oversized condition item",steps(`CREATE PROCEDURE meta_limit(OUT n INT) BEGIN
      DECLARE EXIT HANDLER FOR 1648 SET n=1;
      SIGNAL SQLSTATE '45000' SET TABLE_NAME='${"x".repeat(65)}';
    END`,"CALL meta_limit(@lim)","SELECT @lim AS caught","DROP PROCEDURE meta_limit")]
);
scopeErrors.push(["signal all condition fields",1644],["procedure resignal to session",1644],
  ["duplicate condition item",1641],["null condition item",1231],["long condition message",1648]);
