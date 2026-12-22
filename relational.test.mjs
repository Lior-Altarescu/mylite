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
root.query('CREATE INDEX by_team ON people (team_id)');
const child = root.fork();
const before = root.query('SELECT * FROM people');
const batch = root.fork();
assert.equal(batch.query('DELETE FROM people LIMIT 2').affectedRows, 2);
assert.equal(batch.query('SELECT * FROM people').rows.length, before.rows.length - 2);
batch.close();
for (const bad of [
  "UPDATE people SET email = 'duplicate' WHERE team_id = 1",
  "UPDATE people SET points = NULL",
  "INSERT INTO people (email) VALUES ('new'),('a')",
  "UPDATE people SET id = 1 WHERE id = 2",
  'DELETE FROM people LIMIT 2 OFFSET 1',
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
