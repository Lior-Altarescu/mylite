import {networkCases, networkErrors} from "./network-functions.mjs";
import {namedZoneCases,namedZoneErrors} from "./named-zones.mjs";
import {bitStringCases,bitStringErrors} from "./bit-strings.mjs";
import {zoneCases,zoneErrors} from "./time-zones.mjs";
import {derivationCases,derivationErrors} from "./derivation.mjs";
import {charsetCases,charsetErrors} from "./charsets.mjs";
import {eventCases,eventErrors} from "./events.mjs";
import {scopeCases,scopeErrors} from "./procedure-scopes.mjs";
import {viewChecks,viewErrors} from "./view-checks.mjs";
import {triggerCases,triggerErrors} from "./triggers.mjs";
import {importCases,importErrors} from "./import-settings.mjs";
import {foreignCases,foreignErrors} from "./foreign-keys.mjs";
import {constraintCases,constraintErrors} from "./constraints.mjs";
import {indexCases,indexErrors} from "./indexes.mjs";
import {groupingCases,groupingErrors} from "./grouping.mjs";
import {windowCases,windowErrors} from "./windows.mjs";
const stable = value => {
  if (value instanceof Date) return value.toISOString();
  if (Buffer.isBuffer(value)) return value.toString('hex');
  if (Array.isArray(value)) return value.map(stable);
  if (value && typeof value === 'object') return Object.fromEntries(Object.keys(value).sort().map(k => [k, stable(value[k])]));
  return value;
};

async function capture(conn, steps) {
  const out = [];
  for (const step of steps) {
    try {
      const [rows] = step.params === undefined
        ? await conn.query(step.sql)
        : await conn.execute(step.sql, step.params);
      out.push(Array.isArray(rows) ? rows.map(stable) : { affectedRows: rows.affectedRows, insertId: rows.insertId, warningStatus: rows.warningStatus });
    } catch (error) {
      if (!error.errno || !error.sqlState || error.fatal) throw error;
      return { out, errno: error.errno, sqlState: error.sqlState };
    }
  }
  return { out };
}

const q = sql => ({ sql });
const p = (sql, params) => ({ sql, params });

