const steps = (...queries) => queries.map(sql => ({sql}));
const metadata = `SELECT TRIGGER_NAME, ACTION_TIMING, ACTION_ORDER,
  EVENT_OBJECT_SCHEMA, ACTION_ORIENTATION FROM information_schema.TRIGGERS
  WHERE TRIGGER_SCHEMA=DATABASE() AND EVENT_OBJECT_TABLE='ordered_input'
  ORDER BY ACTION_TIMING, ACTION_ORDER`;
const before = "BEFORE INSERT ON ordered_input FOR EACH ROW";
const after = "AFTER INSERT ON ordered_input FOR EACH ROW";
const audit = "INSERT INTO ordered_audit(v) VALUES";
const read = "SELECT v FROM ordered_audit ORDER BY id";

export const triggerCases = [
  ["trigger creation and relative order", steps(
    "CREATE TABLE ordered_input(v INT)",
    "CREATE TABLE ordered_audit(id INT AUTO_INCREMENT PRIMARY KEY, v INT)",
    `CREATE TRIGGER z_before ${before} SET NEW.v=NEW.v*10`,
    `CREATE TRIGGER a_before ${before} SET NEW.v=NEW.v+1`,
    `CREATE TRIGGER m_before ${before} PRECEDES z_before SET NEW.v=NEW.v+2`,
    `CREATE TRIGGER z_after ${after} ${audit}(NEW.v)`,
    `CREATE TRIGGER a_after ${after} ${audit}(NEW.v+100)`,
    `CREATE TRIGGER m_after ${after} FOLLOWS z_after ${audit}(NEW.v+50)`,
    metadata,
    "INSERT INTO ordered_input VALUES(1),(2)", read
  )],
  ["trigger wrong timing", steps(`CREATE TRIGGER bad_time ${before} PRECEDES z_after SET NEW.v=0`)],
  ["trigger wrong event", steps("CREATE TRIGGER bad_event BEFORE UPDATE ON ordered_input FOR EACH ROW FOLLOWS z_before SET NEW.v=0")],
  ["trigger missing reference", steps(`CREATE TRIGGER bad_ref ${after} FOLLOWS missing_ref ${audit}(NEW.v)`)],
  ["trigger renumber after drop", steps(
    "DROP TRIGGER z_before", "DROP TRIGGER m_after", metadata,
    "INSERT INTO ordered_input VALUES(3)", read,
    "DROP TABLE ordered_input", metadata, "DROP TABLE ordered_audit"
  )],
];
export const triggerErrors = triggerCases.slice(1, 4).map(([name]) => [name, 3011]);

const compound = "AFTER INSERT ON block_source FOR EACH ROW";
const snapshots = [
  "SELECT v FROM block_source ORDER BY v",
  "SELECT v FROM block_log ORDER BY v",
];
triggerCases.push(
  ["compound trigger setup", steps(
    "CREATE TABLE block_source(v INT)",
    "CREATE TABLE block_log(v INT PRIMARY KEY)",
    `CREATE TRIGGER block_audit ${compound} BEGIN
      INSERT INTO block_log VALUES(NEW.v);
      INSERT INTO block_log VALUES(NEW.v+1);
    END`,
    "START TRANSACTION",
    "INSERT INTO block_source VALUES(1)"
  )],
  ["compound trigger duplicate on second row", steps(
    "INSERT INTO block_source VALUES(5),(6)"
  )],
  ["compound trigger statement rollback", steps(...snapshots, "ROLLBACK", ...snapshots)],
  ["compound trigger sequential assignments", steps(
    `CREATE TRIGGER adjust_block BEFORE INSERT ON block_source FOR EACH ROW BEGIN
      SET NEW.v=NEW.v+3;
      SET NEW.v=NEW.v*10;
    END`,
    "INSERT INTO block_source VALUES(2),(4)", ...snapshots
  )]
);
triggerErrors.push(["compound trigger duplicate on second row", 1062]);
for (const [name, sql, code] of [
  ["OLD on insert", "INSERT INTO block_log VALUES(OLD.v)", 1363],
  ["NEW assignment after insert", "SET NEW.v=0", 1362],
  ["result set", "SELECT NEW.v", 1415],
  ["transaction control", "COMMIT", 1422],
]) {
  const label = "compound trigger rejects " + name;
  triggerCases.push([label, steps(`CREATE TRIGGER invalid_block ${compound} BEGIN
    INSERT INTO block_log VALUES(NEW.v+5);
    ${sql};
  END`)]);
  triggerErrors.push([label, code]);
}
triggerCases.push(["compound trigger cleanup", steps(
  "INSERT INTO block_source VALUES(7)", ...snapshots,
  "DROP TABLE block_source", "DROP TABLE block_log"
)]);

