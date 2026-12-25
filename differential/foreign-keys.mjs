export const foreignCases = [];
export const foreignErrors = [];
function check(name, ...statements) {
  foreignCases.push([name, statements.map(sql => ({sql}))]);
}
function reject(name, code, sql) {
  check(name, sql);
  foreignErrors.push([name, code]);
}
const keys = table => `SELECT INDEX_NAME,COLUMN_NAME,SEQ_IN_INDEX
  FROM information_schema.STATISTICS WHERE TABLE_SCHEMA=DATABASE()
  AND TABLE_NAME='${table}' ORDER BY INDEX_NAME,SEQ_IN_INDEX`;
const rules = table => `SELECT CONSTRAINT_NAME,UNIQUE_CONSTRAINT_NAME,MATCH_OPTION,
  UPDATE_RULE,DELETE_RULE,TABLE_NAME,REFERENCED_TABLE_NAME
  FROM information_schema.REFERENTIAL_CONSTRAINTS WHERE CONSTRAINT_SCHEMA=DATABASE()
  AND TABLE_NAME='${table}' ORDER BY CONSTRAINT_NAME`;
const usage = table => `SELECT CONSTRAINT_NAME,COLUMN_NAME,ORDINAL_POSITION,
  POSITION_IN_UNIQUE_CONSTRAINT,REFERENCED_TABLE_NAME,REFERENCED_COLUMN_NAME
  FROM information_schema.KEY_COLUMN_USAGE WHERE TABLE_SCHEMA=DATABASE()
  AND TABLE_NAME='${table}' ORDER BY CONSTRAINT_NAME,ORDINAL_POSITION`;
const child = "ALTER TABLE rel_child ";
const parent = "ALTER TABLE rel_parent ";
const indexList = keys("rel_child");
check("foreign key index creation",
  "CREATE TABLE rel_parent(id INT PRIMARY KEY,a INT,b INT,UNIQUE KEY uq_ab(a,b),KEY by_b(b))",
  `CREATE TABLE rel_child(id INT PRIMARY KEY,pid INT,x INT,y INT,
    CONSTRAINT rel_pid FOREIGN KEY(pid) REFERENCES rel_parent(id),
    CONSTRAINT Rel_pair FOREIGN KEY(x,y) REFERENCES rel_parent(a,b)
    ON UPDATE CASCADE ON DELETE SET NULL)`,
  "INSERT INTO rel_parent VALUES(1,2,3),(4,5,6)",
  "INSERT INTO rel_child VALUES(10,1,5,6),(20,NULL,NULL,3)",
  indexList, rules("rel_child"), usage("rel_child"));
reject("required child key",1553,child+"DROP INDEX Rel_pair");
reject("required parent key",1553,parent+"DROP INDEX uq_ab");
reject("required parent primary",1553,parent+"DROP PRIMARY KEY");
reject("required child column",1828,child+"DROP COLUMN pid");
reject("required parent column",1829,parent+"DROP COLUMN id");
reject("required parent table",3730,"DROP TABLE rel_parent");
reject("truncate referenced parent",1701,"TRUNCATE TABLE rel_parent");
reject("incompatible parent change",3780,parent+"MODIFY id BIGINT");
reject("incompatible child change",3780,child+"MODIFY pid BIGINT");
reject("duplicate schema foreign key",1826,
  "CREATE TABLE rel_bad(pid INT,CONSTRAINT REL_PID FOREIGN KEY(pid) REFERENCES rel_parent(id))");
for (const [label,code,target] of [
  ["nonunique",6125,"rel_parent(b)"],["missing column",3734,"rel_parent(z)"],
  ["unknown table",1824,"rel_missing(id)"],["arity",1239,"rel_parent(a,b)"],
]) reject("foreign reference "+label,code,
  "CREATE TABLE rel_bad(pid INT,FOREIGN KEY(pid) REFERENCES "+target+")");
reject("missing child key field",1072,child+"ADD FOREIGN KEY(z) REFERENCES rel_parent(id)");
check("foreign key release retains index",child+"DROP FOREIGN KEY rel_pid",indexList);
reject("inplace validating foreign key",1846,
  child+"ADD FOREIGN KEY(pid) REFERENCES rel_parent(id), ALGORITHM=INPLACE");
check("replace implicit key on copy",
  child+"ADD FOREIGN KEY by_pid(pid) REFERENCES rel_parent(id)",indexList,rules("rel_child"));
check("covering index replaces implicit",child+"ADD INDEX by_owner(pid,id)",indexList);
reject("required covering key",1553,child+"DROP INDEX by_owner");
check("switch covering index atomically",
  child+"DROP INDEX by_owner, ADD INDEX owner_alt(pid)",indexList);