const channelCommands = ["SHOW REPLICA STATUS", "START REPLICA", "STOP REPLICA", "RESET REPLICA", "RESET REPLICA ALL"];
const cases = [
  ["set operation collations", [
    q("CREATE TABLE set_modes (a VARCHAR(10) COLLATE utf8mb4_bin,b VARCHAR(10) COLLATE utf8mb4_unicode_ci,c VARCHAR(10) COLLATE utf8mb4_general_ci)"),
    q("INSERT INTO set_modes VALUES ('ABC','abc','Abc')"),
    q("SELECT 'abc' AS x INTERSECT SELECT 'ABC'"),
    q("SELECT 'é' AS x EXCEPT SELECT 'e'"),
    q("SELECT a AS x FROM set_modes UNION SELECT 'abc' ORDER BY x"),
    p("SELECT b AS x FROM set_modes UNION SELECT 'ABC'", []),
    q("SELECT a AS x FROM set_modes UNION SELECT b FROM set_modes ORDER BY x"),
    q("SELECT b AS x FROM set_modes UNION SELECT c FROM set_modes"),
  ]],
  ["set operation collation mismatch without rows", [
    q("DELETE FROM set_modes"),
    q("SELECT b AS x FROM set_modes UNION ALL SELECT c FROM set_modes"),
  ]],
  ["set operation collation cleanup", [q("DROP TABLE set_modes")]],
  ["union character column and binary literals", [
    q("CREATE TABLE union_charset (v VARCHAR(7))"),
    q("INSERT INTO union_charset VALUES ('é')"),
    q("SELECT v AS label FROM union_charset UNION ALL SELECT X'C3A9'"), q("SHOW WARNINGS"),
  ]],
  ["union invalid text", [q("SELECT v AS label FROM union_charset UNION ALL SELECT X'61FF62'")]],
  ["union invalid prepared", [p("SELECT X'FF4142434445464748' AS label UNION ALL SELECT v FROM union_charset", [])]],
  ["union cleanup", [
    q("DROP TABLE union_charset"),
  ]],
  ["packet overflow repeat utf8", [q("SELECT REPEAT('é',33554433) AS too_big"), q("SHOW WARNINGS")]],
  ["packet overflow prepared space", [p("SELECT SPACE(?) AS too_big", [67108865]), q("SHOW WARNINGS")]],
  ["packet overflow padding", [q("SELECT RPAD('x',16777217,'a') AS r, LPAD('x',16777217,'a') AS l"), q("SHOW WARNINGS")]],
  ["literal count resolution without rows", [
    q("SELECT REPEAT('a','2.2') AS v LIMIT 0"), q("SHOW WARNINGS"),
    p("SELECT SPACE('2x') AS v LIMIT ?", [0]), q("SHOW WARNINGS"),
  ]],
  ["prepared literal count diagnostics", [
    p("SELECT SPACE('2x') AS v", []), q("SHOW WARNINGS"),
    p("SELECT SPACE('2x') AS v", []), q("SHOW WARNINGS"),
  ]],
  ["text count whitespace and hex literals", [
    q("SELECT SPACE('  +3  ') AS a, REPEAT('a','') AS b, LPAD('z',' 2abc ','x') AS c, SPACE(X'03') AS d"),
    q("SHOW WARNINGS"),
  ]],
  ["bound decimal and exponent counts", [
    p("SELECT SPACE(?) AS a, REPEAT('abc',?) AS b, LPAD('z',?,'x') AS c, RPAD('t',?,'y') AS d", ['2.5','2e1','-0.5','3.0']),
    q("SHOW WARNINGS"),
  ]],
  ["literal string count coercions", [
    q("SELECT REPEAT('x','3tail') AS suffix, SPACE('word') AS nonnumeric, LPAD('a','2.8','x') AS decimal_text, RPAD('a','2e1','x') AS scientific_text, SPACE(0) AS zero_count, REPEAT('z',2) AS repeated, SPACE('2tail') AS padded"),
    q("SHOW WARNINGS"),
  ]],
  ["prepared string count coercions", [
    p("SELECT REPEAT('x',?) AS suffix, SPACE(?) AS nonnumeric, LPAD('a',?,'x') AS decimal_text, RPAD('a',?,'x') AS scientific_text, SPACE(?) AS zero_count", ['3tail', 'word', '2.8', '2e1', 0]),
    q("SHOW WARNINGS"),
  ]],
  ["literal and nested expression names", [
    q("SELECT '  hello ', 'a''b', ( 2 ), (1+2), concat('a,b', 'é'), NULL"),
    p("SELECT '  hello ', 'a''b', ( 2 ), (1+2), concat('a,b', 'é'), NULL", []),
  ]],
  ["unaliased padding expression names", [
    q("SELECT LPAD('x',3,'a'), LPAD( 'x' , 3 , 'a' ), rPaD('x',3,'b'), LPAD('x,y',4,','), LPAD(UPPER('a'),4,'z'), 1+/* inline */2 AS explicit_name"),
    q("SELECT 1 /* left boundary */ + 2, 1+2 /* right boundary */, 1 + 2"),
    q("SELECT DISTINCT LPAD('x',3,'a'), 1+2 FROM (SELECT 1 AS n UNION ALL SELECT 2 AS n) d"),
    q("SELECT LPAD('x',3,'a') AS explicitly_named"),
  ]],
  ["prepared unaliased repeat expression", [
    p("SELECT REPEAT(?,2)", ["ab"]),
  ]],
  ["first branch labels", [
    q("SELECT 1+2,REPEAT('a',2) UNION ALL SELECT 2+3,'x'"),
    p("SELECT 1+?,REPEAT('a',?) UNION ALL SELECT 2+3,'x'", [2,2]),
    q("(SELECT 1+2) UNION SELECT 3"),
  ]],
  ["outer CTE labels", [
    q("WITH a AS (SELECT 1 AS n), b AS (SELECT n FROM a) SELECT n+1 FROM b"),
    p("WITH a AS (SELECT 1 AS n) SELECT a.*,n+? FROM a", [2]),
  ]],
  ["unaliased names around wildcards", [
    q("CREATE TABLE expr_names_a(a_id INT, a_text VARCHAR(8))"),
    q("CREATE TABLE expr_names_b(b_id INT, b_text VARCHAR(8))"),
    q("INSERT INTO expr_names_a VALUES(1,'a')"),
    q("INSERT INTO expr_names_b VALUES(2,'b')"),
    q("SELECT *, a_id+10 FROM expr_names_a"),
    q("SELECT expr_names_a.*, a_text AS copied, a_id+20 FROM expr_names_a"),
    q("SELECT a_id+30, expr_names_a.* FROM expr_names_a"),
    q("SELECT *, b_id+40 FROM expr_names_b"),
    p("SELECT 1+2, expr_names_b.*, b_id+?, b_text AS copied FROM expr_names_b", [50]),
    q("WITH cte_left AS (SELECT a_id,a_text FROM expr_names_a), cte_right AS (SELECT b_id,b_text FROM expr_names_b) SELECT cte_left.*, cte_left.a_id+60, cte_right.*, cte_right.b_id+70 FROM cte_left JOIN cte_right ON 1=1"),
    q("SELECT a_id+80, a_text FROM expr_names_a UNION ALL SELECT b_id+90, b_text FROM expr_names_b"),
    q("(SELECT a_id+100, a_text FROM expr_names_a) UNION ALL SELECT b_id+110, b_text FROM expr_names_b"),
    q("DROP TABLE expr_names_b"),
    q("DROP TABLE expr_names_a"),
  ]],
  ["derived expression names", [
    q("SELECT * FROM (SELECT 1+2) d"),
    q("SELECT d.`1+2` FROM (SELECT 1+2) d"),
    q("SELECT * FROM (SELECT 1+2,1 + 2) d"),
    q("SELECT * FROM (SELECT ' hi ',2+3) d"),
    q("SELECT * FROM (SELECT 1+2 UNION ALL SELECT 3+4) d"),
    q("SELECT * FROM (SELECT 1+2) d(n)"),
  ]],
  ["nested source names across scopes", [
    q("WITH c AS (SELECT 1+2) SELECT c.`1+2` FROM c"),
    q("WITH c AS (SELECT 1+2 AS x) SELECT * FROM (SELECT x+3 FROM c) d"),
    q("SELECT * FROM (SELECT e.`1+2` AS n FROM (SELECT 1+2) e) d"),
    p("SELECT * FROM (SELECT REPEAT(?,2)) d", ["z"]),
  ]],
  ["nested unaliased names through derived tables and CTEs", [
    q("CREATE TABLE nested_expr_names(id INT, label VARCHAR(8))"),
    q("INSERT INTO nested_expr_names VALUES(2,'xy')"),
    q("SELECT d.level_one FROM (SELECT e.level_two AS level_one FROM (SELECT id+3 AS level_two FROM nested_expr_names) e) d"),
    q("WITH first_names AS (SELECT id+4 AS level_two FROM nested_expr_names), second_names AS (SELECT level_two AS level_one FROM first_names) SELECT c.level_one FROM second_names c"),
    q("SELECT d.`id+5` FROM (SELECT id+5 FROM nested_expr_names) d"),
    p("SELECT d.`REPEAT('q',?)` FROM (SELECT REPEAT('q',?) FROM nested_expr_names) d", [2]),
    q("SELECT REPEAT('r',2) FROM nested_expr_names"),
    p("SELECT REPEAT(?,2) FROM nested_expr_names", ["s"]),
    q("SELECT id+6 FROM nested_expr_names UNION ALL SELECT id+7 FROM nested_expr_names"),
    q("SELECT d.`id+8` AS outer_explicit FROM (SELECT id+8 FROM nested_expr_names) d"),
    q("DROP TABLE nested_expr_names"),
  ]],
  ["packet repeat edge cases", [q("SELECT REPEAT('',999999999) AS empty_text, REPEAT('a',-1) AS negative_count, HEX(REPEAT(X'FF00',2)) AS binary_repeat"), q("SHOW WARNINGS")]],
  ["packet concat exact limit", [q("SELECT OCTET_LENGTH(CONCAT(REPEAT('a',67108863),'!')) AS size_bytes"), q("SHOW WARNINGS")]],
  ["packet concat overflow", [q("SELECT OCTET_LENGTH(CONCAT(REPEAT('a',67108864),'!')) AS size_bytes"), q("SHOW WARNINGS")]],
  ["packet concat ws overflow", [q("SELECT LENGTH(CONCAT_WS('!',SPACE(67108864),NULL,'')) AS size_bytes"), q("SHOW WARNINGS")]],
  ["packet concat ws binary", [q("SELECT HEX(CONCAT_WS('!',X'FF00',NULL,'b')) AS raw_hex, CONCAT_WS('',NULL,'','abc') AS joined_text")]],

  ...eventCases,
  ...charsetCases,
  ...networkCases,
  ...derivationCases,
  ...zoneCases,
  ...bitStringCases,
  ...namedZoneCases,
  ...triggerCases,
  ...scopeCases,
  ...viewChecks,
  ["enum declaration order", [
    q("CREATE TABLE enum_order_test(id INT PRIMARY KEY, state ENUM('z','a','m'))"),
    q("INSERT INTO enum_order_test VALUES (1,'a'),(2,'m'),(3,NULL),(4,'z'),(5,'a')"),
    q("SELECT state AS label,id FROM enum_order_test ORDER BY label,id"),
    q("SELECT state,id FROM enum_order_test ORDER BY 1 DESC,2"),
    q("SELECT id FROM enum_order_test ORDER BY state,id"),
    q("DROP TABLE enum_order_test"),
  ]],
  ["JDBC information schema discovery", [
    q("SELECT DEFAULT_CHARACTER_SET_NAME, DEFAULT_COLLATION_NAME FROM information_schema.SCHEMATA WHERE SCHEMA_NAME='information_schema'"),
    q("CREATE TABLE reflected_columns(id INT AUTO_INCREMENT PRIMARY KEY, amount DECIMAL(8,2))"),
    q("SELECT COLUMN_NAME, COLLATION(DATA_TYPE) AS dt, COLLATION(COLUMN_TYPE) AS ct, COLLATION(COLUMN_DEFAULT) AS cd, COLLATION(COLUMN_COMMENT) AS cc, IF(EXTRA COLLATE utf8mb3_general_ci LIKE '%auto_increment%', 'YES','NO') AS generated_id FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='reflected_columns' ORDER BY ORDINAL_POSITION"),
    q("DROP TABLE reflected_columns"),
  ]],
  ["JDBC startup variables", [
    q("SELECT @@session.auto_increment_increment AS inc, @@init_connect AS init_sql, @@interactive_timeout AS idle, @@license AS edition, @@net_write_timeout AS write_timeout, @@performance_schema AS enabled"),
    q("SHOW VARIABLES LIKE 'performance_schema'"),
    q("SET character_set_results = NULL"),
    q("SELECT @@character_set_results AS cs, @@global.character_set_results AS server_cs"),
    q("SET NAMES utf8mb4"),
    q("SELECT @@character_set_results AS cs"),
  ]],
  ["column comments and ORM time precision", [
    q("CREATE TABLE orm_times(id INT COMMENT 'owner''s ID', birthday DATE, observed DATETIME(3) COMMENT 'recorded', created TIMESTAMP, span TIME(6))"),
    q("SELECT COLUMN_NAME,COLUMN_COMMENT,DATETIME_PRECISION FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='orm_times' ORDER BY ORDINAL_POSITION"),
    q("ALTER TABLE orm_times MODIFY COLUMN observed DATETIME(4) COMMENT 'updated'"),
    q("SELECT COLUMN_NAME,COLUMN_COMMENT,DATETIME_PRECISION FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='orm_times' ORDER BY ORDINAL_POSITION"),
    q("DROP TABLE orm_times"),
  ]],
  ["decimal aliases in ORM tables", [
    q("CREATE TABLE orm_numbers(id INTEGER NOT NULL AUTO_INCREMENT, price NUMERIC(9,2) NOT NULL, discount DEC(7,3), PRIMARY KEY(id))"),
    q("INSERT INTO orm_numbers(price,discount) VALUES(2.30,-1.125)"),
    q("SELECT id,price,discount FROM orm_numbers"),
    q("SELECT COLUMN_NAME,DATA_TYPE,COLUMN_TYPE,NUMERIC_PRECISION,NUMERIC_SCALE FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='orm_numbers' AND COLUMN_NAME <> 'id' ORDER BY ORDINAL_POSITION"),
    q("DROP TABLE orm_numbers"),
  ]],
  ...windowCases,
  ...groupingCases,
  ...indexCases,
  ...constraintCases,
  ...foreignCases,
  ...importCases,
  ["default channel", [q("SHOW REPLICA STATUS FOR CHANNEL ''"), q("STOP REPLICA FOR CHANNEL ''"),
    q("SHOW WARNINGS"), q("RESET REPLICA FOR CHANNEL ''"), q("SHOW WARNINGS"), q("RESET REPLICA ALL FOR CHANNEL ''")]],
  ["start unconfigured channel", [q("START REPLICA FOR CHANNEL ''")]],
  ...channelCommands.map(cmd => ["unknown channel " + cmd, [q(cmd + " FOR CHANNEL 'Missing'")]]),
  ['scalar expressions', [q('SELECT 7 AS n, 3 * 4 AS product, NULL IS NULL AS nil')]],
  ['where order and limit', [q('CREATE TABLE c2_order (id INT, label VARCHAR(12))'), q("INSERT INTO c2_order VALUES (1,'a'),(2,'b'),(3,'c')"), q('SELECT id,label FROM c2_order WHERE id >= 2 ORDER BY id DESC LIMIT 1')]],
  ['inner join rows', [q('CREATE TABLE c3_a (id INT, v INT)'), q('CREATE TABLE c3_b (id INT, w INT)'), q('INSERT INTO c3_a VALUES (1,4),(2,5),(3,6)'), q('INSERT INTO c3_b VALUES (1,10),(3,30)'), q('SELECT a.id,a.v,b.w FROM c3_a a JOIN c3_b b ON a.id=b.id ORDER BY a.id')]],
  ['left join nulls', [q('CREATE TABLE c4_x (id INT)'), q('CREATE TABLE c4_y (id INT, val VARCHAR(8))'), q('INSERT INTO c4_x VALUES (1),(2)'), q("INSERT INTO c4_y VALUES (1,'yes')"), q('SELECT x.id,y.val FROM c4_x x LEFT JOIN c4_y y ON x.id=y.id ORDER BY x.id')]],
  ['group by having', [q('CREATE TABLE c5_g (grp VARCHAR(4), n INT)'), q("INSERT INTO c5_g VALUES ('a',2),('a',3),('b',9)"), q('SELECT grp,SUM(n) AS total,COUNT(*) AS cnt FROM c5_g GROUP BY grp HAVING SUM(n)>4 ORDER BY grp')]],
  ['distinct and in', [q('CREATE TABLE c6_d (v INT)'), q('INSERT INTO c6_d VALUES (1),(1),(2),(3)'), q('SELECT DISTINCT v FROM c6_d WHERE v IN (1,3) ORDER BY v')]],
  ['union all', [q('SELECT 1 AS v UNION ALL SELECT 2 AS v ORDER BY v')]],
  ['insert update delete', [q('CREATE TABLE c8_mut (id INT PRIMARY KEY, v INT)'), q('INSERT INTO c8_mut VALUES (1,10),(2,20)'), q('UPDATE c8_mut SET v=v+1 WHERE id=2'), q('DELETE FROM c8_mut WHERE id=1'), q('SELECT * FROM c8_mut ORDER BY id')]],
  ['primary key duplicate error', [q('CREATE TABLE c9_pk (id INT PRIMARY KEY)'), q('INSERT INTO c9_pk VALUES (1)'), q('INSERT INTO c9_pk VALUES (1)')]],
  ['not null error', [q('CREATE TABLE c10_nn (v INT NOT NULL)'), q('INSERT INTO c10_nn VALUES (NULL)')]],
  ['unique key error', [q('CREATE TABLE c11_u (v INT UNIQUE)'), q('INSERT INTO c11_u VALUES (5),(5)')]],
  ['foreign key reject', [q('CREATE TABLE c12_parent (id INT PRIMARY KEY)'), q('CREATE TABLE c12_child (pid INT, FOREIGN KEY (pid) REFERENCES c12_parent(id))'), q('INSERT INTO c12_child VALUES (99)')]],
  ['alter add column', [q('CREATE TABLE c13_alt (id INT)'), q('INSERT INTO c13_alt VALUES (8)'), q("ALTER TABLE c13_alt ADD COLUMN note VARCHAR(10) DEFAULT 'ok'"), q('SELECT id,note FROM c13_alt')]],
  ['rename table', [q('CREATE TABLE c14_old (v INT)'), q('INSERT INTO c14_old VALUES (4)'), q('RENAME TABLE c14_old TO c14_new'), q('SELECT * FROM c14_new')]],
  ['drop table and missing table error', [q('CREATE TABLE c15_drop (v INT)'), q('DROP TABLE c15_drop'), q('SELECT * FROM c15_drop')]],
  ["TIME exact boundaries", [q("CREATE TABLE duration_limits (v TIME(6))"),
    q("INSERT INTO duration_limits VALUES ('838:59:59'),('-838:59:59'),('838:59:58.999999')"),
    q("SELECT v FROM duration_limits ORDER BY v")]],
  ["TIME above maximum", [q("INSERT INTO duration_limits VALUES ('838:59:59.000001')")]],
  ["TIME below minimum", [q("INSERT INTO duration_limits VALUES ('-838:59:59.000001')")]],
  ['timestamp metadata', [q('CREATE TABLE c16_ts (id INT, created TIMESTAMP DEFAULT CURRENT_TIMESTAMP, changed TIMESTAMP DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP)'), q("SELECT COLUMN_NAME,DATA_TYPE,COLUMN_DEFAULT,EXTRA,IS_NULLABLE FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='c16_ts' ORDER BY ORDINAL_POSITION")]],
  ['timestamp insert explicit value', [q('CREATE TABLE c17_ts (id INT, happened TIMESTAMP NULL DEFAULT NULL)'), q("INSERT INTO c17_ts VALUES (1,'2020-01-02 03:04:05')"), q('SELECT id,happened FROM c17_ts')]],
  ['prepared scalar params', [p('SELECT ? + ? AS sum, CONCAT(?, ?) AS joined', [4, 6, 'a', 'b'])]],
  ['prepared insert params', [q('CREATE TABLE c19_p (id INT, txt VARCHAR(20))'), p('INSERT INTO c19_p VALUES (?,?)', [2, 'hello']), p('SELECT id,txt FROM c19_p WHERE id=?', [2])]],
  ['prepared null param', [p('SELECT ? IS NULL AS is_null', [null])]],
  ['syntax error', [q('SELEC 1')]],
  ['unknown column error', [q('CREATE TABLE c22_none (id INT)'), q('SELECT absent_column FROM c22_none')]],
  ['division by zero deterministic null', [q('SELECT 5 / 0 AS result')]],
  ['invalid column definition', [q('CREATE TABLE c24_bad (id NOT_A_TYPE)')]],
  ['truncate table', [q('CREATE TABLE c25_tr (id INT)'), q('INSERT INTO c25_tr VALUES (1),(2)'), q('TRUNCATE TABLE c25_tr'), q('SELECT COUNT(*) AS n FROM c25_tr')]],
];

