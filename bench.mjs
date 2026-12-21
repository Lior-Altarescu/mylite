import { MyLiteDB } from './index.mjs';
const db = new MyLiteDB();
db.query('CREATE TABLE users (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(80) NOT NULL)');
const insert='INSERT INTO users (name) VALUES (?)';
let count=0;
for(const size of [0,1000,100000]){
  while(count<size){
    db.query('INSERT INTO users (name) VALUES '+Array(1000).fill("('seed')").join(','));
    count+=1000;
  }
  const forks=[],writes=[];
  for(let round=0;round<11;round++){
    const children=[];
    const start=performance.now();
    for(let i=0;i<500;i++) children.push(db.fork());
    const mid=performance.now();
    for(const child of children) child.query(insert,['child']);
    const end=performance.now();
    for(const child of children) child.close();
    forks.push((mid-start)*2);
    writes.push((end-mid)*2);
  }
  const median=arr=>arr.sort((a,b)=>a-b)[5].toFixed(3);
  console.log(size,'rows, median batch averages in µs: fork',median(forks),'first insert',median(writes));
}
db.close();
