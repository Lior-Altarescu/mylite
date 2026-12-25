const createSql = `CREATE TABLE metadata_fields (
  id INT PRIMARY KEY AUTO_INCREMENT,
  doc JSON,
  tiny_value TINYINT,
  small_value SMALLINT,
  int_value INT,
  unsigned_value INT UNSIGNED,
  big_value BIGINT,
  varchar_value VARCHAR(37),
  char_value CHAR(9),
  decimal_value DECIMAL(10,2),
  date_value DATE,
  datetime_value DATETIME(3),
  timestamp_value TIMESTAMP(3),
  duration TIME(6),
  bits BIT(9),
  fixed_bytes BINARY(3),
  variable_bytes VARBINARY(8),
  text_value TEXT
)`;

const insertSql = `INSERT INTO metadata_fields VALUES
  (1, '"hello"', -7, 1234, 123456, 4000000000, 9000000000000,
   'varchar text', 'char text', 12345.67, '2024-02-29',
   '2024-02-29 12:34:56.789', '2024-02-29 12:34:56.789', '-25:02:03.123456', 257, 'hi', 'short', 'longer text')`;
const lobCreateSql = `CREATE TABLE lob_fields (
  id INT PRIMARY KEY,
  tiny_text TINYTEXT, text_value TEXT, medium_text MEDIUMTEXT, long_text LONGTEXT,
  tiny_blob TINYBLOB, blob_value BLOB, medium_blob MEDIUMBLOB, long_blob LONGBLOB
)`;
const lobInsertSql = "INSERT INTO lob_fields VALUES (1,'é','é','é','é',X'FF00',X'FF00',X'FF00',X'FF00')";
const lobQueries = [
  ["lob binary concat", "SELECT id,CONCAT(tiny_blob,'!') AS a,CONCAT(blob_value,'!') AS b,CONCAT(medium_blob,'!') AS c,CONCAT(long_blob,'!') AS d FROM lob_fields"],
  ["lob text concat", "SELECT id,CONCAT(tiny_text,'!') AS a,CONCAT(text_value,'!') AS b,CONCAT(medium_text,'!') AS c,CONCAT(long_text,'!') AS d FROM lob_fields"],
  ["lob hex widths", "SELECT id,HEX(tiny_text) AS a,HEX(text_value) AS b,HEX(medium_text) AS c,HEX(long_text) AS d,HEX(tiny_blob) AS e,HEX(medium_blob) AS f FROM lob_fields"],
  ["lob derived binary concat", "SELECT d.id,CONCAT(d.blob_value,d.tiny_blob) AS joined_bytes FROM (SELECT id,blob_value,tiny_blob FROM lob_fields) d"],

  ["lob direct fields", "SELECT id,tiny_text,text_value,medium_text,long_text,tiny_blob,blob_value,medium_blob,long_blob FROM lob_fields"],
  ["lob hex and concatenation", "SELECT id,HEX(blob_value) AS blob_hex,CONCAT(text_value,'!') AS text_concat,CONCAT(tiny_text,'!') AS tiny_concat FROM lob_fields"],
  ["lob text conversion", "SELECT id,CONVERT(text_value USING utf8mb4) AS converted_text,CONVERT(medium_text USING utf8mb4) AS converted_medium FROM lob_fields"],
  ["lob derived hex and concat", "SELECT d.id,HEX(d.long_blob) AS long_hex,CONCAT(d.long_text,'!') AS long_concat FROM (SELECT id,long_blob,long_text FROM lob_fields) AS d"],
];

const epochSql = `SELECT UNIX_TIMESTAMP(datetime_value) AS dt_seconds,
  UNIX_TIMESTAMP(timestamp_value) AS ts_seconds,
  FROM_UNIXTIME(int_value) AS local_time,
  CONVERT_TZ(datetime_value,'+00:00','+05:45') AS shifted,
  FROM_UNIXTIME(1.25) AS fractional_time,
  UNIX_TIMESTAMP('2024-02-29 00:00:00.000001') AS precise_seconds
  FROM metadata_fields`;