const guardedRows = "SELECT id,v FROM guarded_rows ORDER BY id";
triggerCases.push(
  ["trigger validation branches", steps(
    "CREATE TABLE guarded_rows(id INT PRIMARY KEY, v INT)",
    `CREATE TRIGGER guard_insert BEFORE INSERT ON guarded_rows FOR EACH ROW BEGIN
       IF NEW.v < 0 THEN SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='below zero';
       ELSEIF NEW.v IS NULL THEN SET NEW.v=10;
       ELSE SET NEW.v=NEW.v+1;
       END IF;
       SET NEW.v=NEW.v*2;
     END`,
    `CREATE TRIGGER guard_update BEFORE UPDATE ON guarded_rows FOR EACH ROW BEGIN
       IF NEW.v < OLD.v THEN
         IF NEW.v < 1 THEN SIGNAL SQLSTATE '45001' SET MESSAGE_TEXT='out of range';
         ELSE SET NEW.v=OLD.v;
         END IF;
       END IF;
     END`,
    `CREATE TRIGGER guard_delete BEFORE DELETE ON guarded_rows FOR EACH ROW BEGIN
       IF OLD.v > 15 THEN SIGNAL SQLSTATE '45002' SET MESSAGE_TEXT='protected';
       END IF;
     END`,
    "INSERT INTO guarded_rows VALUES(1,NULL),(2,3)",
    "UPDATE guarded_rows SET v=2 WHERE id=1",
    "UPDATE guarded_rows SET v=11 WHERE id=2", guardedRows
  )],
  ["trigger insert signal", steps("INSERT INTO guarded_rows VALUES(3,7),(4,-1)")],
  ["trigger update signal", steps("UPDATE guarded_rows SET v=0 WHERE id=2")],
  ["trigger delete signal", steps("DELETE FROM guarded_rows WHERE id=1")],
  ["trigger signal atomicity", steps(guardedRows, "DELETE FROM guarded_rows WHERE id=2", guardedRows,
    "DROP TABLE guarded_rows")],
);
for (const action of ["insert", "update", "delete"]) {
  triggerErrors.push([`trigger ${action} signal`, 1644]);
}

