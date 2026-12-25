import type { MyLiteDBServer, ServerOptions, NodeIdentity } from "mylitedb/server";
export interface ClusterOptions extends ServerOptions {
  /** Existing private directory for per-node snapshots and cluster topology. */
  clusterDir?: string;
  nodes?: readonly NodeIdentity[];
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