const starSql = "SELECT * FROM metadata_fields";
const expressionSql = `SELECT
  tiny_value + 1 AS incremented,
  CONCAT(varchar_value, '!') AS extended_text,
  decimal_value * 2 AS doubled_decimal
FROM metadata_fields`;
const aliasSql = `SELECT
  id AS row_id,
  doc AS json_alias,
  tiny_value AS tiny_alias,
  small_value AS small_alias,
  int_value AS int_alias,
  unsigned_value AS unsigned_alias,
  big_value AS big_alias,
  varchar_value AS varchar_alias,
  char_value AS char_alias,
  decimal_value AS decimal_alias,
  date_value AS date_alias,
  datetime_value AS datetime_alias,
  timestamp_value AS timestamp_alias,
  duration AS time_alias,
  bits AS bit_alias,
  fixed_bytes AS binary_alias,
  variable_bytes AS varbinary_alias,
  text_value AS text_alias
FROM metadata_fields AS m`;

const joinProjection = "SELECT m.id AS left_id, r.id AS right_id, r.fixed_bytes, r.decimal_value FROM metadata_fields AS m";
const unionLiterals = `SELECT 1+2 AS a, 1 AS b, 2.1 AS c, 12.30 AS d, 'é' AS e, X'FF00' AS f, NULL AS g, NULL AS h
  FROM metadata_fields UNION ALL
  SELECT 3+4, 2.50, 345.678, 'x', 123, 'é', 1, NULL FROM metadata_fields`;
