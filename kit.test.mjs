import assert from 'node:assert/strict';
import { connect } from './sql-ddl-kit.mjs';
const {sql,close}=await connect();
try {
  const setup='CREATE TEMPORARY TABLE sample (v INT); INSERT INTO sample VALUES (7);';
  const batch=setup+"SELECT v AS x, NULL AS x, '🐘;ok', 9007199254740993 FROM sample; SELECT 8 AS x";
  const expected='7\tNULL\t🐘;ok\t9007199254740993\n8';
  assert.equal(await sql(batch),expected);
  await assert.rejects(sql(setup+'SELECT missing FROM sample'), e=>e.isSqlError && e.stderr.includes('missing'));
  assert.deepEqual(await Promise.all([sql(batch),sql(batch)]),[expected,expected]);
  await sql('CREATE TABLE permanent (n INT); INSERT INTO permanent VALUES (2)');
  await sql('BEGIN; DELETE FROM permanent');
  assert.equal(await sql('SELECT n FROM permanent'),'2');
  const before=await sql('SELECT DATABASE()');
  await sql('USE information_schema');
  assert.equal(await sql('SELECT DATABASE()'),before);
  console.log('Batch formatting, SQL errors and session reset passed');
} finally { await close(); }
