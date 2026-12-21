/* tslint:disable */
/* eslint-disable */
export class Database {
  free(): void;
  static for_version(version: string): Database;
  constructor();
  run(sql: string, args: string, arrays: boolean): string;
  fork(): Database;
  batch(sql: string, arrays: boolean): string;
  reset(): void;
  session(): Database;
  parameter_count(id: number): number;
  bound(id: number, params: string, arrays: boolean): string;
  prepare(sql: string): number;
  release(id: number): void;
}
