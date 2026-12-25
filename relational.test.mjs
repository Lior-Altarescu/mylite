import assert from 'node:assert/strict';
import { MyLiteDB } from './index.mjs';

const teams = 'CREATE TABLE teams (id INT PRIMARY KEY, name VARCHAR(24) NOT NULL UNIQUE)';
const people = `CREATE TABLE people (
  id INT PRIMARY KEY AUTO_INCREMENT,
  team_id INT,
  email VARCHAR(40) NOT NULL,
  points INT NOT NULL DEFAULT 10,
  active BOOLEAN DEFAULT TRUE,
  note TEXT,
  UNIQUE KEY uq_email (email)
)`;
const seed = `INSERT INTO people (team_id,email,points) VALUES
  (1,'a',20),(1,'b',10),(2,'c',-8),(NULL,'d',DEFAULT)`;
const report = `SELECT t.name, COUNT(*) AS joined_rows, COUNT(p.id) AS members,
  SUM(p.points) AS total, AVG(p.points) AS mean, MIN(p.points) AS low, MAX(p.points) AS high
  FROM teams AS t LEFT JOIN people p ON t.id = p.team_id
  GROUP BY t.name ORDER BY total DESC`;
const statements = [
  [teams], [people], ["INSERT INTO teams VALUES (1,'Alpha'),(2,'Beta'),(3,'Gamma')"],
  [seed], [report], ['CREATE INDEX by_team ON people (team_id)'], [report],
  ['SELECT * FROM people ORDER BY id'],
  ['SELECT id FROM people WHERE team_id = ? ORDER BY id', [1]],
  ['UPDATE people SET points = points * ? + ?, note = ? WHERE team_id = ? AND active = TRUE', [2,1,"it's ok",1]],
  ['UPDATE people SET points = points WHERE id = 1'],
  ['UPDATE people SET team_id = 2, active = FALSE WHERE email = ?', ['b']],
  ['SELECT * FROM people WHERE team_id = 1'], [report],
  ['SELECT p.email, t.name FROM people p INNER JOIN teams t ON t.id = p.team_id WHERE p.points >= ? ORDER BY p.email', [0]],
  ['SELECT team_id, COUNT(*) AS n FROM people GROUP BY team_id ORDER BY team_id'],
  ['SELECT COUNT(*) AS n, AVG(points) AS mean, SUM(points) AS total FROM people WHERE points > 100'],
  ['DELETE FROM people WHERE team_id IS NULL OR points < ?', [0]],
  ['SELECT * FROM people WHERE team_id = 2'], [report],
  ['CREATE UNIQUE INDEX unique_team_email ON people (team_id, email)'],
  ['DELETE FROM people'], ['SELECT COUNT(*) AS n FROM people'],
  ["INSERT INTO people (email) VALUES ('a')"], ['SELECT * FROM people']
];

const db = new MyLiteDB();
const compare = process.argv.includes('--compare');
const ref = compare ? await (await import('mysql-wasm')).MySQL.create() : null;
const results = [];
try {
  for (const [sql, params = []] of statements) {
    try {
      const actual = db.query(sql, params);
      results.push(actual);
      if (ref) {
        const expected = await ref.query(sql, params);
        for (const key of Object.keys(actual)) assert.deepEqual(actual[key], expected[key]);
      }
    } catch (err) {
      console.error(sql);
      throw err;
    }
  }
  assert.deepEqual(results[4], results[6]);
  assert.deepEqual(results[4].rows, [
    {name:'Alpha', joined_rows:2, members:2, total:'30', mean:'15.0000', low:10, high:20},
    {name:'Beta', joined_rows:1, members:1, total:'-8', mean:'-8.0000', low:-8, high:-8},
    {name:'Gamma', joined_rows:1, members:0, total:null, mean:null, low:null, high:null}
  ]);
  assert.deepEqual(results[12].rows.map(r=>r.id), [1]);
  assert.deepEqual(results[14].rows, [{email:'a',name:'Alpha'},{email:'b',name:'Beta'}]);
  assert.deepEqual(results[16].rows, [{n:0,mean:null,total:null}]);
  assert.deepEqual(results[18].rows.map(r=>r.email), ['b']);
  assert.deepEqual(results.at(-1).rows, [{id:5,team_id:null,email:'a',points:10,active:1,note:null}]);
  console.log(statements.length, compare ? 'statements matched mysql-wasm' : 'relational statements passed');
} finally {
  db.close();
  await ref?.close();
}