const joinQueries = [
  ["union signed integer and decimal", "SELECT int_value AS union_integer, decimal_value AS union_decimal FROM metadata_fields UNION ALL SELECT decimal_value AS union_integer, tiny_value AS union_decimal FROM metadata_fields WHERE id<0"],
  ["union signed widths and nullability", "SELECT tiny_value AS union_tiny, small_value AS union_small, int_value AS union_int FROM metadata_fields UNION ALL SELECT small_value AS union_tiny, int_value AS union_small, big_value AS union_int FROM metadata_fields WHERE id<0"],
  ["union unsigned and signed columns", "SELECT unsigned_value AS union_unsigned, int_value AS union_signed FROM metadata_fields UNION ALL SELECT int_value AS union_unsigned, unsigned_value AS union_signed FROM metadata_fields WHERE id<0"],
  ["union text and decimal", "SELECT varchar_value AS union_text, decimal_value AS union_number FROM metadata_fields UNION ALL SELECT decimal_value AS union_text, varchar_value AS union_number FROM metadata_fields"],
  ["derived union text and binary", "SELECT u.union_text,u.union_bytes FROM (SELECT varchar_value AS union_text,fixed_bytes AS union_bytes FROM metadata_fields UNION ALL SELECT char_value AS union_text,variable_bytes AS union_bytes FROM metadata_fields WHERE id<0) u"],
  ["intersect decimal", "SELECT 1 AS a INTERSECT SELECT 1.00"],
  ["except integer", "SELECT 1 AS a EXCEPT SELECT 2"],
  ["except all duplicates", "SELECT 1 AS a UNION ALL SELECT 1 EXCEPT ALL SELECT 1"],
  ["intersect all nulls", "SELECT NULL AS a INTERSECT ALL SELECT NULL"],
  ["intersect precedence", "SELECT 1 AS a UNION SELECT 2 INTERSECT SELECT 2 ORDER BY a"],
  ["except table columns", "SELECT int_value AS a FROM metadata_fields EXCEPT SELECT small_value FROM metadata_fields"],
  ["intersect table columns", "SELECT int_value AS a FROM metadata_fields INTERSECT ALL SELECT int_value FROM metadata_fields"],
  ["union populated exact numbers", "SELECT int_value AS a, big_value AS b, unsigned_value AS c, decimal_value AS d FROM metadata_fields UNION ALL SELECT decimal_value,decimal_value,decimal_value,1.234 FROM metadata_fields"],
  ["union required and optional", "SELECT id AS a, id AS b, fixed_bytes AS c, char_value AS d FROM metadata_fields UNION ALL SELECT id,NULL,fixed_bytes,char_value FROM metadata_fields"],
  ["union column expressions", "SELECT m.id+1 AS a, m.int_value AS b, m.unsigned_value AS c FROM metadata_fields m UNION ALL SELECT decimal_value,'x',unsigned_value FROM metadata_fields"],
  ["union binary conversions", "SELECT varchar_value AS a, int_value AS b, decimal_value AS c FROM metadata_fields UNION ALL SELECT variable_bytes,variable_bytes,variable_bytes FROM metadata_fields"],
  ["union mixed fixed columns", "SELECT char_value AS a, fixed_bytes AS b FROM metadata_fields UNION ALL SELECT fixed_bytes,1 FROM metadata_fields"],
  ["union numeric and text columns", "SELECT int_value AS a, decimal_value AS b FROM metadata_fields UNION ALL SELECT varchar_value,char_value FROM metadata_fields"],
  ["union empty first branch", "SELECT decimal_value AS a, varchar_value AS b FROM metadata_fields WHERE id<0 UNION ALL SELECT int_value,small_value FROM metadata_fields"],
  ["union binary literals and text columns", "SELECT varchar_value AS a, X'6162' AS b FROM metadata_fields UNION ALL SELECT X'C3A9',char_value FROM metadata_fields"],
  ["literal union coercions", unionLiterals],
  ["derived union coercions", `SELECT * FROM (${unionLiterals}) d`],
  ["union decimal widths", "SELECT 1.2 AS a,0.25 AS b,123.1 AS c FROM metadata_fields UNION ALL SELECT 123,0.2,0.123 FROM metadata_fields"],
  ["union binary and nullable fields", "SELECT X'FF' AS a,'hello' AS b,NULL AS c,'x' AS d FROM metadata_fields UNION ALL SELECT 1,X'00',1.20,NULL FROM metadata_fields"],
  ["union distinct after conversion", "SELECT 1 AS a,1 AS b FROM metadata_fields UNION SELECT '1',1.00 FROM metadata_fields"],
  ["union all three branches", "SELECT 1 AS a FROM metadata_fields UNION ALL SELECT 2.5 FROM metadata_fields UNION ALL SELECT 'ab' FROM metadata_fields"],
  ["derived union integer names", "SELECT * FROM (SELECT 1+2 UNION ALL SELECT 3+4) d"],
  ["materialized derived label widths", "SELECT * FROM (SELECT 1+2, 1000000+1, 10000000+1, 1+2.5 FROM metadata_fields LIMIT 1) d"],
  ["materialized string labels", "SELECT * FROM (SELECT REPEAT('é',2),REPEAT(X'FF',2) FROM metadata_fields LIMIT 1) d"],
  ["constant derived labels", "SELECT * FROM (SELECT 1+2, 1 + 2, ' hi ', 12, 3.5) d"],
  ["constant CTE labels", "WITH c AS (SELECT 1+2) SELECT c.`1+2` FROM c"],
  ["derived integer label widths", "SELECT * FROM (SELECT 1+2, 1000000+1, 10000000+1, 1+2.5 FROM metadata_fields) d"],
  ["derived repeat labels", "SELECT * FROM (SELECT REPEAT('é',2),REPEAT(X'FF',2) FROM metadata_fields) d"],
  ["CTE arithmetic label", "WITH c AS (SELECT 1+2 FROM metadata_fields) SELECT c.`1+2` FROM c"],
  ["labels after wildcard", "SELECT *, REPEAT('a',2) FROM metadata_fields"],
  ["labels around wildcard", "SELECT LPAD('x',3,'a'), m.*, REPEAT('a',2) FROM metadata_fields AS m"],
  ["outer CTE wildcard labels", "WITH x AS (SELECT id, varchar_value FROM metadata_fields) SELECT x.*, REPEAT('a',2) FROM x"],
  ["source expression labels", "SELECT LPAD('é,é',5,'a'), rPaD('x',  3,'z'), REPEAT('a,b',2), id AS original_id FROM metadata_fields"],
  ["comments in source labels", "SELECT /* before */ REPEAT('é', /* keep */ 2) /* after */, SPACE(1+2) FROM metadata_fields"],
  ["nullable arithmetic counts", "SELECT SPACE(NULL+1) AS a, REPEAT('x',NULL+1) AS b, LPAD('a',2-2,'x') AS c, RPAD(X'FF',1-2,X'00') AS d FROM metadata_fields"],
  ["approximate string counts", "SELECT SPACE(2.5e0) AS a, REPEAT('x',3.5e0) AS b, LPAD('a',2.5e0+0,'b') AS c FROM metadata_fields"],
  ["fractional and text string counts", "SELECT SPACE(2.5) AS a, SPACE('2.6') AS b, REPEAT('ab',2.49) AS c, LPAD('x',-0.5,'y') AS d FROM metadata_fields"],
  ["arithmetic string counts", "SELECT SPACE((1+2)*2) AS a, REPEAT('x',1-3) AS b, LPAD('z',-(-2),'_') AS c, RPAD('é',5%3,'x') AS d, RPAD(X'FF',3 DIV 2,X'00') AS e, LPAD('x',5/2,'a') AS f, SPACE(2.6) AS g, SPACE(id+1) AS h FROM metadata_fields"],
  ["column repeat counts", "SELECT SPACE(id) AS a, REPEAT(varchar_value,id) AS b, REPEAT(variable_bytes,id) AS c FROM metadata_fields"],
  ["column pad lengths", "SELECT LPAD(varchar_value,id,'x') AS a, RPAD(variable_bytes,id,X'FF') AS b FROM metadata_fields"],
  ["literal pad lengths", "SELECT LPAD('é',3,X'41') AS a, RPAD(X'FF00',5,X'ABCD') AS b, LPAD(X'FF',4,'a') AS c FROM metadata_fields"],
  ["null and negative counts", "SELECT SPACE(NULL) AS a, REPEAT('a',NULL) AS b, REPEAT('a',-2) AS c, RPAD('a',NULL,'x') AS d, LPAD('a',-1,'b') AS e FROM metadata_fields"],
  ["derived text lengths", "SELECT d.id, CHAR_LENGTH(d.varchar_value) AS chars, LENGTH(d.char_value) AS bytes, BIT_LENGTH(d.fixed_bytes) AS bits FROM (SELECT * FROM metadata_fields) d"],
  ["cte byte lengths", "WITH data_rows AS (SELECT id, variable_bytes, char_value FROM metadata_fields) SELECT id, OCTET_LENGTH(variable_bytes) AS octets, CHARACTER_LENGTH(char_value) AS chars FROM data_rows"],
  ["derived text hex", "SELECT d.id, HEX(d.varchar_value) AS hex_text, HEX(d.char_value) AS hex_short FROM (SELECT id, varchar_value, char_value FROM metadata_fields LIMIT 1) d"],
  ["derived binary xor values", "SELECT d.id, d.fixed_bytes ^ X'010203' AS masked FROM (SELECT id, fixed_bytes FROM metadata_fields) d"],

  ["recursive numeric seed", "WITH RECURSIVE seq(n) AS (SELECT 10 UNION ALL SELECT n+1 FROM seq WHERE n<13) SELECT n AS step FROM seq ORDER BY n"],
  ["recursive table seed", "WITH RECURSIVE seq(n,b) AS (SELECT id,fixed_bytes FROM metadata_fields UNION ALL SELECT n+1,b FROM seq WHERE n<3) SELECT n,b FROM seq ORDER BY n"],
  ["chained merged cte", "WITH a AS (SELECT id AS k, decimal_value FROM metadata_fields t), c AS (SELECT k AS h,decimal_value FROM a x) SELECT * FROM c y"],
  ["chained cte limited anchor", "WITH a AS (SELECT id AS k, decimal_value FROM metadata_fields t LIMIT 1), c AS (SELECT k AS h,decimal_value FROM a x) SELECT * FROM c y"],
  ["chained cte limited projection", "WITH a AS (SELECT id AS k, decimal_value FROM metadata_fields t), c AS (SELECT k AS h,decimal_value FROM a x LIMIT 1) SELECT * FROM c y"],
  ["cte outer calculations", "WITH a AS (SELECT id, decimal_value FROM metadata_fields) SELECT id+1 AS next_id, decimal_value*3 AS product FROM a"],
  ["derived outer calculations", "SELECT d.id AS k, d.id+1 AS next_id, d.decimal_value*2 AS product FROM (SELECT id,decimal_value FROM metadata_fields) d"],

  ["derived join using shared key", "SELECT id, m.char_value, d.fixed_bytes FROM metadata_fields m JOIN (SELECT id,fixed_bytes FROM metadata_fields src) d USING(id)"],
  ["two derived join sources", "SELECT a.id, b.payload FROM (SELECT id FROM metadata_fields x) a JOIN (SELECT id, fixed_bytes AS payload FROM metadata_fields y) b ON a.id=b.id"],
  ["derived join temporary fields", "SELECT m.id, d.k AS match_id, d.fixed_bytes FROM metadata_fields m LEFT JOIN (SELECT id AS k, fixed_bytes FROM metadata_fields src LIMIT 1) d ON d.k=m.id"],
  ["derived nested join on nullable side", "SELECT d.payload AS bytes, d.value_id FROM metadata_fields m LEFT JOIN (SELECT a.fixed_bytes AS payload, b.id AS value_id FROM metadata_fields a JOIN metadata_fields b ON a.id=b.id) d ON d.value_id=m.id"],

  ["left join arithmetic nullability", "SELECT m.id, m.id+1 AS left_plus, m.id+r.id AS total FROM metadata_fields m LEFT JOIN metadata_fields r ON r.id=m.id+1"],
  ["joined binary expressions", "SELECT m.id, HEX(r.fixed_bytes) AS as_hex, m.fixed_bytes ^ r.fixed_bytes AS xor_bytes FROM metadata_fields m JOIN metadata_fields r USING(id)"],
  ["joined decimal product", "SELECT m.id, m.decimal_value*r.decimal_value AS product FROM metadata_fields m JOIN metadata_fields r USING(id)"],
  ["joined text widths", "SELECT m.id, CONCAT(m.char_value,r.varchar_value) AS label FROM metadata_fields m JOIN metadata_fields r USING(id)"],
  ["self join", joinProjection + " JOIN metadata_fields AS r ON m.id=r.id"],
  ["left join nullable right projections", joinProjection + " LEFT JOIN metadata_fields AS r ON r.id=m.id+1"],
  ["comma join", joinProjection + ", metadata_fields AS r WHERE m.id=r.id"],
  ["join aliases and wildcards", "SELECT r.id AS match_id, r.fixed_bytes AS right_bytes, m.* FROM metadata_fields AS m LEFT JOIN metadata_fields AS r ON r.id=m.id+1"],
  ["coalesced wildcard", "SELECT * FROM metadata_fields AS m JOIN metadata_fields AS r USING (tiny_value)"],
  ["qualified USING key", "SELECT id, r.id AS right_id FROM metadata_fields AS m LEFT JOIN metadata_fields AS r USING (id)"],
  ["join integer arithmetic aliases", "SELECT m.id AS left_id, r.id AS right_id, m.tiny_value+1 AS left_increment, r.int_value+2 AS right_increment FROM metadata_fields AS m JOIN metadata_fields AS r ON m.id=r.id"],
  ["left join decimal multiplication aliases", "SELECT m.id AS left_id, r.id AS right_id, m.decimal_value*2 AS left_decimal, r.decimal_value*3 AS right_decimal FROM metadata_fields AS m LEFT JOIN metadata_fields AS r ON r.id=m.id+1"],
  ["left join concatenated varchar aliases", "SELECT m.id AS left_id, r.id AS right_id, CONCAT(m.varchar_value,':',r.varchar_value) AS joined_text FROM metadata_fields AS m LEFT JOIN metadata_fields AS r ON r.id=m.id+1"],
  ["all merged derived types", "SELECT * FROM (SELECT * FROM metadata_fields AS src) AS d"],
  ["all temporary derived types", "SELECT * FROM (SELECT * FROM metadata_fields AS src LIMIT 1) AS d"],
  ["derived alias list", "SELECT d.* FROM (SELECT id, tiny_value FROM metadata_fields AS src) AS d(k, n)"],
  ["distinct derived keys", "SELECT d.* FROM (SELECT DISTINCT id, int_value FROM metadata_fields AS src) AS d"],
  ["simple CTE aliases", "WITH d AS (SELECT id AS k, fixed_bytes FROM metadata_fields AS src) SELECT d.k AS x, d.fixed_bytes FROM d"],
  ["derived table direct projection", "SELECT d.id, d.fixed_bytes, d.decimal_value FROM (SELECT id, fixed_bytes, decimal_value FROM metadata_fields) AS d"],
  ["nested derived aliases", "SELECT outer_d.row_id, outer_d.payload FROM (SELECT inner_d.source_id AS row_id, inner_d.payload FROM (SELECT id AS source_id, varchar_value AS payload FROM metadata_fields) AS inner_d) AS outer_d"],
  ["derived wildcard projection", "SELECT d.* FROM (SELECT id, fixed_bytes, decimal_value FROM metadata_fields) AS d"],
  ["derived computed inner field", "SELECT d.id, d.adjusted_value FROM (SELECT id, tiny_value+1 AS adjusted_value FROM metadata_fields) AS d"],
  ["derived projection with limit", "SELECT d.id, d.fixed_bytes, d.decimal_value FROM (SELECT id, fixed_bytes, decimal_value FROM metadata_fields ORDER BY id LIMIT 1) AS d"],
  ["derived table on left join side", "SELECT d.id AS derived_id, m.id AS base_id, m.fixed_bytes, m.decimal_value FROM (SELECT id FROM metadata_fields) AS d LEFT JOIN metadata_fields AS m ON m.id=d.id"],
  ["derived table on right with missing row", "SELECT m.id AS base_id, d.id AS derived_id, d.fixed_bytes, d.decimal_value FROM metadata_fields AS m LEFT JOIN (SELECT id, fixed_bytes, decimal_value FROM metadata_fields WHERE id>1) AS d ON d.id=m.id"],
  ["derived join qualified wildcard", "SELECT m.id AS base_id, d.* FROM metadata_fields AS m LEFT JOIN (SELECT id, fixed_bytes, decimal_value FROM metadata_fields) AS d ON d.id=m.id+1"],
  ["single cte join projection", "WITH projected AS (SELECT id, fixed_bytes, decimal_value FROM metadata_fields) SELECT m.id AS base_id, projected.id AS cte_id, projected.fixed_bytes, projected.decimal_value FROM metadata_fields AS m LEFT JOIN projected ON projected.id=m.id+1"],
  ["chained nonrecursive ctes", "WITH first_rows AS (SELECT id, fixed_bytes FROM metadata_fields), second_rows AS (SELECT id, decimal_value FROM first_rows JOIN metadata_fields USING(id)) SELECT second_rows.id, first_rows.fixed_bytes, second_rows.decimal_value FROM first_rows JOIN second_rows ON first_rows.id=second_rows.id"],
  ["independent joined ctes", "WITH left_rows AS (SELECT id, fixed_bytes FROM metadata_fields), right_rows AS (SELECT id, decimal_value FROM metadata_fields) SELECT left_rows.id AS left_id, right_rows.id AS right_id, left_rows.fixed_bytes, right_rows.decimal_value FROM left_rows JOIN right_rows ON left_rows.id=right_rows.id"],
  ["cte explicit column aliases", "WITH projected(source_id, payload, amount) AS (SELECT id, fixed_bytes, decimal_value FROM metadata_fields) SELECT projected.source_id, projected.payload, projected.amount FROM projected"],
  ["cte with inner limit join", "WITH limited AS (SELECT id, fixed_bytes, decimal_value FROM metadata_fields ORDER BY id LIMIT 1) SELECT m.id AS base_id, limited.id AS limited_id, limited.fixed_bytes, limited.decimal_value FROM metadata_fields AS m JOIN limited ON limited.id=m.id"],
  ["cte left join missing row", "WITH projected AS (SELECT id, fixed_bytes, decimal_value FROM metadata_fields WHERE id>1) SELECT m.id AS base_id, projected.id AS projected_id, projected.fixed_bytes, projected.decimal_value FROM metadata_fields AS m LEFT JOIN projected ON projected.id=m.id"],
  ["concat derived varchar and char", "SELECT d.id, CONCAT(d.varchar_value,':',d.char_value) AS combined_text FROM (SELECT id, varchar_value, char_value FROM metadata_fields) AS d"],
  ["hex cte fixed and variable binary", "WITH binary_rows AS (SELECT id, fixed_bytes, variable_bytes FROM metadata_fields) SELECT binary_rows.id, HEX(binary_rows.fixed_bytes) AS fixed_hex, HEX(binary_rows.variable_bytes) AS variable_hex FROM binary_rows"],
  ["xor derived binary fields", "SELECT d.id, HEX(d.fixed_bytes ^ d.fixed_bytes) AS binary_xor FROM (SELECT id, fixed_bytes, variable_bytes FROM metadata_fields) AS d"],
  ["nested concat cte", "WITH inner_text AS (SELECT id, CONCAT(varchar_value,':',char_value) AS first_text FROM metadata_fields), outer_text AS (SELECT id, CONCAT(first_text,'!') AS final_text FROM inner_text) SELECT outer_text.id, outer_text.final_text FROM outer_text"],
  ["mixed derived and physical varchar concat", "SELECT d.id, CONCAT(d.varchar_value,'/',m.char_value) AS mixed_text FROM (SELECT id, varchar_value FROM metadata_fields) AS d JOIN metadata_fields AS m ON m.id=d.id"],
];