const trace = "SELECT v FROM branch_trace ORDER BY seq";
const data = "SELECT id,v FROM branch_data ORDER BY id";
triggerCases.push(
  ["after insert branches per row", steps(
    "CREATE TABLE branch_data(id INT PRIMARY KEY,v INT)",
    "CREATE TABLE branch_trace(seq INT PRIMARY KEY AUTO_INCREMENT,v INT)",
    `CREATE TRIGGER branch_insert AFTER INSERT ON branch_data FOR EACH ROW BEGIN
       IF NEW.v IS NULL THEN
         INSERT INTO branch_trace(v) VALUES(0);
       ELSEIF NEW.v < 0 THEN
         INSERT INTO branch_trace(v) VALUES(NEW.id);
         SIGNAL SQLSTATE '45003' SET MESSAGE_TEXT='rejected; insert';
       ELSE
         IF NEW.v > 10 THEN INSERT INTO branch_trace(v) VALUES(NEW.v); END IF;
         INSERT INTO branch_trace(v) VALUES(NEW.id);
       END IF;
       INSERT INTO branch_trace(v) VALUES(100);
     END`,
    "INSERT INTO branch_data VALUES(1,NULL),(2,5),(3,12)", trace
  )],
  ["after insert signal rolls back earlier audit writes", steps(
    "INSERT INTO branch_data VALUES(4,15),(5,-1)"
  )],
  ["after update branches with old and new", steps(data, trace,
    `CREATE TRIGGER branch_update AFTER UPDATE ON branch_data FOR EACH ROW BEGIN
       IF NEW.v > OLD.v THEN
         INSERT INTO branch_trace(v) VALUES(OLD.v),(NEW.v);
       ELSEIF NEW.v = OLD.v THEN
         INSERT INTO branch_trace(v) VALUES(200);
       ELSE
         INSERT INTO branch_trace(v) VALUES(300);
       END IF;
     END`,
    "UPDATE branch_data SET v=10 WHERE id=2",
    "UPDATE branch_data SET v=10 WHERE id=2",
    "UPDATE branch_data SET v=1 WHERE id=3", trace
  )],
  ["after delete signal", steps(
    `CREATE TRIGGER branch_delete AFTER DELETE ON branch_data FOR EACH ROW BEGIN
       IF OLD.id=2 THEN SIGNAL SQLSTATE '45004' SET MESSAGE_TEXT='blocked delete';
       ELSE INSERT INTO branch_trace(v) VALUES(OLD.id);
       END IF;
     END`,
    "DELETE FROM branch_data WHERE id=2"
  )],
  ["after delete rollback and cleanup", steps(
    data, "DELETE FROM branch_data WHERE id=3", data, trace,
    "DROP TABLE branch_data", "DROP TABLE branch_trace"
  )]
);
triggerErrors.push(["after insert signal rolls back earlier audit writes",1644],
  ["after delete signal",1644]);

const localTrace = "SELECT id,amount,prior FROM local_trace ORDER BY id";
triggerCases.push(
  ["trigger local defaults and row isolation", steps(
    "CREATE TABLE local_source(id INT PRIMARY KEY,amount INT)",
    "CREATE TABLE local_trace(id INT PRIMARY KEY,amount INT,prior INT)",
    `CREATE TRIGGER local_adjust BEFORE INSERT ON local_source FOR EACH ROW BEGIN
       DECLARE amount INT DEFAULT NEW.amount;
       DECLARE adjusted BIGINT DEFAULT amount+2;
       IF adjusted>10 THEN SET adjusted=10; END IF;
       SET NEW.amount=adjusted;
     END`,
    `CREATE TRIGGER local_record AFTER INSERT ON local_source FOR EACH ROW BEGIN
       DECLARE amount INT DEFAULT NEW.amount;
       DECLARE prior INT;
       IF amount=10 THEN SET prior=amount-1; END IF;
       INSERT INTO local_trace(id,amount,prior) VALUES(NEW.id,amount,prior);
     END`,
    "INSERT INTO local_source VALUES (1,20),(2,3),(3,NULL)", localTrace
  )],
  ["trigger locals in update expressions", steps(
    `CREATE TRIGGER local_change AFTER UPDATE ON local_source FOR EACH ROW BEGIN
       DECLARE delta INT DEFAULT NEW.amount-OLD.amount;
       IF delta<>0 THEN
          SET delta=delta+1;
          UPDATE local_trace SET amount=NEW.amount, prior=delta WHERE id=OLD.id;
       END IF;
     END`,
    "UPDATE local_source SET amount=amount+3 WHERE id=2", localTrace
  )],
  ["trigger duplicate local declaration", steps(
    `CREATE TRIGGER local_bad AFTER DELETE ON local_source FOR EACH ROW BEGIN
       DECLARE a INT; DECLARE A BIGINT;
     END`
  )],
  ["trigger late local declaration", steps(
    `CREATE TRIGGER local_late AFTER DELETE ON local_source FOR EACH ROW BEGIN
       DELETE FROM local_trace WHERE id=OLD.id; DECLARE n INT;
     END`
  )],
  ["trigger local cleanup", steps("DROP TABLE local_source","DROP TABLE local_trace")],
);
triggerErrors.push(["trigger duplicate local declaration",1331],["trigger late local declaration",1064]);