const root = new MyLiteDB();
root.query(people);
root.query(seed);
assert.deepEqual(root.query(`SELECT team_id+? AS bucket,COUNT(*) AS c FROM people
  WHERE team_id IS NOT NULL GROUP BY bucket ORDER BY 2 DESC`,[10]).rows, [
  {bucket:11,c:2},{bucket:12,c:1},
]);
assert.deepEqual(root.query(`SELECT email,points,COUNT(*) AS c FROM people
  GROUP BY email ORDER BY points DESC,id`).rows, [
  {email:"a",points:20,c:1},{email:"b",points:10,c:1},
  {email:"d",points:10,c:1},{email:"c",points:-8,c:1},
]);
assert.deepEqual(root.query(`SELECT team_id,SUM(points) AS total,
  RANK() OVER (ORDER BY SUM(points) DESC) AS r,SUM(COUNT(*)) OVER () AS members
  FROM people GROUP BY team_id HAVING SUM(points)>? ORDER BY r`, [0]).rows, [
  {team_id:1,total:"30",r:1,members:"3"},
  {team_id:null,total:"10",r:2,members:"3"},
]);
assert.deepEqual(root.query(`SELECT id, NTILE(?) OVER w AS bucket, LAG(points,1,0) OVER w AS prev,
  NTH_VALUE(points,2) OVER w AS second_point, CUME_DIST() OVER w AS c
  FROM people WINDOW w AS (ORDER BY id) ORDER BY id`, [3]).rows, [
  {id:1,bucket:1,prev:0,second_point:null,c:0.25},
  {id:2,bucket:1,prev:20,second_point:10,c:0.5},
  {id:3,bucket:2,prev:10,second_point:10,c:0.75},
  {id:4,bucket:3,prev:-8,second_point:10,c:1},
]);
assert.deepEqual(root.query(`SELECT id,COUNT(*) OVER (ORDER BY points RANGE ? PRECEDING) AS c
  FROM people ORDER BY id`, [10]).rows, [
  {id:1,c:3},{id:2,c:2},{id:3,c:1},{id:4,c:2},
]);
assert.deepEqual(root.query(`SELECT id,COUNT(*) OVER w1 AS c,LAST_VALUE(points) OVER w1 AS v
  FROM people WINDOW w1 AS (w2 ROWS ? PRECEDING),w2 AS (PARTITION BY team_id ORDER BY id)
  ORDER BY id`, [1]).rows, [
  {id:1,c:1,v:20},{id:2,c:2,v:10},{id:3,c:1,v:-8},{id:4,c:1,v:10},
]);
assert.deepEqual(root.query(`SELECT id, COUNT(*) OVER(ORDER BY points) AS cumulative,
  FIRST_VALUE(points) OVER(ORDER BY id ROWS BETWEEN ? FOLLOWING AND UNBOUNDED FOLLOWING) AS next_points
  FROM people ORDER BY id`, [1]).rows, [
  {id:1,cumulative:4,next_points:10},
  {id:2,cumulative:3,next_points:-8},
  {id:3,cumulative:1,next_points:10},
  {id:4,cumulative:3,next_points:null},
]);
root.query('CREATE INDEX by_team ON people (team_id)');
const child = root.fork();
const before = root.query('SELECT * FROM people');
for (const bad of [
  "UPDATE people SET email = 'duplicate' WHERE team_id = 1",
  "UPDATE people SET points = NULL",
  "INSERT INTO people (email) VALUES ('new'),('a')",
  "UPDATE people SET id = 1 WHERE id = 2",
  'DELETE FROM people LIMIT 2',
  'CREATE INDEX invalid_text ON people (note)',
  'CREATE UNIQUE INDEX failed ON people (team_id)',
  'SELECT points, COUNT(*) FROM people',
  'SELECT * FROM people WHERE missing = 5'
]) {
  assert.throws(()=>child.query(bad), undefined, bad);
  assert.deepEqual(child.query('SELECT * FROM people'), before);
}
child.query('CREATE INDEX failed ON people (points)');
child.query("UPDATE people SET team_id = 3, email = 'new' WHERE email = 'a'");
assert.deepEqual(child.query("SELECT * FROM people WHERE email='a'").rows, []);
assert.equal(child.query('DELETE FROM people WHERE team_id=1').affectedRows, 1);
assert.deepEqual(child.query('SELECT id FROM people WHERE team_id=3').rows, [{id:1}]);
assert.equal(child.query("INSERT INTO people (email) VALUES ('b')").insertId, 5);
assert.deepEqual(root.query('SELECT * FROM people'), before);
assert.deepEqual(root.query('SELECT id FROM people WHERE team_id=1').rows, [{id:1},{id:2}]);
child.query('CREATE TABLE pairs (a INT, b INT, PRIMARY KEY (a,b), INDEX by_b (b))');
child.query('INSERT INTO pairs VALUES (1,1),(1,2)');
assert.throws(()=>child.query('INSERT INTO pairs VALUES (1,1)'));
assert.throws(()=>child.query('INSERT INTO pairs VALUES (NULL,1)'));
assert.throws(()=>root.query('SELECT * FROM pairs'));
child.close();
root.close();
console.log('Constraint rollback, index maintenance and branch isolation passed');

