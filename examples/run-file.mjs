import { readFile } from 'node:fs/promises';
import { MyLite } from '@ilikelegoz/mylite';

const file = process.argv[2] ?? new URL('./stock.sql', import.meta.url);
const sql = await readFile(file, 'utf8');
const db = new MyLite();
try {
  db.exec(sql);
  db.query('UPDATE stock SET qty = qty - ? WHERE sku = ?', [2, 'pen']);
  const { rows } = db.query('SELECT sku, qty FROM stock ORDER BY sku');
  console.log(JSON.stringify(rows));
} finally {
  db.close();
}
