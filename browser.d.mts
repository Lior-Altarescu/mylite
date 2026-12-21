import type { MyLite } from "./index.mjs";
import type init from "./web/mylite.js";
export type {
  Version,
  Parameter,
  JsonValue,
  Row,
  RowMode,
  Result,
  SqlError,
  PreparedStatement,
} from "./index.mjs";
export declare function initMyLite(
  options?: Parameters<typeof init>[0],
): Promise<typeof MyLite>;