function stableFields(fields) {
  return fields.map((field) => ({
    name: field.name ?? null,
    orgName: field.orgName ?? null,
    table: field.table ?? null,
    orgTable: field.orgTable ?? null,
    db: field.schema ?? field.db ?? null,
    columnType: field.columnType ?? field.type ?? null,
    columnLength: field.columnLength ?? null,
    flags: field.flags ?? null,
    decimals: field.decimals ?? null,
    characterSet: field.characterSet ?? null,
  }));
}

async function collect(connection) {
  await connection.query(createSql);
  await connection.query(lobCreateSql);
  const collected = [];
  for (const sql of ["SHOW WARNINGS", "SHOW ERRORS", "SHOW COUNT(*) WARNINGS", "SHOW COUNT(*) ERRORS"]) {
    for (const warn of [false, true]) {
      await connection.query(warn ? "SELECT SPACE('abc')" : "SELECT 1");
      const [rows, fields] = await connection.query(sql);
      collected.push({name: sql + (warn ? " with warnings" : " empty"), fields: stableFields(fields), rows});
    }
  }
  for (const state of ["empty", "populated"]) {
    if (state === "populated") {
      await connection.query(insertSql);
      await connection.query(lobInsertSql);
    }
    for (const [protocol, sql, params] of [
      ["text epoch fields", epochSql, undefined],
      ["prepared repeat counts", "SELECT SPACE(?) AS a, REPEAT('é',?) AS b, REPEAT(X'FF00',?) AS c, REPEAT(?,2) AS d FROM metadata_fields", [3,2,2,"ab"]],
      ["prepared approximate arithmetic counts", "SELECT SPACE(?+0) AS a, REPEAT('x',(?+0)) AS b FROM metadata_fields", [2.5,3.5]],
      ["constant derived parameters", "SELECT * FROM (SELECT REPEAT(?,2),SPACE(?)) d", ["z",3]],
      ["derived parameter labels", "SELECT * FROM (SELECT REPEAT(?,2),SPACE(?) FROM metadata_fields) d", ["a", 3]],
      ["prepared source labels", "SELECT REPEAT(?,2), LPAD('a', ?, 'b') FROM metadata_fields", ["é",3]],
      ["prepared fractional string counts", "SELECT SPACE(?) AS a, REPEAT('ab',?) AS b, LPAD('x',?,'y') AS c, RPAD(X'FF',?,X'00') AS d FROM metadata_fields", [2.5,3.5,2.6,2.5]],
      ["prepared arithmetic string counts", "SELECT SPACE(2+?) AS a, RPAD(X'FF',2+?,X'00') AS b FROM metadata_fields", [1,1]],
      ["prepared pad lengths", "SELECT LPAD('é',?,'x') AS a, RPAD(X'FF00',?,X'ABCD') AS b FROM metadata_fields", [3,5]],
      ["prepared epoch fields", `${epochSql} WHERE tiny_value >= ?`, [-10]],
      ["text", starSql, undefined],
      ["text aliases", aliasSql, undefined],
      ["text expression aliases", expressionSql, undefined],
      ["prepared", `${starSql} WHERE tiny_value >= ?`, [-10]],
      ["prepared aliases", `${aliasSql} WHERE tiny_value >= ?`, [-10]],
      ["prepared expression aliases", `${expressionSql} WHERE tiny_value >= ?`, [-10]],
      ...joinQueries.flatMap(([name, sql]) => [
        [name, sql, undefined],
        ["prepared " + name, sql, []],
      ]),
    ]) {
      const [rows, fields] = params === undefined
        ? await connection.query(sql)
        : await connection.execute(sql, params);
      collected.push({
        name: `${state} ${protocol}`,
        fields: stableFields(fields),
        rows,
      });
    }
    for (const [name, sql] of lobQueries) {
      for (const [method, query, params] of [["query", sql, undefined], ["execute", `${sql} WHERE id>=?`, [1]]]) {
        const [rows, fields] = params === undefined
          ? await connection.query(query)
          : await connection.execute(query, params);
        collected.push({name: `${state} ${name} ${method}`, fields: stableFields(fields), rows});
      }
    }
  }
  await connection.query("DROP TABLE lob_fields");
  await connection.query("DROP TABLE metadata_fields");
  return collected;
}

export async function fieldCases(reference, candidate) {
  const expected = await collect(reference);
  const actual = await collect(candidate);
  return expected.map((entry, index) => ({
    name: entry.name,
    expected: { fields: entry.fields, rows: entry.rows },
    actual: { fields: actual[index].fields, rows: actual[index].rows },
  }));
}
