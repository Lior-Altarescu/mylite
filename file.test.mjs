import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { MyLite } from '@ilikelegoz/mylite';

const script = fileURLToPath(new URL('./examples/run-file.mjs', import.meta.url));
const file = fileURLToPath(new URL('./examples/stock.sql', import.meta.url));
const expected = [{ sku: 'pad', qty: 8 }, { sku: 'pen', qty: 3 }];
for (const args of [[], [file]]) {
  const output = execFileSync(process.execPath, [script, ...args], { encoding: 'utf8' });
  assert.deepEqual(JSON.parse(output), expected);
}
const db = new MyLite();
try {
  const results = db.exec(readFileSync(file, 'utf8'));
  assert.equal(results.length, 2);
  assert.equal(results[1].affectedRows, 2);
} finally {
  db.close();
}
console.log('SQL file loading and parameterized updates passed');
