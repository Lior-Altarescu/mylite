// The mysql2 execute cache reuses a handle for each distinct SQL string.
// Use the same text to test retained type conversions and new text to reset.
export const importCases = [];
export const importErrors = [];
const q = sql => ({sql});
const p = (sql,...params) => ({sql,params});
const state = q("SELECT @@foreign_key_checks AS f,@@unique_checks AS u");
const globals = q("SELECT @@global.foreign_key_checks AS f,@@global.unique_checks AS u");
const fk = value => p("SET foreign_key_checks=?",value);
function check(name,...steps) { importCases.push([name,steps]); }
function reject(name,code,step) {
  check(name,step);
  importErrors.push([name,code]);
}
check("prepared check strings",fk("OFF"),state,fk("ON"),state);
reject("prepared numeric text before integer",1231,fk("1"));
reject("prepared null before integer",1231,fk(null));
check("prepared integer check conversion",fk(false),state,fk(true),state,
  fk("ON"),q("SHOW WARNINGS"),state,fk("1"),state,fk(null),state);
reject("prepared floating check",1232,fk(0));
reject("prepared retained floating type",1232,fk("ON"));
check("fresh check binding",p("SET SESSION foreign_key_checks=?","ON"),state,
  p("SET @@session.foreign_key_checks=?",true),
  p("SET @@session.foreign_key_checks=?","1abc"),q("SHOW WARNINGS"),state);
reject("decimal text after integer binding",1232,p("SET @@session.foreign_key_checks=?","1.0"));
check("prepared global checks",p("SET GLOBAL foreign_key_checks=?",false),globals,state,
  p("SET GLOBAL foreign_key_checks=?",true),globals,state);
check("named import statement",q("PREPARE import_cfg FROM 'SET foreign_key_checks=?'"),
  q("SET @enabled=0"),q("EXECUTE import_cfg USING @enabled"),state,
  q("SET @enabled=1"),q("EXECUTE import_cfg USING @enabled"),state,
  q("DEALLOCATE PREPARE import_cfg"));
const saved = q("SELECT @saved_fk AS old_f,@saved_u AS old_u,@@foreign_key_checks AS f,@@unique_checks AS u");
check("save import switches",
  q("SET @saved_fk=@@SESSION.foreign_key_checks, FOREIGN_KEY_CHECKS=0"),
  q("SET @saved_u=@@UNIQUE_CHECKS, UNIQUE_CHECKS=0"),saved,
  q("SHOW VARIABLES LIKE 'unique_checks'"));
reject("atomic failed import switches",1231,
  q("SET @saved_fk=0, foreign_key_checks=1, unique_checks=2"));
check("restore both import switches",saved,
  q("SET foreign_key_checks=@saved_fk, unique_checks=@saved_u"),saved);
check("simultaneous import reads",
  q("SET foreign_key_checks=0,@saved_fk=@@foreign_key_checks,unique_checks=0,@saved_u=@@unique_checks"),saved,
  q("SET @saved_fk=0,foreign_key_checks=@saved_fk,@saved_u=0,unique_checks=@saved_u"),saved);
const both = "SET foreign_key_checks=?, unique_checks=?";
check("reprepare both import bindings",p(both,false,"ON"),state,
  p(both,"ON","ON"),q("SHOW WARNINGS"),state,
  p(both,"ON",false),q("SHOW WARNINGS"),state,p(both,true,true),state,
  p(both,"ON","OFF"),q("SHOW WARNINGS"),state,p(both,true,true),state);
check("prepared import save and restore",
  p("SET @saved_fk=@@foreign_key_checks,foreign_key_checks=?",false),saved,
  p("SET foreign_key_checks=@saved_fk"),state);
check("unique check defaults",q("SET GLOBAL unique_checks=0"),globals,state,
  q("SET SESSION unique_checks=DEFAULT"),state,q("SET GLOBAL unique_checks=DEFAULT"),globals,
  q("SET unique_checks=DEFAULT"),state,q("SET unique_checks=ON"),state);
