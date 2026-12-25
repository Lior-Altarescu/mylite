const steps = (...sql) => sql.map(sql => ({sql}));
const metadata = `SELECT TABLE_NAME,CHECK_OPTION,IS_UPDATABLE FROM information_schema.VIEWS
  WHERE TABLE_SCHEMA='ddl_test' AND TABLE_NAME IN ('vc_base','vc_local','vc_cascade','vc_outer','vc_total')
  ORDER BY TABLE_NAME`;
const rows = "SELECT * FROM vc_data ORDER BY id";
const audit = "SELECT * FROM vc_audit ORDER BY id";
const checks = [
  ["view check definitions",steps(
    "CREATE TABLE vc_data(id INT PRIMARY KEY,n INT,hidden INT DEFAULT 12)",
    "CREATE VIEW vc_base AS SELECT t.n AS qty,t.id FROM vc_data t WHERE t.n>0",
    "CREATE VIEW vc_local AS SELECT * FROM vc_base WHERE qty<10 WITH LOCAL CHECK OPTION",
    "CREATE VIEW vc_cascade AS SELECT * FROM vc_base WHERE qty<10 WITH CHECK OPTION",
    "CREATE VIEW vc_outer AS SELECT id,qty AS amount FROM vc_local WHERE id>0",
    "CREATE VIEW vc_total AS SELECT COUNT(*) AS total FROM vc_data",metadata)],
  ["non-updatable view check",steps("CREATE VIEW vc_bad AS SELECT COUNT(*) AS total FROM vc_data WITH CHECK OPTION"),1368],
  ["view local and inherited predicates",steps(
    "INSERT INTO vc_local VALUES(-3,1)",
    "INSERT INTO vc_outer VALUES(-1,-1)",
    "INSERT INTO vc_cascade(id,qty) VALUES(2,6),(3,7)",
    "SELECT * FROM vc_outer ORDER BY id",rows)],
  ["view cascaded insert",steps("INSERT INTO vc_cascade VALUES(4,4),(-3,5)"),1369],
  ["view inherited check",steps("INSERT INTO vc_outer VALUES(4,10)"),1369],
  ["view check null",steps("INSERT INTO vc_cascade VALUES(NULL,5)"),1369],
  ["view hidden update",steps("UPDATE vc_outer SET hidden=8"),1054],
  ["view hidden insert",steps("INSERT INTO vc_outer(id,amount,hidden) VALUES(7,2,3)"),1054],
  ["view duplicate incoming check",steps("INSERT INTO vc_cascade VALUES(12,2) ON DUPLICATE KEY UPDATE qty=4"),1369],
  ["view duplicate updated check",steps("INSERT INTO vc_cascade VALUES(5,2) ON DUPLICATE KEY UPDATE qty=12"),1369],
  ["view local update and ignore",steps(rows,
    "UPDATE vc_local SET qty=-2 WHERE id=2",
    "INSERT IGNORE INTO vc_cascade VALUES(4,5),(11,6),(7,7)","SHOW WARNINGS",rows)],
  ["view prepared update rollback",[{sql:"UPDATE vc_cascade SET qty=qty-? WHERE id IN (3,5)",params:[5]}],1369],
  ["view trigger check rollback",steps(rows,
    "CREATE TABLE vc_audit(id INT)",
    "CREATE TRIGGER vc_adjust BEFORE INSERT ON vc_data FOR EACH ROW SET NEW.n=NEW.n+1",
    "CREATE TRIGGER vc_record AFTER INSERT ON vc_data FOR EACH ROW INSERT INTO vc_audit VALUES(NEW.id)",
    "INSERT INTO vc_cascade VALUES(1,8),(9,9)"),1369],
  ["view trigger check and alter",steps(audit,
    "INSERT INTO vc_cascade VALUES(0,10)",audit,
    "ALTER VIEW vc_local AS SELECT * FROM vc_base WHERE qty<20",metadata,
    "INSERT INTO vc_outer VALUES(11,25)",
    "DELETE FROM vc_outer WHERE id<5",rows,audit)],
  ["view checks cleanup",steps(
    "DROP VIEW vc_total","DROP VIEW vc_outer","DROP VIEW vc_cascade","DROP VIEW vc_local",
    "DROP VIEW vc_base","DROP TABLE vc_data","DROP TABLE vc_audit")],
];
export const viewChecks = checks.map(([name,steps]) => [name,steps]);
export const viewErrors = checks.filter(([, ,errno]) => errno).map(([name, ,errno]) => [name,errno]);
