import type { Version } from "./index.mjs";
import type {
  Connection,
  Pool,
  PoolOptions,
  ConnectionOptions,
  ResultSetHeader,
  RowDataPacket,
} from "mysql2/promise";
export interface ServerOptions {
  version?: Version;
  database?: string;
  user?: string;
  password?: string;
  port?: number;
  name?: string;
  settingsFile?: string;
  initSql?: string;
  initFile?: string | URL;
  executable?: string;
}
export class MyLiteDBServer {
  private constructor();
  static start(options?: ServerOptions): Promise<MyLiteDBServer>;
  readonly online: boolean;
  crash(): Promise<void>;
  restart(): Promise<void>;
  partition(): Promise<void>;
  heal(): Promise<void>;
  getHost(): string;
  getContainerName(): string;
  pause(): Promise<void>;
  resume(): Promise<void>;
  getPort(): number;
  getMappedPort(port: number): number;
  getDatabase(): string;
  getUsername(): string;
  getPassword(): string;
  getConnectionUri(): string;
  readonly pid: number;
  readonly port: number;
  readonly connectionOptions: Readonly<{
    host: string;
    port: number;
    database: string;
    user: string;
    password: string;
  }>;
  createPool(options?: PoolOptions): Promise<Pool>;
  connect(options?: ConnectionOptions): Promise<Connection>;
  query<T = RowDataPacket[] | ResultSetHeader>(
    sql: string,
    params?: unknown[],
  ): Promise<T>;
  setReplicationLag(ms: number): Promise<void>;
  startReplication(): Promise<void>;
  stopReplication(): Promise<void>;
  stop(): Promise<void>;
}
