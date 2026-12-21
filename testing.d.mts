import type { ServerOptions, MyLiteDBServer } from "mylitedb/server";
import type { ClusterOptions, MyLiteDBCluster } from "mylitedb/cluster";
export function withServer<T>(
  fn: (server: MyLiteDBServer) => T | Promise<T>,
  options?: ServerOptions,
): Promise<T>;
export function withCluster<T>(
  fn: (cluster: MyLiteDBCluster) => T | Promise<T>,
  options?: ClusterOptions,
): Promise<T>;

export class MyLiteDBContainer {
  constructor(version?: ServerOptions["version"]);
  withDatabase(database: string): this;
  withUsername(user: string): this;
  withPassword(password: string): this;
  withInitScript(file: string | URL): this;
  withInitSql(sql: string): this;
  start(options?: ServerOptions): Promise<MyLiteDBServer>;
}