const weekDates = new MyLiteDB();
weekDates.query('CREATE TABLE week_dates (d DATE)');
weekDates.query("INSERT INTO week_dates VALUES ('2021-01-01'), (NULL)");
assert.deepEqual(
  weekDates.query(
    'SELECT WEEK(d, ?) AS mode_week, WEEK(d) AS default_week, WEEKOFYEAR(d) AS week_of_year, YEARWEEK(d, 3) AS iso_yearweek FROM week_dates ORDER BY d IS NULL',
    [3],
  ).rows,
  [
    { mode_week: 53, default_week: 0, week_of_year: 53, iso_yearweek: 202053 },
    { mode_week: null, default_week: null, week_of_year: null, iso_yearweek: null },
  ],
);
weekDates.close();

const dayDates = new MyLiteDB();
dayDates.query('CREATE TABLE day_rows (d DATE, dt DATETIME)');
dayDates.query("INSERT INTO day_rows VALUES ('2000-02-29','2000-02-29 23:59:59'), ('2024-02-29','2024-02-29 00:00:00'), (NULL,NULL)");
assert.deepEqual(
  dayDates.query(
    'SELECT d, TO_DAYS(d) AS days, FROM_DAYS(TO_DAYS(d)) AS roundtrip, TO_SECONDS(dt) AS seconds FROM day_rows ORDER BY d IS NULL, d',
  ).rows,
  [
    { d: '2000-02-29', days: 730544, roundtrip: '2000-02-29', seconds: 63119087999 },
    { d: '2024-02-29', days: 739310, roundtrip: '2024-02-29', seconds: 63876384000 },
    { d: null, days: null, roundtrip: null, seconds: null },
  ],
);
assert.deepEqual(dayDates.query('SELECT FROM_DAYS(?) AS roundtrip', [366]).rows, [
  { roundtrip: '0001-01-01' },
]);
dayDates.close();

const periodDates = new MyLiteDB();
periodDates.query('CREATE TABLE periods (p INT, q INT, offset_n INT)');
periodDates.query('INSERT INTO periods VALUES (202312,202401,1),(6912,7001,-1),(NULL,202312,0)');
assert.deepEqual(
  periodDates.query(
    'SELECT PERIOD_ADD(p, offset_n) AS added, PERIOD_DIFF(q, p) AS difference FROM periods ORDER BY p IS NULL, p',
  ).rows,
  [
    { added: 206911, difference: -1199 },
    { added: 202401, difference: 1 },
    { added: null, difference: null },
  ],
);
assert.deepEqual(
  periodDates.query('SELECT PERIOD_ADD(?, ?) AS added', [7001, -1]).rows,
  [{ added: 196912 }],
);
periodDates.close();

