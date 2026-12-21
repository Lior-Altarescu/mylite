import { MyLiteDB } from './index.mjs';
import { scenario } from './scenario.mjs';
const { original, branch } = scenario(MyLiteDB);
console.log('Original');
console.table(original);
console.log('Branch after UPDATE and DELETE');
console.table(branch);
