import { MyLite } from './index.mjs';
import { scenario } from './scenario.mjs';
const { original, branch } = scenario(MyLite);
console.log('Original');
console.table(original);
console.log('Branch after UPDATE and DELETE');
console.table(branch);