const timeValues = new MyLiteDB();
timeValues.query('CREATE TABLE time_rows (h INT, m INT, s DECIMAL(8,3), total DECIMAL(10,3))');
timeValues.query('INSERT INTO time_rows VALUES (-25,59,59.123,-93599.123),(1,2,3.000,3723.000),(NULL,0,0,NULL)');
assert.deepEqual(
  timeValues.query(
    'SELECT MAKETIME(h,m,s) AS made, SEC_TO_TIME(total) AS seconds_time, TIME_TO_SEC(MAKETIME(h,m,s)) AS seconds FROM time_rows ORDER BY h IS NULL, h',
  ).rows,
  [
    { made: '-25:59:59.123', seconds_time: '-25:59:59.123', seconds: -93599 },
    { made: '01:02:03.000', seconds_time: '01:02:03.000', seconds: 3723 },
    { made: null, seconds_time: null, seconds: null },
  ],
);
assert.deepEqual(
  timeValues.query('SELECT MAKETIME(?,?,?) AS made', [1, 2, 3]).rows,
  [{ made: '01:02:03' }],
);
assert.deepEqual(
  timeValues.query('SELECT SEC_TO_TIME(?) AS converted', [-123.1]).rows,
  [{ converted: '-00:02:03.1' }],
);
timeValues.close();

const timeMath = new MyLiteDB();
timeMath.query('CREATE TABLE time_math (id INT, value_text VARCHAR(32), delta_text VARCHAR(32))');
timeMath.query("INSERT INTO time_math VALUES (1,'1 02:03:04','00:00:02'),(2,'-12:34:56','1 00:00:00'),(3,NULL,'00:00:01')");
assert.deepEqual(
  timeMath.query(
    "SELECT TIMEDIFF(value_text, '00:00:01') AS difference, ADDTIME(value_text, delta_text) AS added, SUBTIME(value_text, delta_text) AS subtracted FROM time_math ORDER BY id",
  ).rows,
  [
    { difference: '26:03:03.000000', added: '26:03:06', subtracted: '26:03:02' },
    { difference: '-12:34:57.000000', added: '11:25:04', subtracted: '-36:34:56' },
    { difference: null, added: null, subtracted: null },
  ],
);
timeMath.close();

const formatDates = new MyLiteDB();
formatDates.query('CREATE TABLE format_rows (t TIME(3), d DATE)');
formatDates.query("INSERT INTO format_rows VALUES ('-25:03:04.567','2024-02-29'),(NULL,NULL)");
assert.deepEqual(
  formatDates.query(
    'SELECT TIME_FORMAT(t, ?) AS formatted_time, DATE_FORMAT(d, ?) AS formatted_date FROM format_rows ORDER BY t IS NULL',
    ['%H:%i:%s', '%q|%%|%'],
  ).rows,
  [
    { formatted_time: '-25:03:04', formatted_date: 'q|%|%' },
    { formatted_time: null, formatted_date: null },
  ],
);
formatDates.close();

const setFunctions = new MyLiteDB();
assert.deepEqual(
  setFunctions.query(
    "SELECT ELT(2,'first','second','third') AS chosen, ELT(NULL,'first') AS null_choice, ELT(4,'first','second') AS missing_choice, MAKE_SET(5,'a',NULL,'c') AS made, EXPORT_SET(5,'Y','N',':',4) AS exported",
  ).rows,
  [{ chosen: 'second', null_choice: null, missing_choice: null, made: 'a,c', exported: 'Y:N:Y:N' }],
);
setFunctions.close();

const bitwise = new MyLiteDB();
assert.deepEqual(
  bitwise.query(
    "SELECT 6 & 3 AS band, 6 | 3 AS bor, 6 ^ 3 AS bxor, ~6 AS bnot, 3 << 2 AS left_shift, 24 >> 2 AS right_shift, NULL & 1 AS null_bits, MAKE_SET((6 & 2) | (1 << 2),'low','two','four') AS selected, 1 + 2 << 2 AS precedence",
  ).rows,
  [{ band: '2', bor: '7', bxor: '5', bnot: '18446744073709551609', left_shift: '12', right_shift: '6', null_bits: null, selected: 'two,four', precedence: '12' }],
);
bitwise.close();

