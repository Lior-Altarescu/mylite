import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { resolve } from "node:path";
import { MyLiteDB } from "./index.mjs";
const { default: mysql } = await import(resolve(process.argv[3]));
const cases = [
  "CREATE TABLE sales(id INT PRIMARY KEY, dept INT, qty INT)",
  "INSERT INTO sales VALUES(1,1,10),(2,1,10),(3,2,30),(4,2,5)",
  "WITH active AS (SELECT id,qty FROM sales WHERE qty>=10) SELECT id FROM active ORDER BY id",
  "SELECT id FROM (SELECT id FROM sales WHERE qty<20) AS d ORDER BY id",
  "SELECT dept FROM sales UNION SELECT 3 ORDER BY dept DESC LIMIT 2",
  "SELECT 1 AS n UNION ALL SELECT 1",
  "SELECT dept,COUNT(*) AS n FROM sales GROUP BY dept HAVING n>1 ORDER BY dept",
  "SELECT id FROM sales WHERE qty=(SELECT MAX(qty) FROM sales)",
  "SELECT id FROM sales WHERE id IN (SELECT id FROM sales WHERE dept=2) ORDER BY id",
  "SELECT (SELECT MIN(qty) FROM sales) AS x",
  "SELECT id,ROW_NUMBER() OVER(PARTITION BY dept ORDER BY qty DESC,id) AS n,RANK() OVER(ORDER BY qty) AS r,DENSE_RANK() OVER(ORDER BY qty) AS d FROM sales ORDER BY id",
  "CREATE TABLE nums(id INT PRIMARY KEY, a BIGINT UNSIGNED, b MEDIUMINT, c SMALLINT UNSIGNED, d TINYINT UNSIGNED, amt DECIMAL(65,30), f DOUBLE)",
  "INSERT INTO nums VALUES(1,18446744073709551615,-8388608,65535,255,12345678901234567890123456789012345.123456789012345678901234567890,1.25)",
  "INSERT INTO nums VALUES(2,'9223372036854775808',8388607,0,0,0.000000000000000000000000000001,-1.5)",
  "SELECT * FROM nums ORDER BY id",
  "SELECT SUM(amt) AS total,MAX(a) AS highest FROM nums",
  "SELECT id FROM nums WHERE a>9223372036854775808",
  "INSERT INTO nums(id,d) VALUES(3,256)",
  "INSERT INTO nums(id,a) VALUES(4,-1)",
  "INSERT INTO nums(id,b) VALUES(5,'32.5')",
  "SELECT b FROM nums WHERE id=5",
  "CREATE TABLE calendar(id INT PRIMARY KEY, d DATE, dt DATETIME(3), ts TIMESTAMP, t TIME(6))",
  "INSERT INTO calendar VALUES(1,'2024-02-29','2024-02-29 23:59:59.9996','2024-01-01 02:03:04','-35:02:03.123456')",
  "SELECT * FROM calendar",
  "INSERT INTO calendar(id,d) VALUES(2,'2023-02-29')",
  "INSERT INTO calendar(id,dt) VALUES(3,'2024-02-29 25:03:00')",
  "SELECT YEAR(d) AS y,MONTH(d) AS m,DAY(d) AS day_n,DAYOFYEAR(d) AS doy,QUARTER(d) AS q FROM calendar",
  "SELECT DATE(dt) AS dt_day,LAST_DAY(d) AS last_d,DATEDIFF(dt,d) AS diff FROM calendar",
  "SELECT ADDDATE(d,2) AS plus_d,SUBDATE(d,1) AS minus_d,DATE_FORMAT(dt,'%Y-%m-%d %H:%i:%s') AS fmt FROM calendar",
  "SELECT HOUR(t) AS h,MINUTE(t) AS m,SECOND(t) AS s,MICROSECOND(t) AS us FROM calendar",
  "CREATE TABLE words(id INT PRIMARY KEY,word VARCHAR(40) UNIQUE,exact_word VARCHAR(40) COLLATE utf8mb4_bin)",
  "INSERT INTO words VALUES(1,'Caf\u00e9','Caf\u00e9'),(2,'apple','APPLE'),(3,'Stra\u00dfe','Stra\u00dfe')",
  "SELECT id FROM words WHERE word='CAFE'",
  "SELECT id FROM words WHERE exact_word='cafe'",
  "SELECT id FROM words WHERE word LIKE 'caf_'",
  "SELECT id FROM words WHERE word IN ('STRASSE','APPLE') ORDER BY id",
  "SELECT word FROM words ORDER BY word",
  "INSERT INTO words VALUES(4,'cafe','cafe')",
  "SELECT COLUMN_NAME,COLLATION_NAME FROM information_schema.columns WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='words' ORDER BY COLUMN_NAME",
  "CREATE TABLE labels(label VARCHAR(12))",
  "INSERT INTO labels VALUES('a'),('A'),('\u00e1')",
  "SELECT COUNT(*) AS n FROM labels GROUP BY label",
  "CREATE TABLE docs(id INT PRIMARY KEY, body JSON)",
  'INSERT INTO docs VALUES(1,\'{"name":"Ada","tags":["a","b"],"nested":{"x":42},"b":true}\'),(2,JSON_OBJECT(\'name\',\'Bob\',\'tags\',JSON_ARRAY(1,2,NULL)))',
  "SELECT * FROM docs ORDER BY id",
  "SELECT id,JSON_EXTRACT(body,'$.tags[1]') AS tag,JSON_UNQUOTE(JSON_EXTRACT(body,'$.name')) AS username FROM docs ORDER BY id",
  "SELECT body->>'$.name' AS username,body->'$.nested.x' AS x FROM docs ORDER BY id",
  "SELECT JSON_TYPE(body) AS tp,JSON_LENGTH(body,'$.tags') AS n,JSON_DEPTH(body) AS depth_n,JSON_KEYS(body) AS k FROM docs ORDER BY id",
  "SELECT JSON_CONTAINS(body,'\"a\"','$.tags') AS hit FROM docs ORDER BY id",
  "UPDATE docs SET body=JSON_SET(body,'$.nested.x',43,'$.tags[2]','c') WHERE id=1",
  "SELECT JSON_REMOVE(body,'$.b') AS updated FROM docs WHERE id=1",
  "SELECT JSON_VALID('no') AS invalid_doc,JSON_VALID('[]') AS valid_doc",
  "INSERT INTO docs VALUES(3,'{bad')",
  "SELECT COUNT(*) AS n FROM docs",
  "SELECT UPPER(word) AS u,LOWER(word) AS l,CHAR_LENGTH(word) AS chars,LENGTH(word) AS bytes FROM words WHERE id=1",
  "SELECT CONCAT('a',NULL) AS nil, CONCAT_WS(',', 'a',NULL,'b') AS joined,TRIM(' test ') AS trimmed",
  "SELECT SUBSTRING('abcdef',-3,2) AS sub,LEFT('abc',2) AS l, RIGHT('abc',1) AS r",
  "SELECT LPAD('9',3,'0') AS p,RPAD('hi',5,'ab') AS q,REPLACE('banana','na','X') AS changed",
  "SELECT LOCATE('b','ABC') AS pos,INSTR('abc','c') AS inst,REVERSE('abc') AS rev",
  "SELECT HEX('abc') AS hexed,ASCII('A') AS a, BIT_LENGTH('a') AS bits,REPEAT('xy',2) AS rep",
  "SELECT IF(qty>10,'big','small') AS category,IFNULL(NULL,id) AS i FROM sales ORDER BY id",
  "SELECT COALESCE(NULL,NULL,7) AS v,NULLIF(5,5) AS n,ISNULL(NULL) AS z",
  "SELECT MOD(17,5) AS m,17%5 AS r,MOD(2,0) AS zero_div,ABS(-7) AS a",
  "SELECT CEIL(1.1) AS c,FLOOR(-1.1) AS f,SIGN(-2) AS s,SQRT(9) AS rt,POWER(2,3) AS p",
  "SELECT GREATEST(1,4,2) AS g,LEAST(2,3,4) AS l,FIELD('b','a','b') AS fld,FIND_IN_SET('b','a,b,c') AS idx",
  "SELECT CONCAT(UPPER(LEFT(word,1)),LOWER(SUBSTRING(word,2))) AS label FROM words WHERE id=2",
  "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n<6) SELECT SUM(n) AS total FROM seq",
  "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n<6) SELECT n FROM seq ORDER BY n DESC",
  "SELECT dept FROM sales GROUP BY dept HAVING SUM(qty)>25",
  "SELECT COUNT(DISTINCT qty) AS n,SUM(DISTINCT qty) AS s FROM sales",
  "SELECT COUNT(DISTINCT label) AS n FROM labels",
  "SELECT (SELECT id FROM sales) AS too_many",
  "SELECT id FROM sales WHERE EXISTS(SELECT id FROM sales WHERE qty=100)",
  "SELECT CAST('42' AS SIGNED) AS n,CAST(-1 AS UNSIGNED) AS u,CAST(123 AS CHAR) AS s",
  "SELECT CAST('123.456' AS DECIMAL(9,2)) AS rounded,CAST('2024-02-29' AS DATE) AS d",
  "SELECT CAST('{\"a\":3}' AS JSON) AS doc",
  "SELECT DATE_ADD('2024-01-31',INTERVAL 1 MONTH) AS last_d, DATE_SUB('2024-03-01',INTERVAL 1 DAY) AS prev",
  "SELECT DATE_ADD('2024-02-29 23:30:00',INTERVAL 90 MINUTE) AS shifted",
  "SELECT -9223372036854775808 AS low,18446744073709551615 AS high",
  "SELECT NUMERIC_PRECISION,NUMERIC_SCALE FROM information_schema.columns WHERE TABLE_NAME='nums' AND TABLE_SCHEMA=DATABASE() ORDER BY ORDINAL_POSITION",
  "CREATE TABLE timed(id INT PRIMARY KEY, created_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3))",
  "INSERT INTO timed(id) VALUES(1),(2)",
  "SELECT COUNT(DISTINCT created_at) AS stamps FROM timed",
  "SELECT NOW(3)=CURRENT_TIMESTAMP(3) AS same_time, DATE(NOW())=CURDATE() AS same_day",
];
async function compare(v) {
  const db = new MyLiteDB({ version: v.slice(0, v.lastIndexOf(".")) });
  const server = await mysql.createConnection({
    socketPath: resolve(process.argv[2], v + ".s"),
    user: "root",
    dateStrings: true,
    supportBigNumbers: true,
    charset: "utf8mb4",
  });
  const schema = "temp_" + randomUUID().replaceAll("-", "");
  let passed = 0;
  try {
    assert.equal((await server.query("SELECT VERSION() v"))[0][0].v, v);
    await server.query("CREATE DATABASE " + schema);
    await server.query("USE " + schema);
    for (const sql of cases) {
      try {
        let expected, err;
        try {
          [expected] = await server.query(sql);
        } catch (e) {
          if (!e.errno || e.fatal) throw e;
          err = e;
        }
        if (err) {
          assert.throws(() => db.query(sql), {
            errno: err.errno,
            sqlState: err.sqlState,
          });
        } else {
          const actual = db.query(sql);
          if (Array.isArray(expected)) assert.deepEqual(actual.rows, expected);
          else assert.equal(actual.affectedRows, expected.affectedRows);
        }
        passed++;
      } catch (e) {
        console.error(v, sql, e.message.slice(0, 350));
        process.exitCode = 1;
      }
    }
    console.log(v, passed, "/", cases.length);
  } finally {
    db.close();
    await server.query("DROP DATABASE IF EXISTS " + schema);
    await server.end();
  }
}
await Promise.all(["8.4.10", "9.7.4", "26.7.0", "26.10.0"].map(compare));
