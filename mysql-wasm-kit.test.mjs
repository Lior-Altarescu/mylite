import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { readFile } from 'node:fs/promises';
import { MySQL } from 'mysql-wasm';
import { openKitMySQL } from './mysql-wasm-kit.mjs';

const root = resolve(process.argv[2] ?? '.');
const { introspectSchema } = await import(pathToFileURL(resolve(root,'packages/diff/dist/index.js')));
const fixture = await readFile(resolve(root, 'packages/core/test/mysql.sql'),'utf8');
const kit = await openKitMySQL(MySQL);
try {
  await assert.rejects(kit.query('SELECT 1; SELECT 2'), err => err.errno === 1064);
  assert.equal((await kit.exec(fixture)).length, 6);
  await kit.exec('CREATE TABLE test_items (id INT PRIMARY KEY); ALTER TABLE test_items ADD label VARCHAR(80)');
  const captured = await introspectSchema(kit.query,kit.target,kit.schema);
  assert.match(captured.sql,/test_items/);
  assert.match(captured.sql,/label/);
  console.log('MySQL', kit.target.version, 'DDL fixture and catalog introspection passed');
} finally {
  await kit.close();
}
