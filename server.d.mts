import type { Version } from "./index.mjs";
import type {
  Connection,
  Pool,
  PoolOptions,
  ConnectionOptions,
  ResultSetHeader,
  RowDataPacket,
} from "mysql2/promise";
export interface NodeIdentity {
  /** Positive 32-bit replication ID. Defaults to the node's position in the host, starting at one. */
  serverId?: number;
  alias?: string;
  /** Logical SQL and replication port for an alias. Defaults to 3306. Use connectionOptions.port for TCP. */
  advertisedPort?: number;
}
export interface ServerOptions extends NodeIdentity {
  version?: Version;
  database?: string;
  user?: string;
  password?: string;
  port?: number;
  /** TLS is required by default when configured. serverCa verifies the server, ca verifies clients. */
  tls?: { cert: string; key: string; ca?: string; serverCa?: string; required?: boolean };
  /** Capture supported committed row images for live and finite COM_BINLOG_DUMP reads. */
  binlog?: boolean;
  /** Include synthetic users, password verifiers, roles and grants in the log. Requires binlog. */
  binlogAccounts?: boolean;
  /** Keep the most recent 1024 SQL commands per server in mysql.general_log. Defaults to false. */
  generalLog?: boolean;
  /** Include SQL text in the general log. Sensitive literals may be visible. Defaults to false. */
  logQueryText?: boolean;
  /** Reject expired logins from clients without password reset support. Defaults to true. */
  disconnectOnExpiredPassword?: boolean;
  /** Allow legacy mysql clients on the startup account and explicit mysql_native_password accounts in 8.4 tests. Defaults to false. */
  mysqlNativePassword?: boolean;
  /** Existing private directory for SET PERSIST records only. Standalone servers only. */
  persistedGlobalsDir?: string;
  /** Existing private directory for standalone snapshots, including accounts and import checkpoints. Initialization SQL runs on first creation. */
  dataDir?: string;
  initSql?: string;
  initFile?: string | URL;
  executable?: string;
}
export interface BinlogPullOptions {
  /** Allow supported additive migrations in this database. Limits each pull to one source transaction. */
  ddlSchema?: string;
  /** Save the cursor on this node, durably with dataDir. A stored cursor takes precedence over the starting position. */
  checkpoint?: string;
  /** Commit one transaction under its original GTID, including any tag. Requires a named checkpoint. */
  preserveGtid?: boolean;
}
export interface BinlogFollowOptions extends BinlogPullOptions {
  intervalMs?: number;
  /** Extra attempts per poll on transient source I/O errors, spaced by intervalMs. Defaults to zero. */
  sourceRetries?: number;
  signal?: AbortSignal;
}
export interface BinlogCursor {
  file: string;
  position?: number;
  uuid?: string;
}
export interface GtidCursor {
  gtidSet: string;
  uuid?: string;
}
export interface BinlogBatch<
  C extends BinlogCursor | GtidCursor = BinlogCursor,
> {
  transactions: number;
  changes: number;
  cursor: Required<C>;
}
export class MyLiteDBServer {
  private constructor();
  static start(options?: ServerOptions): Promise<MyLiteDBServer>;
  readonly alias?: string;
  readonly advertisedPort: number;
  readonly online: boolean;
  getBinlogCheckpoint(
    channel: string,
  ): Promise<Required<BinlogCursor> | Required<GtidCursor> | null>;
  pullBinlog(
    source: Connection,
    cursor: GtidCursor,
    options?: BinlogPullOptions,
  ): Promise<BinlogBatch<GtidCursor>>;
  pullBinlog(
    source: Connection,
    cursor: BinlogCursor,
    options?: BinlogPullOptions,
  ): Promise<BinlogBatch>;
  followBinlog(
    connect: () => Promise<Connection>,
    cursor: GtidCursor,
    options?: BinlogFollowOptions,
  ): AsyncGenerator<BinlogBatch<GtidCursor>>;
  followBinlog(
    connect: () => Promise<Connection>,
    cursor: BinlogCursor,
    options?: BinlogFollowOptions,
  ): AsyncGenerator<BinlogBatch>;
  applyBinlog(
    bytes: Uint8Array,
  ): Promise<{ transactions: number; changes: number }>;
  crash(): Promise<void>;
  restart(): Promise<void>;
  partition(): Promise<void>;
  heal(): Promise<void>;
  getHost(): string;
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
    ssl?: ConnectionOptions["ssl"];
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
