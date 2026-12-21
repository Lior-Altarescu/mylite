export type Version = "8.4" | "9.7" | "26.7" | "26.10";
export type Parameter = string | number | boolean | null;
export type JsonValue =
  Parameter | JsonValue[] | { [field: string]: JsonValue };
export type Row = Record<string, JsonValue>;
export type RowMode = "object" | "array";
export interface Result<M extends RowMode = "object"> {
  rows?: (M extends "array" ? JsonValue[] : Row)[];
  affectedRows?: number;
  changedRows?: number;
  insertId?: number | string;
}
export interface SqlError extends Error {
  isSqlError: true;
  errno?: number;
  sqlState?: string;
}
export interface PreparedStatement {
  readonly parameterCount: number;
  execute<M extends RowMode = "object">(
    args?: readonly Parameter[],
    options?: { rowMode?: M },
  ): Result<M>;
  close(): void;
}
export declare class MyLiteDB {
  constructor(options?: { version?: Version });
  session(): MyLiteDB;
  fork(): MyLiteDB;
  prepare(sql: string): PreparedStatement;
  query<M extends RowMode = "object">(
    sql: string,
    args?: readonly Parameter[],
    options?: { rowMode?: M },
  ): Result<M>;
  exec<M extends RowMode = "object">(
    sql: string,
    options?: { rowMode?: M },
  ): Result<M>[];
  reset(): void;
  close(): void;
}
