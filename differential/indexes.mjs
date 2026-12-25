const q = sql => ({sql});
const alter = clauses => q("ALTER TABLE ix_migration " + clauses);
const metadata = table => q(`SELECT INDEX_NAME, SEQ_IN_INDEX, COLUMN_NAME, NON_UNIQUE, IS_VISIBLE
  FROM information_schema.STATISTICS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='${table}'
  ORDER BY COLUMN_NAME, NON_UNIQUE, SEQ_IN_INDEX`);
const status = metadata("ix_migration");
const errors = [
  ["missing rename source",1176,alter("RENAME INDEX missing TO renamed")],
  ["duplicate rename target",1061,alter("RENAME INDEX x TO y")],
  ["duplicate final names",1061,alter("RENAME INDEX x TO z, RENAME INDEX y TO Z")],
  ["repeated source",1176,alter("RENAME KEY x TO z, RENAME KEY x TO w")],
  ["rename chain",1176,alter("RENAME INDEX x TO z, RENAME INDEX z TO w")],
  ["missing second rename",1176,alter("RENAME INDEX x TO z, RENAME INDEX missing TO w")],
  ["rename primary",1280,alter("RENAME INDEX `PRIMARY` TO old_pk")],
  ["rename to primary",1280,alter("RENAME INDEX x TO `PRIMARY`")],
  ["hide primary",3522,alter("ALTER INDEX `PRIMARY` INVISIBLE")],
  ["hide missing",1176,alter("ALTER INDEX missing INVISIBLE")],
  ["hide renamed",1176,alter("RENAME KEY x TO z, ALTER INDEX z INVISIBLE")],
  ["hide original",1176,alter("ALTER INDEX x INVISIBLE, RENAME KEY x TO z")],
  ["drop missing key",1091,alter("DROP INDEX missing")],
  ["invisible unique duplicate",1062,q("INSERT INTO ix_migration VALUES(2,2,99)")],
  ["implicit primary visibility",3522,q("ALTER TABLE ix_implicit ALTER INDEX a INVISIBLE")],
  ["create invisible implicit primary",3522,q("CREATE TABLE ix_bad(a INT NOT NULL,UNIQUE KEY k(a) INVISIBLE)")],
];
export const indexErrors = errors.map(([name,code])=>[name,code]);
export const indexCases = [
  ["invisible index definitions",[
    q("CREATE TABLE ix_migration(id INT PRIMARY KEY,a INT,b INT,UNIQUE KEY x(a) INVISIBLE,KEY y(b,a))"),
    q("INSERT INTO ix_migration VALUES(1,2,3)"), status,
    q("CREATE TABLE ix_implicit(a INT NOT NULL UNIQUE,b INT NOT NULL UNIQUE)"),
    q("ALTER TABLE ix_implicit ALTER INDEX b INVISIBLE"), metadata("ix_implicit"),
  ]],
  ...errors.map(([name,,step])=>[name,[step]]),
  ["atomic index swaps",[
    status,q("SELECT * FROM ix_migration WHERE a=2"),
    alter("RENAME INDEX x TO y,RENAME KEY y TO x"),q("SHOW WARNINGS"),status,
    alter("RENAME INDEX y TO x,RENAME INDEX x TO y,ALGORITHM=COPY"),q("SHOW WARNINGS"),status,
    alter("RENAME KEY x TO y,RENAME KEY y TO z"),q("SHOW WARNINGS"),status,
    alter("RENAME KEY z TO x"),q("SHOW WARNINGS"),status,
    alter("RENAME KEY x TO ByB, RENAME INDEX y TO ByA, ALGORITHM=INPLACE"),status,
    alter("ALTER INDEX bya VISIBLE, ALTER INDEX BYB INVISIBLE"),status,
    q("CREATE TABLE ix_copy LIKE ix_migration"),metadata("ix_copy"),
    alter("DROP KEY ByB, RENAME KEY ByA TO ByB"),status,
  ]],
  ["standalone invisible indexes",[
    q("CREATE INDEX ix_extra ON ix_migration(b) INVISIBLE"),status,
    alter("DROP INDEX ix_extra, DROP INDEX ByB"),status,
    alter("ADD UNIQUE INDEX ua(a) INVISIBLE, ADD KEY kb(b) VISIBLE"),status,
    alter("ALTER INDEX ua VISIBLE, ALTER INDEX ua INVISIBLE"),status,
    q("DROP INDEX ua ON ix_migration"),status,
  ]],
];