check("renamed implicit key retained",
  child+"RENAME INDEX Rel_pair TO pair_keep",child+"ADD INDEX wider(x,y,id)",indexList);
check("rename both ends of relationship",
  child+"RENAME TO rel_detail",parent+"RENAME COLUMN a TO part",
  "RENAME TABLE rel_parent TO rel_master",rules("rel_detail"),usage("rel_detail"));
check("cascade via renamed parent",
  "UPDATE rel_master SET part=8 WHERE id=4","SELECT * FROM rel_detail ORDER BY id",
  "DELETE FROM rel_master WHERE id=4","SELECT * FROM rel_detail ORDER BY id");
check("implicit index name collision",
  "CREATE TABLE rel_aux(p INT,q INT,KEY p(q),FOREIGN KEY(p) REFERENCES rel_master(id))",
  keys("rel_aux"),"DROP TABLE rel_aux");
check("shared composite foreign index",
  `CREATE TABLE rel_aux(p INT,q INT,CONSTRAINT short_key FOREIGN KEY(p) REFERENCES rel_master(id),
    CONSTRAINT long_key FOREIGN KEY(p,q) REFERENCES rel_master(part,b))`,
  keys("rel_aux"),rules("rel_aux"),"DROP TABLE rel_aux","DROP TABLE rel_detail","DROP TABLE rel_master");

const settings = "SELECT @@session.foreign_key_checks AS s,@@global.foreign_key_checks AS g";
const imported = "SELECT * FROM import_child ORDER BY id";
check("load child before parent",settings,
  "SET @saved_checks=@@foreign_key_checks","SET SESSION foreign_key_checks=0",settings,
  "SHOW VARIABLES LIKE 'foreign_key_checks'",
  "CREATE TABLE import_child(id INT PRIMARY KEY,pid INT,n INT)",
  "INSERT INTO import_child VALUES(1,4,0)",
  `ALTER TABLE import_child ADD CONSTRAINT import_fk FOREIGN KEY(pid)
    REFERENCES import_parent(id) ON DELETE CASCADE,ALGORITHM=INPLACE`,
  usage("import_child"),rules("import_child"));
reject("unchecked missing unique key",6125,"CREATE TABLE import_parent(id INT)");
reject("unchecked incompatible parent",3780,"CREATE TABLE import_parent(id BIGINT PRIMARY KEY)");
reject("unchecked drop supporting key",1553,"ALTER TABLE import_child DROP INDEX import_fk");
check("restore session without revalidation","SET foreign_key_checks=@saved_checks",settings,
  "INSERT INTO import_child VALUES(2,NULL,0)",imported);
const orphanUpdate = "UPDATE import_child SET n=1 WHERE id=1";
if (process.env.MYLITEDB_REFERENCE_RELEASE?.startsWith("8.4.")) {
  check("orphan update without parent table", orphanUpdate);
} else {
  reject("orphan update without parent table",1452,orphanUpdate);
}
check("orphan unchanged without parent table","UPDATE import_child SET pid=pid",imported);
reject("missing parent after restore",1452,"INSERT INTO import_child VALUES(3,7,0)");
check("late parent creation","CREATE TABLE import_parent(id INT PRIMARY KEY)",
  rules("import_child"),"UPDATE import_child SET n=2",imported);
reject("changed orphan after restore",1452,"UPDATE import_child SET pid=5 WHERE id=1");
check("suspend cascade and parent protection",
  "INSERT INTO import_parent VALUES(4)","SET @@session.foreign_key_checks=OFF",
  "DELETE FROM import_parent",imported,"TRUNCATE TABLE import_parent",
  "DROP TABLE import_parent",rules("import_child"),
  "CREATE TABLE import_parent(id INT PRIMARY KEY)","SET foreign_key_checks=DEFAULT",settings);
reject("reject quoted numeric checks",1231,"SET foreign_key_checks='0'");
reject("reject invalid checks",1231,"SET foreign_key_checks=2");
check("resume cascade on repaired reference","SET foreign_key_checks=1","INSERT INTO import_parent VALUES(4)",
  "DELETE FROM import_parent",imported,"DROP TABLE import_child","DROP TABLE import_parent");
check("checks global default","SET GLOBAL foreign_key_checks=OFF",settings,
  "SET SESSION foreign_key_checks=DEFAULT",settings,
  "SET GLOBAL foreign_key_checks=DEFAULT",settings,"SET foreign_key_checks=ON",settings);