const errors = new Map([
  ["set operation collations", 1271],
  ["set operation collation mismatch without rows", 1271],
  ...eventErrors,
  ...derivationErrors,
  ...zoneErrors,
  ...charsetErrors,
  ...networkErrors,
  ...bitStringErrors,
  ...namedZoneErrors,
  ...triggerErrors,
  ...scopeErrors,
  ...viewErrors,
  ...windowErrors,
  ...groupingErrors,
  ...indexErrors,
  ...constraintErrors,
  ...foreignErrors,
  ...importErrors,
  ["TIME above maximum", 1292], ["TIME below minimum", 1292],
  ["start unconfigured channel", 1200],
  ...channelCommands.map(cmd => ["unknown channel " + cmd, 3074]),
  ["primary key duplicate error", 1062], ["not null error", 1048],
  ["unique key error", 1062], ["foreign key reject", 1452],
  ["drop table and missing table error", 1146], ["syntax error", 1064],
  ["unknown column error", 1054], ["invalid column definition", 1064],
]);

export async function runCases(reference, candidate, release) {
  const results = [];
  for (const [name, commands] of cases) {
    const invalid = name === "union invalid text" || name === "union invalid prepared";
    const truncates = invalid && release.startsWith("8.4.");
    const steps = truncates ? [...commands, q("SHOW WARNINGS")] : commands;
    const errno = invalid && !truncates ? 3854 : errors.get(name);
    const expected = await capture(reference, steps);
    if (expected.errno !== errno || expected.out.length !== steps.length - Number(errno !== undefined)) {
      throw Error(`Unexpected reference result for ${name}: ${JSON.stringify(expected)}`);
    }
    const actual = await capture(candidate, steps);
    results.push({ name, expected, actual });
  }
  return results;
}