const binaryBits = new MyLiteDB();
assert.deepEqual(
  binaryBits.query(
    "SELECT HEX(UNHEX('010203') << 8) AS left_bytes, HEX(UNHEX('010203') >> 8) AS right_bytes, HEX(~UNHEX('00FF')) AS complemented, HEX((UNHEX('0F00') ^ UNHEX('00F0')) & UNHEX('0FFF')) AS masked_xor, HEX(UNHEX('0102') << 32) AS beyond_width, BIT_COUNT(UNHEX('FFFFFFFFFFFFFFFFFF')) AS many_bits",
  ).rows,
  [{ left_bytes: '020300', right_bytes: '000102', complemented: 'FF00', masked_xor: '0FF0', beyond_width: '0000', many_bits: 72 }],
);
// Independently check cross-byte carries and truncation at every shift
// distance, including positions above 64 bits.
for (const bytes of [1, 2, 3, 7, 8, 9, 16, 32]) {
  const width = BigInt(8 * bytes);
  const mask = (1n << width) - 1n;
  const hex = Array.from({length: bytes}, (_, i) =>
    ((i * 137 + bytes * 31 + 59) & 255).toString(16).padStart(2, '0')).join('');
  const input = BigInt('0x' + hex);
  const format = value => value.toString(16).padStart(bytes * 2, '0').toUpperCase();
  for (let k = 0n; k <= width + 1n; k++) {
    const [row] = binaryBits.query(
      `SELECT HEX(UNHEX('${hex}') << ${k}) AS l, HEX(UNHEX('${hex}') >> ${k}) AS r`,
    ).rows;
    assert.deepEqual(row, { l: format((input << k) & mask), r: format(input >> k) });
  }
}
binaryBits.close();

const binaryLiterals = new MyLiteDB();
assert.deepEqual(
  binaryLiterals.query(
    "SELECT HEX(~_binary X'00FF') AS complemented, HEX(_binary 'AB' & _binary 'CD') AS bytes_and, HEX(b'101') AS bits_hex, BIT_COUNT(b'101') AS bits_set, HEX(_binary b'101' << 1) AS bits_shifted",
  ).rows,
  [{ complemented: 'FF00', bytes_and: '4140', bits_hex: '05', bits_set: 2, bits_shifted: '0A' }],
);
binaryLiterals.close();

const charsetLiterals = new MyLiteDB();
assert.deepEqual(
  charsetLiterals.query(
    "SELECT _utf8mb4 X'C3A9' AS utf8_value, _latin1 X'E9' AS latin_value, HEX(_utf8mb4 X'C3A9') AS utf8_hex, HEX(_latin1 X'E9') AS latin_hex, LENGTH(_utf8mb4 X'C3A9') AS utf8_bytes, CHAR_LENGTH(_utf8mb4 X'C3A9') AS utf8_chars, CHARSET(_ascii 'a') AS charset_name, COLLATION(_ascii 'a') AS collation_name",
  ).rows,
  [{ utf8_value: 'é', latin_value: 'é', utf8_hex: 'C3A9', latin_hex: 'E9', utf8_bytes: 2, utf8_chars: 1, charset_name: 'ascii', collation_name: 'ascii_general_ci' }],
);
charsetLiterals.close();

const charsetConvert = new MyLiteDB();
charsetConvert.query('CREATE TABLE charset_bytes (b VARBINARY(8))');
charsetConvert.query("INSERT INTO charset_bytes VALUES (X'C3A9')");
assert.deepEqual(
  charsetConvert.query(
    "SELECT HEX(CONVERT(? USING latin1)) AS latin_hex, HEX(CONVERT(CONVERT(? USING latin1) USING utf8mb4)) AS roundtrip_hex FROM charset_bytes",
    ['é', 'é'],
  ).rows,
  [{ latin_hex: 'E9', roundtrip_hex: 'C3A9' }],
);
assert.deepEqual(
  charsetConvert.query(
    'SELECT CONVERT(b USING utf8mb4) AS converted, HEX(CONVERT(b USING utf8mb4)) AS converted_hex FROM charset_bytes',
  ).rows,
  [{ converted: 'é', converted_hex: 'C3A9' }],
);
charsetConvert.close();

const uuidNetwork = new MyLiteDB();
uuidNetwork.query('CREATE TABLE uuid_values (u BINARY(16))');
uuidNetwork.query("INSERT INTO uuid_values VALUES (UUID_TO_BIN('6ccd780c-baba-1026-9564-5b8c656024db'))");
uuidNetwork.query('CREATE TABLE ip_values (ip VARBINARY(16))');
uuidNetwork.query("INSERT INTO ip_values VALUES (INET6_ATON('2001:db8::1')),(NULL)");
assert.deepEqual(
  uuidNetwork.query(
    "SELECT BIN_TO_UUID(u) AS uuid, BIN_TO_UUID(UUID_TO_BIN('6ccd780c-baba-1026-9564-5b8c656024db',1),1) AS swapped, IS_UUID(BIN_TO_UUID(u)) AS valid FROM uuid_values",
  ).rows,
  [{ uuid: '6ccd780c-baba-1026-9564-5b8c656024db', swapped: '6ccd780c-baba-1026-9564-5b8c656024db', valid: 1 }],
);
assert.deepEqual(
  uuidNetwork.query(
    'SELECT INET6_NTOA(ip) AS address, HEX(ip) AS bytes FROM ip_values ORDER BY ip IS NULL',
  ).rows,
  [
    { address: '2001:db8::1', bytes: '20010DB8000000000000000000000001' },
    { address: null, bytes: null },
  ],
);
uuidNetwork.close();

