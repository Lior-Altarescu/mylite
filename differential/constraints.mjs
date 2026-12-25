const q = sql => ({sql});
const alter = clauses => q("ALTER TABLE rule_child " + clauses);
const rules = table => q(`SELECT CONSTRAINT_NAME,CONSTRAINT_TYPE,ENFORCED
  FROM information_schema.TABLE_CONSTRAINTS
  WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='${table}'
  ORDER BY CONSTRAINT_TYPE,CONSTRAINT_NAME`);
const status = rules("rule_child");
const data = q("SELECT id,n FROM rule_child ORDER BY id");
export const constraintCases = [];
export const constraintErrors = [];
function check(name, ...steps) {
  constraintCases.push([name,steps]);
}
function reject(name,code,step) {
  check(name,step);
  constraintErrors.push([name,code]);
}
check("deferred check definition",
  q("CREATE TABLE rule_parent(id INT PRIMARY KEY)"),
  q(`CREATE TABLE rule_child(id INT PRIMARY KEY,pid INT,n INT,UNIQUE KEY uq(n),
    CONSTRAINT rule_pos CHECK(n>0) NOT ENFORCED,
    CONSTRAINT rule_high CHECK(n<10) ENFORCED,
    CONSTRAINT rule_fk FOREIGN KEY(pid) REFERENCES rule_parent(id))`),
  q("INSERT INTO rule_child VALUES(1,NULL,-1),(2,NULL,NULL)"),status,
  q(`SELECT CONSTRAINT_CATALOG,CONSTRAINT_NAME,CHECK_CLAUSE FROM information_schema.CHECK_CONSTRAINTS
    WHERE CONSTRAINT_SCHEMA=DATABASE() AND CONSTRAINT_NAME IN ('rule_pos','rule_high') ORDER BY CONSTRAINT_NAME`));
reject("failed validation",3819,alter("ALTER CHECK rule_pos ENFORCED"));
reject("failed combined validation",3819,alter("DROP CHECK rule_high, ALTER CONSTRAINT rule_pos ENFORCED"));
reject("failed new check",3819,alter("ADD CONSTRAINT rule_extra CHECK(n>3)"));
reject("existing check active",3819,q("INSERT INTO rule_child VALUES(3,NULL,11)"));
check("repair existing rows",status,data,q("UPDATE rule_child SET n=2 WHERE id=1"));
reject("noncopy validation",1845,alter("ALTER CHECK rule_pos ENFORCED, ALGORITHM=INPLACE"));
reject("lock free validation",1846,alter("ADD CONSTRAINT rule_extra CHECK(n<8), LOCK=NONE"));
check("validate once",alter("ALTER CONSTRAINT rule_pos ENFORCED"),alter("ALTER CHECK rule_pos ENFORCED"),status);
reject("enforced update",3819,q("UPDATE rule_child SET n=-2 WHERE id=1"));
reject("enforced insert",3819,q("INSERT INTO rule_child VALUES(3,NULL,0)"));
reject("same table check name",3822,alter("ADD CONSTRAINT rule_pos CHECK(n>1)"));
reject("schema check name",3822,q("CREATE TABLE rule_other(a INT CONSTRAINT rule_pos CHECK(a>0))"));
reject("missing check",3821,alter("DROP CHECK absent, DROP CHECK rule_high"));
reject("missing foreign key",1091,alter("DROP CHECK rule_high, DROP FOREIGN KEY absent"));
reject("missing generic constraint",3940,alter("DROP CONSTRAINT absent"));
reject("missing enforcement",3821,alter("ALTER CHECK absent NOT ENFORCED"));
reject("foreign key enforcement",3941,alter("ALTER CONSTRAINT rule_fk NOT ENFORCED"));
reject("unique key enforcement",3941,alter("ALTER CONSTRAINT uq NOT ENFORCED"));
reject("conflicting check edits",3821,alter("DROP CHECK rule_pos, ALTER CHECK rule_pos ENFORCED"));
check("multiple enforcement changes",status,data,
  alter("ALTER CHECK rule_pos NOT ENFORCED, ALTER CHECK rule_high NOT ENFORCED"),status,
  alter("ALTER CHECK rule_pos ENFORCED, ALTER CONSTRAINT rule_high ENFORCED"),status,
  alter("ADD CONSTRAINT rule_extra CHECK(n<8), ADD CONSTRAINT rule_low CHECK(n>1) NOT ENFORCED"),status);
