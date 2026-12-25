const steps = (...queries) => queries.map(sql=>({sql}));
const properties = expr => `CHARSET(${expr}) AS cs, COLLATION(${expr}) AS co, COERCIBILITY(${expr}) AS precedence_value`;
const scalar = expr => ["expression properties "+expr, steps("SELECT "+properties(expr))];
const column = expr => ["column properties "+expr, steps("SELECT id, "+properties(expr)+" FROM collation_inputs ORDER BY id")];
export const derivationCases = [
  ...["'abc'", "123", "NULL", "'X' COLLATE utf8mb4_bin", "VERSION()", "DATABASE()", "NOW()", "X'41'", "CHARSET('x')", "CAST(1 AS CHAR)", "CAST('a' AS BINARY)"].map(scalar),
  ["connection collation in literals",steps(
    "SET NAMES utf8mb4 COLLATE utf8mb4_bin","SELECT "+properties("'x'")+", 'A'='a' AS same_case",
    "SET NAMES utf8mb4 COLLATE utf8mb4_unicode_ci","SELECT "+properties("'x'")+", 'A'='a' AS same_case")],
  ["nullable collation inputs",steps(
    "CREATE TABLE collation_inputs(id INT PRIMARY KEY, a VARCHAR(10) COLLATE utf8mb4_bin, b INT, d DATETIME, f VARBINARY(10), j JSON)",
    "INSERT INTO collation_inputs VALUES(1,NULL,NULL,NULL,NULL,NULL),(2,'a',1,'2020-01-01 00:00:00','ab','{}')")],
  ...["a","b","d","f","j","UPPER(a)","CONCAT(a,'abc')","CONCAT(a,'x' COLLATE utf8mb4_unicode_ci)"].map(column),
  ["null field metadata predicate",steps("SELECT id FROM collation_inputs WHERE COLLATION(a)='utf8mb4_bin' ORDER BY id")],
  ["explicit comparison precedence",steps(
    "SELECT id, a='A' AS implicit_case, a=('A' COLLATE utf8mb4_unicode_ci) AS on_right, ('A' COLLATE utf8mb4_unicode_ci)=a AS on_left, a LIKE ('A' COLLATE utf8mb4_unicode_ci) AS pattern_match FROM collation_inputs ORDER BY id",
    "DROP TABLE collation_inputs")],
  ["conflicting explicit collations",steps("SELECT 'A' COLLATE utf8mb4_bin = 'a' COLLATE utf8mb4_unicode_ci AS ok")],
  ["mismatched character set",steps("SELECT COLLATION('x' COLLATE latin1_bin) AS c")],
  ["unrecognized explicit collation",steps("SELECT COLLATION('x' COLLATE no_such_mode) AS c")],
];
export const derivationErrors = [
  ["conflicting explicit collations",1267], ["mismatched character set",1253], ["unrecognized explicit collation",1273],
];

for (const [label, sql, errno] of [
  ["charset arity","SELECT CHARSET()",1064],
  ["collation arity","SELECT COLLATION(1,2)",1064],
  ["coercibility arity","SELECT COERCIBILITY()",1582],
  ["connection charset mismatch","SET NAMES utf8mb4 COLLATE latin1_bin",1253],
  ["unknown connection collation","SET NAMES utf8mb4 COLLATE no_such_mode",1273],
  ["unknown connection character set","SET NAMES no_such_charset",1115],
]) {
  derivationCases.push([label,steps(sql)]);
  derivationErrors.push([label,errno]);
}
derivationCases.push(["failed changes preserve connection",steps("SELECT @@collation_connection AS co, COLLATION('a') AS literal_mode")]);
derivationCases.push(["insert expression properties",steps(
  "CREATE TABLE captured_props(cs VARCHAR(32),co VARCHAR(64),rank_value INT)",
  "INSERT INTO captured_props VALUES(CHARSET('x'),COLLATION('a' COLLATE utf8mb4_bin),COERCIBILITY(42))",
  "SELECT * FROM captured_props", "DROP TABLE captured_props")]);
