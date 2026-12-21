import assert from 'node:assert/strict';
import * as node from 'mylitedb';
import * as browser from 'mylitedb/browser';

assert.deepEqual(Object.keys(node), ['MyLiteDB']);
assert.deepEqual(Object.keys(browser), ['initMyLiteDB']);
const db = new node.MyLiteDB();
try {
  for (const child of [db.session(), db.fork()]) {
    assert.ok(child instanceof node.MyLiteDB);
    child.close();
  }
} finally {
  db.close();
}