const loopTrigger = "CREATE TRIGGER loop_check BEFORE UPDATE ON loop_input FOR EACH ROW BEGIN";
triggerCases.push(
  ["trigger nested loops and labeled exits", steps(
    "CREATE TABLE loop_input(id INT PRIMARY KEY,v INT)",
    "CREATE TABLE loop_trace(id INT,n INT)",
    `CREATE TRIGGER loop_before BEFORE INSERT ON loop_input FOR EACH ROW BEGIN
       DECLARE n INT DEFAULT 0;
       scan_rows: WHILE n<NEW.id DO
         SET n=n+1;
         IF n=2 THEN ITERATE scan_rows; END IF;
         inner_part: LOOP
           IF n>4 THEN LEAVE scan_rows; END IF;
           SET NEW.v=NEW.v+n;
           LEAVE inner_part;
         END LOOP inner_part;
       END WHILE SCAN_ROWS;
       SET NEW.v=NEW.v+10;
     END`,
    `CREATE TRIGGER loop_after AFTER INSERT ON loop_input FOR EACH ROW BEGIN
       DECLARE n INT DEFAULT 0;
       write_rows: REPEAT
         SET n=n+1;
         IF n=3 THEN LEAVE write_rows; END IF;
         INSERT INTO loop_trace VALUES(NEW.id,n);
       UNTIL n>=NEW.id END REPEAT;
     END`,
    "INSERT INTO loop_input VALUES(0,0),(1,0),(3,0),(8,0)",
    "SELECT id,v FROM loop_input ORDER BY id", "SELECT id,n FROM loop_trace ORDER BY id,n"
  )],
  ["procedure iterate repeat and leave", steps(
    `CREATE PROCEDURE loop_sum(OUT total INT) BEGIN
       DECLARE i INT DEFAULT 0;
       SET total=0;
       count_up: REPEAT
         SET i=i+1;
         IF i=2 THEN ITERATE count_up; END IF;
         SET total=total+i;
       UNTIL i>=2 END REPEAT count_up;
       done_loop: LOOP SET total=total+10; LEAVE done_loop; END LOOP;
     END`,
    "CALL loop_sum(@loop_result)", "SELECT @loop_result AS result", "DROP PROCEDURE loop_sum"
  )],
);
for (const [name,body,errno] of [
  ["missing leave label","LEAVE absent",1308],
  ["missing iterate label","ITERATE absent",1308],
  ["reused nested label","lbl: LOOP lbl: LOOP LEAVE lbl; END LOOP; END LOOP",1309],
  ["wrong end label","lbl: LOOP LEAVE lbl; END LOOP wrong",1310],
  ["unexpected end label","LOOP SET NEW.v=5; END LOOP wrong",1064],
]) {
  triggerCases.push([name,steps(loopTrigger+" "+body+"; END")]);
  triggerErrors.push([name,errno]);
}
triggerCases.push(["trigger loop cleanup",steps("DROP TABLE loop_input","DROP TABLE loop_trace")]);

