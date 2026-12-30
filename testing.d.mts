import type { ServerOptions, MyLiteDBServer } from "mylitedb/server";
import type { ClusterOptions, MyLiteDBCluster } from "mylitedb/cluster";
export interface CharsetOptions {
  /** Spelling used for the three-byte UTF-8 charset in validation keys. Defaults to utf8mb3. */
  utf8Alias?: "utf8" | "utf8mb3";
}
export function normalizeCharset(name: string, options?: CharsetOptions): string;
export function normalizeCharset(name: string | null, options?: CharsetOptions): string | null;
/** Check for a live reciprocal replication link on a read-only server. */
export function isReadOnlyCoPrimary(server: MyLiteDBServer): Promise<boolean>;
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
