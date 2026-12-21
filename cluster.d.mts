import type { MyLiteDBServer, ServerOptions } from "mylitedb/server";
export interface ClusterOptions extends ServerOptions {
  replicas?: number;
  coPrimary?: boolean;
}
export class MyLiteDBCluster {
  private constructor();
  static start(options?: ClusterOptions): Promise<MyLiteDBCluster>;
  readonly nodes: readonly MyLiteDBServer[];
  readonly primary: MyLiteDBServer;
  readonly replicas: readonly MyLiteDBServer[];
  reseed(replicaIndex: number): Promise<void>;
  promote(replicaIndex: number): Promise<MyLiteDBServer>;
  waitForReplication(options?: { timeout?: number }): Promise<void>;
  stop(): Promise<void>;
}