triggerCases.push(
  ["nested before trigger shadows and restores locals", steps(
    "CREATE TABLE block_input(id INT PRIMARY KEY,v INT)",
    "CREATE TABLE block_trace(id INT,n INT)",
    `CREATE TRIGGER block_before BEFORE INSERT ON block_input FOR EACH ROW BEGIN
       DECLARE n INT DEFAULT NEW.v;
       adjust: BEGIN
         DECLARE n INT DEFAULT n+1;
         IF NEW.id=1 THEN LEAVE adjust; END IF;
         BEGIN DECLARE n INT DEFAULT n+1; SET NEW.v=n; END;
         SET NEW.v=NEW.v+n;
       END ADJUST;
       SET NEW.v=NEW.v+n;
     END`,
    `CREATE TRIGGER block_after AFTER INSERT ON block_input FOR EACH ROW BEGIN
       DECLARE n INT DEFAULT 10;
       BEGIN
         DECLARE n INT DEFAULT NEW.v;
         INSERT INTO block_trace VALUES(NEW.id,n);
       END;
       BEGIN
         DECLARE n INT DEFAULT n+5;
         INSERT INTO block_trace VALUES(NEW.id,n);
       END;
       INSERT INTO block_trace VALUES(NEW.id,n);
     END`,
    "INSERT INTO block_input VALUES(1,4),(2,2)",
    "SELECT id,v FROM block_input ORDER BY id",
    "SELECT id,n FROM block_trace ORDER BY id,n"
  )],
  ["procedure block reinitializes locals on each iteration", steps(
    `CREATE PROCEDURE block_sum(OUT total INT) BEGIN
       DECLARE i INT DEFAULT 0;
       DECLARE n INT DEFAULT 7;
       SET total=0;
       WHILE i<4 DO
         SET i=i+1;
         calc: BEGIN
           DECLARE n INT DEFAULT n+i;
           DECLARE m INT;
           IF i=2 THEN LEAVE calc; END IF;
           IF i=1 THEN SET m=3; END IF;
           IF m IS NULL THEN SET m=1; END IF;
           SET total=total+n+m;
         END calc;
       END WHILE;
       SET total=total+n;
     END`,
    "CALL block_sum(@block_result)", "SELECT @block_result AS result", "DROP PROCEDURE block_sum"
  )],
);
for (const [name,body,errno] of [
  ["iterate cannot target begin","a: BEGIN ITERATE a; END a",1308],
  ["block end label mismatch","a: BEGIN LEAVE a; END b",1310],
  ["nested variable out of scope","BEGIN DECLARE n INT; END; SET n=0",1193],
  ["late nested variable","BEGIN SET NEW.v=2; DECLARE n INT; END",1064],
  ["nested name declared twice","BEGIN DECLARE n INT; DECLARE n INT; END",1331],
]) {
  triggerCases.push([name,steps(`CREATE TRIGGER block_bad BEFORE UPDATE ON block_input FOR EACH ROW BEGIN ${body}; END`)]);
  triggerErrors.push([name,errno]);
}
triggerCases.push(["nested block cleanup",steps("DROP TABLE block_input","DROP TABLE block_trace")]);

