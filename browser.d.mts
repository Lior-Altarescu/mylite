import type { MyLiteDB } from "./index.mjs";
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
export declare function initMyLiteDB(
  options?: Parameters<typeof init>[0],
): Promise<typeof MyLiteDB>;
