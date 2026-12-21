import init, { Database } from './web/mylite.js';
import { bind } from './bind.mjs';
export async function initMyLite(options) {
  await init(options);
  return bind(Database);
}
