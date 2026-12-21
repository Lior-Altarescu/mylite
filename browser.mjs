import init, { Database } from './web/mylite.js';
import { bind } from './bind.mjs';
export async function initMyLiteDB(options) {
  await init(options);
  return bind(Database);
}
