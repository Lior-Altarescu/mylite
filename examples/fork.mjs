import assert from 'node:assert/strict';
import { MyLiteDB } from 'mylitedb';

const seed = new MyLiteDB({ version: '8.4' });
seed.exec(`
  CREATE TABLE stock (sku VARCHAR(16) PRIMARY KEY, qty INT NOT NULL);
  INSERT INTO stock VALUES ('pen', 5);
`);

const a = seed.fork();
const b = seed.fork();
const pens = db =>
  db.query('SELECT qty FROM stock WHERE sku = ?', ['pen']).rows[0].qty;

try {
  console.log('Before', [pens(seed), pens(a), pens(b)]);
  a.query('UPDATE stock SET qty = qty - 2 WHERE sku = ?', ['pen']);
  const after = [pens(seed), pens(a), pens(b)];
  assert.deepEqual(after, [5, 3, 5]);
  console.log('After ', after);
} finally {
  a.close();
  b.close();
  seed.close();
}
