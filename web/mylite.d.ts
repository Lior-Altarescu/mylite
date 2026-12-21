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

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
  readonly memory: WebAssembly.Memory;
  readonly __wbg_database_free: (a: number, b: number) => void;
  readonly database_batch: (a: number, b: number, c: number, d: number, e: number) => void;
  readonly database_for_version: (a: number, b: number, c: number) => void;
  readonly database_fork: (a: number) => number;
  readonly database_new: () => number;
  readonly database_reset: (a: number) => void;
  readonly database_run: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => void;
  readonly database_session: (a: number, b: number) => void;
  readonly database_bound: (a: number, b: number, c: number, d: number, e: number, f: number) => void;
  readonly database_parameter_count: (a: number, b: number, c: number) => void;
  readonly database_prepare: (a: number, b: number, c: number, d: number) => void;
  readonly database_release: (a: number, b: number, c: number) => void;
  readonly __wbindgen_add_to_stack_pointer: (a: number) => number;
  readonly __wbindgen_export_0: (a: number, b: number) => number;
  readonly __wbindgen_export_1: (a: number, b: number, c: number, d: number) => number;
  readonly __wbindgen_export_2: (a: number, b: number, c: number) => void;
}

export type SyncInitInput = BufferSource | WebAssembly.Module;
/**
* Instantiates the given `module`, which can either be bytes or
* a precompiled `WebAssembly.Module`.
*
* @param {{ module: SyncInitInput }} module - Passing `SyncInitInput` directly is deprecated.
*
* @returns {InitOutput}
*/
export function initSync(module: { module: SyncInitInput } | SyncInitInput): InitOutput;

/**
* If `module_or_path` is {RequestInfo} or {URL}, makes a request and
* for everything else, calls `WebAssembly.instantiate` directly.
*
* @param {{ module_or_path: InitInput | Promise<InitInput> }} module_or_path - Passing `InitInput` directly is deprecated.
*
* @returns {Promise<InitOutput>}
*/
export default function __wbg_init (module_or_path?: { module_or_path: InitInput | Promise<InitInput> } | InitInput | Promise<InitInput>): Promise<InitOutput>;