const uuidGenerated = new MyLiteDB();
uuidGenerated.query('CREATE TABLE uuid_rows (id INT)');
uuidGenerated.query('INSERT INTO uuid_rows VALUES (1),(2),(3)');
const generatedRows = uuidGenerated.query(
  'SELECT UUID() AS u, BIN_TO_UUID(UUID_TO_BIN(UUID())) AS roundtrip FROM uuid_rows ORDER BY id',
).rows;
assert.equal(generatedRows.length, 3);
for (const row of generatedRows) {
  assert.match(row.u, /^[0-9a-f]{8}-[0-9a-f]{4}-1[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i);
  assert.match(row.roundtrip, /^[0-9a-f]{8}-[0-9a-f]{4}-1[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i);
}
assert.equal(new Set(generatedRows.map(row => row.u)).size, 3);
const perCall = uuidGenerated.query('SELECT UUID() AS a, UUID() AS b').rows[0];
assert.notEqual(perCall.a, perCall.b);
const uuidFork = uuidGenerated.fork();
const forked = uuidFork.query('SELECT UUID() AS u').rows[0].u;
assert.match(forked, /^[0-9a-f]{8}-[0-9a-f]{4}-1[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i);
assert.notEqual(forked, perCall.a);
uuidFork.close();
uuidGenerated.close();

const uuidDefault = new MyLiteDB();
uuidDefault.query('CREATE TABLE uuid_default_rows (id INT PRIMARY KEY, u CHAR(36) DEFAULT (UUID()))');
uuidDefault.query('INSERT INTO uuid_default_rows (id) VALUES (1)');
const originalIds = uuidDefault.query("SELECT id,u FROM uuid_default_rows").rows;
const uuidDefaultFork = uuidDefault.fork();
uuidDefaultFork.query('INSERT INTO uuid_default_rows (id) VALUES (2)');
const defaultRows = uuidDefaultFork.query('SELECT id,u FROM uuid_default_rows ORDER BY id').rows;
assert.equal(defaultRows.length, 2);
assert.deepEqual(defaultRows.slice(0, 1), originalIds);
assert.deepEqual(uuidDefault.query("SELECT id,u FROM uuid_default_rows").rows, originalIds);
for (const row of defaultRows) {
  assert.match(row.u, /^[0-9a-f]{8}-[0-9a-f]{4}-1[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i);
}
assert.notEqual(defaultRows[0].u, defaultRows[1].u);
uuidDefaultFork.close();
uuidDefault.close();

const repeatLimits = new MyLiteDB();
const repeated = repeatLimits.query("SELECT REPEAT('é',33554433) AS too_large_repeat, SPACE(67108865) AS too_large_space, REPEAT('x',-1) AS negative_repeat, REPEAT('',100) AS empty_repeat, HEX(REPEAT(X'FF00',2)) AS binary_repeat").rows[0];
assert.equal(repeated.too_large_repeat, null);
assert.equal(repeated.too_large_space, null);
assert.equal(repeated.negative_repeat, '');
assert.equal(repeated.empty_repeat, '');
assert.equal(repeated.binary_repeat, 'FF00FF00');
repeatLimits.close();

const binaryPadding = new MyLiteDB();
const padded = binaryPadding.query(`SELECT
  HEX(LPAD(X'FF00',4,X'ABCD')) AS left_fill,
  HEX(RPAD(X'FF00',4,X'ABCD')) AS right_fill,
  HEX(LPAD(X'FF00',1,X'ABCD')) AS left_truncate,
  HEX(RPAD(X'FF00',1,X'ABCD')) AS right_truncate,
  HEX(LPAD(X'FF00',4,X'')) AS empty_fill,
  HEX(RPAD(X'FF00',-1,X'ABCD')) AS negative_count,
  HEX(LPAD(X'FF00',NULL,X'ABCD')) AS null_count,
  HEX(RPAD(X'FF00',0,X'ABCD')) AS zero_count`).rows[0];
assert.equal(padded.left_fill, 'ABCDFF00');
assert.equal(padded.right_fill, 'FF00ABCD');
assert.equal(padded.left_truncate, 'FF');
assert.equal(padded.right_truncate, 'FF');
assert.equal(padded.empty_fill, null);
assert.equal(padded.negative_count, null);
assert.equal(padded.null_count, null);
assert.equal(padded.zero_count, '');
assert.equal(binaryPadding.query("SELECT LPAD('é',3,X'41') AS v").rows[0].v, "AAé");
assert.throws(() => binaryPadding.query("SELECT RPAD('é',4,X'FF')"), /Cannot convert string/);
binaryPadding.close();

const fractionalCounts = new MyLiteDB();
const fractional = fractionalCounts.query("SELECT CHAR_LENGTH(SPACE(5/2)) AS space_length, CHAR_LENGTH(REPEAT('ab',2.6)) AS repeat_length, LPAD('x',5/2,'y') AS left_pad, HEX(RPAD(X'FF',2.6,X'00')) AS binary_right_pad").rows[0];
assert.equal(fractional.space_length, 3);
assert.equal(fractional.repeat_length, 6);
assert.equal(fractional.left_pad, 'yyx');
assert.equal(fractional.binary_right_pad, 'FF0000');
assert.deepEqual(
  fractionalCounts.query("SELECT CHAR_LENGTH(SPACE(2.5)) AS exact_len, CHAR_LENGTH(SPACE(2.5e0)) AS approx_len, CHAR_LENGTH(SPACE(3.5e0)) AS odd_len").rows,
  [{ exact_len: 3, approx_len: 2, odd_len: 4 }],
);
fractionalCounts.close();

const stringCounts = new MyLiteDB();
const stringCountRows = stringCounts.query("SELECT SPACE('abc') AS no_spaces, REPEAT('x','2xx') AS repeated_prefix, LPAD('x','2e1','y') AS scientific_count, RPAD('x','-1x','y') AS negative_count, SPACE('  +3  ') AS signed_spaces").rows[0];
assert.equal(stringCountRows.no_spaces, '');
assert.equal(stringCountRows.repeated_prefix, 'xx');
assert.equal(stringCountRows.scientific_count, 'yx');
assert.equal(stringCountRows.negative_count, null);
assert.equal(stringCountRows.signed_spaces, '   ');
stringCounts.query("SELECT REPEAT('z','2x') AS v LIMIT 0");
assert.deepEqual(stringCounts.query("SHOW WARNINGS").rows, [
  { Level: "Warning", Code: 1292, Message: "Truncated incorrect INTEGER value: '2x'" },
]);
stringCounts.close();

const expressionLabels = new MyLiteDB();
const expressionResult = expressionLabels.query("SELECT REPEAT('x',2), 1 + 2, REPEAT /* inline note */ ('a',2), 1 + 2 AS explicit_total, LOWER(CONCAT('A','B'))");
assert.deepEqual(expressionResult.rows, [{"REPEAT('x',2)":"xx", "1 + 2":3, "REPEAT /* inline note */ ('a',2)":"aa", explicit_total:3, "LOWER(CONCAT('A','B'))":"ab"}]);
assert.deepEqual(expressionLabels.query("SELECT 1+2, 1 + 2").rows, [{"1+2":3, "1 + 2":3}]);
const preparedLabels = expressionLabels.query("SELECT REPEAT('z', ?), ? + 1 AS incremented", [2, 4]);
assert.deepEqual(preparedLabels.rows, [{ "REPEAT('z', ?)": "zz", incremented: 5 }]);
expressionLabels.close();

const wildcardLabels = new MyLiteDB();
wildcardLabels.query("CREATE TABLE label_fixture (id INT, value INT)");
wildcardLabels.query("INSERT INTO label_fixture VALUES (1,2)");
const bareWildcard = wildcardLabels.query("SELECT *, 3+4 FROM label_fixture");
assert.deepEqual(bareWildcard.rows, [{id:1, value:2, "3+4":7}]);
const qualifiedWildcard = wildcardLabels.query("SELECT 1+2, a.*, 3+4 FROM label_fixture AS a");
assert.deepEqual(qualifiedWildcard.rows, [{"1+2":3, id:1, value:2, "3+4":7}]);
const outerCte = wildcardLabels.query("WITH c AS (SELECT 1 AS n) SELECT n+1 FROM c");
assert.deepEqual(outerCte.rows, [{"n+1":2}]);
const unionLabel = wildcardLabels.query("SELECT 1+2 UNION ALL SELECT 4+5");
assert.deepEqual(unionLabel.rows, [{"1+2":3}, {"1+2":9}]);
wildcardLabels.close();

const derivedLabels = new MyLiteDB();
assert.deepEqual(derivedLabels.query("SELECT * FROM (SELECT 1+2) AS d").rows, [{ "1+2": 3 }]);
assert.deepEqual(derivedLabels.query("SELECT d.`1+2` AS value FROM (SELECT 1+2) AS d").rows, [{ value: 3 }]);
assert.deepEqual(derivedLabels.query("SELECT * FROM (SELECT 1+2, 1 + 2) AS d").rows, [{ "1+2": 3, "1 + 2": 3 }]);
assert.deepEqual(derivedLabels.query("WITH c AS (SELECT 1+2) SELECT * FROM c").rows, [{ "1+2": 3 }]);
assert.deepEqual(derivedLabels.query("SELECT d.total FROM (SELECT 1+2 AS total) AS d").rows, [{ total: 3 }]);
derivedLabels.close();

const unionCoercions = new MyLiteDB();
assert.deepEqual(unionCoercions.query("SELECT 1 AS v UNION ALL SELECT '1'").rows, [{ v: '1' }, { v: '1' }]);
assert.deepEqual(unionCoercions.query("SELECT 1 AS v UNION SELECT '1'").rows, [{ v: '1' }]);
assert.deepEqual(unionCoercions.query("SELECT 1 AS v UNION SELECT 1.00").rows, [{ v: '1.00' }]);
assert.deepEqual(unionCoercions.query("SELECT 1 AS v UNION ALL SELECT 2.50").rows, [{ v: '1.00' }, { v: '2.50' }]);
assert.deepEqual(unionCoercions.query("SELECT '2' AS s UNION ALL SELECT 10 ORDER BY s").rows, [{ s: '10' }, { s: '2' }]);
assert.deepEqual(unionCoercions.query("SELECT 'x' AS v UNION ALL SELECT NULL").rows, [{ v: 'x' }, { v: null }]);
unionCoercions.close();

const unionColumnTypes = new MyLiteDB();
unionColumnTypes.query("CREATE TABLE u (i INT, d DECIMAL(10,2), v VARCHAR(8))");
unionColumnTypes.query("INSERT INTO u VALUES (1,2.50,'text'),(3,4.00,NULL)");
assert.deepEqual(unionColumnTypes.query("SELECT i AS v FROM u UNION ALL SELECT d FROM u").rows, [{ v: '1.00' }, { v: '3.00' }, { v: '2.50' }, { v: '4.00' }]);
assert.deepEqual(unionColumnTypes.query("SELECT i AS v FROM u UNION ALL SELECT d FROM u WHERE 1=0").rows, [{ v: '1.00' }, { v: '3.00' }]);
assert.deepEqual(unionColumnTypes.query("SELECT i AS v FROM u WHERE 1=0 UNION ALL SELECT d FROM u").rows, [{ v: '2.50' }, { v: '4.00' }]);
assert.deepEqual(unionColumnTypes.query("SELECT i AS v FROM u UNION ALL SELECT v FROM u").rows, [{ v: '1' }, { v: '3' }, { v: 'text' }, { v: null }]);
unionColumnTypes.close();

const blobConcat = new MyLiteDB();
blobConcat.query("CREATE TABLE blob_parts (id INT, payload BLOB)");
blobConcat.query("INSERT INTO blob_parts VALUES(1,X'FF00'),(2,NULL)");
assert.deepEqual(
  blobConcat.query("SELECT HEX(CONCAT(payload,'!')) AS encoded FROM blob_parts ORDER BY id").rows,
  [{encoded: "FF0021"}, {encoded: null}],
);
blobConcat.close();
