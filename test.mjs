import assert from 'node:assert/strict';
import { MyLiteDB } from './index.mjs';
const db = new MyLiteDB();
const ddl='CREATE TABLE users (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(8) NOT NULL)';
const insert='INSERT INTO users (name) VALUES (?)';
const read='SELECT * FROM users WHERE id = ?';
db.query(ddl);
db.query(insert, ["O'Brien"]);
const a=db.fork(), b=db.fork();
assert.throws(()=>a.query(insert+', (?)',['ok','far too long']));
assert.throws(()=>a.query(insert,['a','b']));
assert.throws(()=>a.query(insert,[]));
assert.throws(()=>a.query(insert,[null]));
assert.equal(a.query('SELECT * FROM users LIMIT 1').rows.length,1);
assert.throws(()=>a.query('DROP TABLE missing'));
for(const [branch,name] of [[a,'Ada'],[b,'Ben'],[db,'Mina']]){
  assert.deepEqual(branch.query(insert,[name]),{affectedRows:1,insertId:2});
}
const nested=a.fork();
a.close();
for(const [branch,name] of [[nested,'Ada'],[b,'Ben'],[db,'Mina']]){
  assert.deepEqual(branch.query(read,[2]).rows,[{id:2,name}]);
  assert.deepEqual(branch.query(read,[3]).rows,[]);
  assert.equal(branch.query('SELECT * FROM users').rows.length,2);
  branch.close();
}
console.log('Isolation, atomic inserts and unsupported SQL checks passed');
if(process.argv.includes('--compare')){
  const {MySQL}=await import('mysql-wasm');
  const ref=await MySQL.create(), local=new MyLiteDB();
  try {
    for(const [sql,args] of [[ddl,[]],[insert,["O'Brien"]],[insert+', (?)',['Ada','李']],[read,[1]],[read,[4]],['SELECT * FROM users',[]]]){
      const actual=local.query(sql,args), expected=await ref.query(sql,args);
      for(const key of Object.keys(actual)) assert.deepEqual(actual[key],expected[key]);
    }
    console.log('Six statements matched mysql-wasm');
  } finally {await ref.close();local.close();}
}