check("mixed drops",alter("DROP CHECK rule_high, DROP FOREIGN KEY rule_fk"),status,
  alter("DROP CONSTRAINT rule_pos,DROP CONSTRAINT rule_extra,DROP CONSTRAINT uq"),status,
  q("INSERT INTO rule_child VALUES(3,99,2),(4,88,-1)"),data);
check("generated check names",
  q("CREATE TABLE rule_gen(a INT CHECK(a>=0),b INT CONSTRAINT rule_max CHECK(b<10) NOT ENFORCED,CHECK(a<>b))"),
  rules("rule_gen"),
  q("CREATE TABLE rule_clone LIKE rule_gen"),rules("rule_clone"),
  q("ALTER TABLE rule_gen DROP CHECK rule_gen_chk_1,ADD CHECK(a>2)"),rules("rule_gen"),
  q("ALTER TABLE rule_gen DROP CHECK rule_gen_chk_2,DROP CHECK rule_gen_chk_3"),rules("rule_gen"));
check("ambiguous constraints",q("CREATE TABLE rule_ambiguous(i INT UNIQUE,CONSTRAINT i CHECK(i>0))"));
reject("ambiguous constraint drop",3939,q("ALTER TABLE rule_ambiguous DROP CONSTRAINT i"));
reject("ambiguous enforcement",3939,q("ALTER TABLE rule_ambiguous ALTER CONSTRAINT i NOT ENFORCED"));
check("interleaved column and table checks",
  q(`CREATE TABLE rule_order(a INT,CHECK(a>1) NOT ENFORCED,b INT CHECK(b<7),
    CONSTRAINT rule_mix CHECK(a+b>0) NOT ENFORCED,c INT CONSTRAINT rule_opt CHECK(c<5) NOT ENFORCED)`),
  q("INSERT INTO rule_order VALUES(-3,1,9)"),rules("rule_order"));
reject("interleaved enforced column",3819,q("INSERT INTO rule_order VALUES(2,9,3)"));
reject("drop field with disabled dependency",3959,q("ALTER TABLE rule_order DROP COLUMN a"));
reject("rename checked column",3959,q("ALTER TABLE rule_order RENAME COLUMN b TO b2"));
check("remove check dependencies",
  q("ALTER TABLE rule_order MODIFY COLUMN b BIGINT"),rules("rule_order"),
  q("ALTER TABLE rule_order DROP COLUMN a, DROP CHECK rule_mix"),rules("rule_order"),
  q("ALTER TABLE rule_order RENAME TO rule_renamed"),rules("rule_renamed"),
  q("SELECT b,c FROM rule_renamed"));
check("type migration copy counts",
  q("CREATE TABLE rule_types(id INT PRIMARY KEY,a INT,b VARCHAR(10)) DEFAULT CHARSET=utf8mb4"),
  q("INSERT INTO rule_types VALUES(1,2,'abc')"),
  q("ALTER TABLE rule_types MODIFY COLUMN a INTEGER"),
  q("ALTER TABLE rule_types MODIFY COLUMN b VARCHAR(50)"),
  q("ALTER TABLE rule_types MODIFY COLUMN b VARCHAR(5)"),
  q("ALTER TABLE rule_types MODIFY COLUMN b VARCHAR(500)"));
reject("inplace type conversion",1846,q("ALTER TABLE rule_types MODIFY COLUMN a BIGINT,ALGORITHM=INPLACE"));
reject("lock free type conversion",1846,q("ALTER TABLE rule_types MODIFY COLUMN a BIGINT,LOCK=NONE"));
check("copied type conversion",q("ALTER TABLE rule_types MODIFY COLUMN a BIGINT,ALGORITHM=COPY"),
  q("SELECT * FROM rule_types"));