const guard = "CREATE TRIGGER row_guard BEFORE INSERT ON guarded_rows FOR EACH ROW";
const logGuard = "CREATE TRIGGER row_guard AFTER INSERT ON guarded_rows FOR EACH ROW";
const guardedWrite = "INSERT INTO guarded_rows VALUES(1,3),(2,4)";
const guardedRead = "SELECT * FROM guarded_rows ORDER BY id";
const auditRead = "SELECT * FROM guarded_log ORDER BY id";
triggerCases.push(["trigger handler setup",steps(
  "CREATE TABLE guarded_rows(id INT PRIMARY KEY,qty INT)",
  "CREATE TABLE guarded_log(id INT PRIMARY KEY,qty INT)"
)]);
for (const [name, body] of [
  ["continue resumes on the same trigger row",`
    DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SET NEW.qty=NEW.qty+10;
    IF NEW.id=1 THEN SIGNAL SQLSTATE '45001'; END IF;
    SET NEW.qty=NEW.qty+1`],
  ["exit skips rest of trigger after warning",`
    DECLARE EXIT HANDLER FOR SQLWARNING SET NEW.qty=99;
    SIGNAL SQLSTATE '01001'; SET NEW.qty=0`],
  ["trigger stacked condition after local assignment",`
    DECLARE n INT;
    DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN
      SET n=0; GET STACKED DIAGNOSTICS CONDITION 1 n=MYSQL_ERRNO;
      SET NEW.qty=n;
    END;
    SIGNAL SQLSTATE '45000' SET MYSQL_ERRNO=31003`],
  ["trigger nested resignal",`
    DECLARE EXIT HANDLER FOR SQLEXCEPTION SET NEW.qty=50;
    BEGIN
      DECLARE EXIT HANDLER FOR SQLSTATE '45000' BEGIN SET NEW.qty=10; RESIGNAL; END;
      SIGNAL SQLSTATE '45000';
    END;
    SET NEW.qty=1`],
  ["trigger handler priority and named conditions",`
    DECLARE invalid_qty CONDITION FOR SQLSTATE '45002';
    DECLARE EXIT HANDLER FOR SQLEXCEPTION SET NEW.qty=1;
    DECLARE EXIT HANDLER FOR invalid_qty SET NEW.qty=2;
    DECLARE EXIT HANDLER FOR 30100 SET NEW.qty=3;
    SIGNAL invalid_qty SET MYSQL_ERRNO=30100`],
  ["trigger inner exit resumes outer block",`
    BEGIN
      DECLARE EXIT HANDLER FOR SQLEXCEPTION SET NEW.qty=30;
      SIGNAL SQLSTATE '45001'; SET NEW.qty=10;
    END;
    SET NEW.qty=NEW.qty+1`],
  ["trigger handler condition metadata",`
    DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN
      DECLARE field_name TEXT;
      GET STACKED DIAGNOSTICS CONDITION 1 field_name=COLUMN_NAME;
      IF field_name='qty' THEN SET NEW.qty=90; END IF;
    END;
    SIGNAL SQLSTATE '45001' SET COLUMN_NAME='qty'`],
]) {
  triggerCases.push([name,steps(`${guard} BEGIN ${body}; END`,guardedWrite,guardedRead,
    "DROP TRIGGER row_guard","DELETE FROM guarded_rows")]);
}
triggerCases.push(
  ["after trigger handles duplicate and continues",steps(
    "INSERT INTO guarded_log VALUES(1,2)",
    `${logGuard} BEGIN
      DECLARE CONTINUE HANDLER FOR 1062 UPDATE guarded_log SET qty=qty+1 WHERE id=NEW.id;
      INSERT INTO guarded_log VALUES(NEW.id,NEW.qty);
    END`,guardedWrite,guardedRead,auditRead,"DROP TRIGGER row_guard","DELETE FROM guarded_rows")],
  ["handled trigger insert keeps rows before the duplicate",steps(
    `${logGuard} BEGIN
      DECLARE CONTINUE HANDLER FOR 1062 BEGIN
        DECLARE n INT;
        GET STACKED DIAGNOSTICS CONDITION 1 n=MYSQL_ERRNO;
        UPDATE guarded_log SET qty=n WHERE id=NEW.id;
      END;
      INSERT INTO guarded_log VALUES(NEW.id+20,5);
      INSERT INTO guarded_log VALUES(NEW.id+10,6),(NEW.id,7),(NEW.id+30,8);
    END`,guardedWrite,auditRead,"DROP TRIGGER row_guard","DELETE FROM guarded_rows")],
  ["trigger resignal fails outer statement",steps(
    `${logGuard} BEGIN
      DECLARE EXIT HANDLER FOR 1062 BEGIN DELETE FROM guarded_log; RESIGNAL; END;
      INSERT INTO guarded_log VALUES(NEW.id+40,5),(NEW.id,NEW.qty);
    END`,guardedWrite)],
  ["trigger resignal restores both tables",steps(guardedRead,auditRead,"DROP TRIGGER row_guard")],
  ["duplicate trigger handlers",steps(`${guard} BEGIN
    DECLARE EXIT HANDLER FOR 1062 SET NEW.qty=1;
    DECLARE CONTINUE HANDLER FOR 1062 SET NEW.qty=2;
    SET NEW.qty=3;
  END`)],
  ["trigger variable after handler",steps(`${guard} BEGIN
    DECLARE EXIT HANDLER FOR 1062 SET NEW.qty=1;
    DECLARE n INT;
    SET NEW.qty=3;
  END`)],
  ["trigger handler cleanup",steps("DROP TABLE guarded_rows","DROP TABLE guarded_log")]
);
triggerErrors.push(["trigger resignal fails outer statement",1062],["duplicate trigger handlers",1413],
  ["trigger variable after handler",1337]);
