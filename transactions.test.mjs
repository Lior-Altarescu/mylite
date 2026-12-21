import assert from 'node:assert/strict';
import { MyLiteDB } from './index.mjs';

const db = new MyLiteDB();
const query = sql => db.query(sql);
const read = 'SELECT * FROM ledger ORDER BY id';
const ref = process.argv.includes('--compare') ? await (await import('mysql-wasm')).MySQL.create() : null;
const ddl = 'CREATE TABLE ledger (id INT AUTO_INCREMENT PRIMARY KEY, amount INT UNIQUE)';
const script = [
  ddl, 'INSERT INTO ledger (amount) VALUES (10)', 'START TRANSACTION',
  'UPDATE ledger SET amount = 15 WHERE id = 1', 'SAVEPOINT a',
  'INSERT INTO ledger (amount) VALUES (20)', 'SAVEPOINT b',
  'DELETE FROM ledger WHERE amount = 15', read, 'ROLLBACK TO SAVEPOINT b', read,
  'ROLLBACK TO a', read, 'INSERT INTO ledger (amount) VALUES (30)',
  'RELEASE SAVEPOINT a', 'COMMIT', read, 'BEGIN', 'DELETE FROM ledger', 'ROLLBACK', read,
  'BEGIN', 'SAVEPOINT original', 'UPDATE ledger SET amount = 25 WHERE id = 1',
  'SAVEPOINT original', 'DELETE FROM ledger', 'ROLLBACK TO original', read,
  'ROLLBACK TO original', 'ROLLBACK', read
];
try {
  const snapshots = [];
  for (const sql of script) {
    const actual = query(sql);
    if (ref) {
      const expected = await ref.query(sql);
      for (const key of Object.keys(actual)) assert.deepEqual(actual[key],expected[key],sql);
    }
    if (sql === read) snapshots.push(actual.rows.map(r=>[r.id,r.amount]));
  }
  const committed = [[1,15],[3,30]];
  assert.deepEqual(snapshots,[
    [[2,20]], [[1,15],[2,20]], [[1,15]], committed, committed, [[1,25],[3,30]], committed
  ]);
  query('BEGIN');
  query('SAVEPOINT early');
  query('UPDATE ledger SET amount = 50 WHERE amount = 15');
  query('SAVEPOINT late');
  assert.throws(()=>query('UPDATE ledger SET amount = 30 WHERE id = 1'));
  assert.throws(()=>db.query('COMMIT',[1]));
  const fork=db.fork();
  query('ROLLBACK TO EARLY');
  assert.throws(()=>query('ROLLBACK TO late'));
  assert.throws(()=>query('ROLLBACK TO missing'));
  assert.deepEqual(query('SELECT id FROM ledger WHERE amount = 15').rows,[{id:1}]);
  query('RELEASE SAVEPOINT early');
  assert.throws(()=>query('ROLLBACK TO early'));
  query('COMMIT');
  assert.throws(()=>fork.query('ROLLBACK TO early'));
  fork.query('ROLLBACK');
  assert.deepEqual(fork.query('SELECT id FROM ledger WHERE amount = 50').rows,[{id:1}]);
  fork.close();
  query('BEGIN');
  query('DELETE FROM ledger');
  assert.throws(()=>query(ddl));
  query('ROLLBACK');
  assert.deepEqual(query(read).rows,[]);
  query('BEGIN');
  query('INSERT INTO ledger (amount) VALUES (1)');
  query('COMMIT AND CHAIN');
  query('DELETE FROM ledger');
  query('ROLLBACK');
  assert.equal(query(read).rows.length,1);
  console.log(script.length,ref?'transaction statements matched mysql-wasm':'transaction statements passed');
} finally {
  db.close();
  await ref?.close();
}
