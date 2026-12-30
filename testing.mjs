import { MyLiteDBServer } from "./tcp.mjs";
import { MyLiteDBCluster } from "./cluster.mjs";
// Compare schema rules with MySQL 8 metadata without changing wire values.
export function normalizeCharset(name, { utf8Alias = "utf8mb3" } = {}) {
  if (name == null) return name;
  const lower = name.toLowerCase();
  if (utf8Alias !== "utf8" && utf8Alias !== "utf8mb3") throw TypeError("Invalid utf8Alias");
  return lower === "utf8" || lower === "utf8mb3" ? utf8Alias : lower;
}

// Compare identities across both directions, even when endpoints use aliases.
export async function isReadOnlyCoPrimary(server) {
  const [local] = await server.query("SELECT @@global.server_id AS sid, @@global.read_only AS ro");
  if (Number(local.ro) !== 1) return false;
  const sources = await server.query("SHOW REPLICA STATUS");
  const replicas = await server.query("SHOW REPLICAS");
  return sources.some(source =>
    source.Replica_IO_Running === "Yes" && source.Source_UUID &&
    replicas.some(peer =>
      peer.Replica_UUID === source.Source_UUID &&
      Number(peer.Source_Id) === Number(local.sid) &&
      Number(peer.Server_Id) === Number(source.Source_Server_Id)));
}

async function using(type, fn, options) {
  const instance = await type.start(options);
  try {
    return await fn(instance);
  } finally {
    await instance.stop();
  }
}
export function withServer(fn, options) {
  return using(MyLiteDBServer, fn, options);
}
export function withCluster(fn, options) {
  return using(MyLiteDBCluster, fn, options);
}

// Small compatibility surface for test suites that consume MySQL container getters.
export class MyLiteDBContainer {
  #options;
  constructor(version = "8.4") {
    this.#options = { version };
  }
  withDatabase(database) {
    this.#options.database = database;
    return this;
  }
  withUsername(user) {
    this.#options.user = user;
    return this;
  }
  withPassword(password) {
    this.#options.password = password;
    return this;
  }
  withInitScript(initFile) {
    this.#options.initFile = initFile;
    return this;
  }
  withInitSql(initSql) {
    this.#options.initSql = initSql;
    return this;
  }
  start(options = {}) {
    return MyLiteDBServer.start({ ...this.#options, ...options });
  }
}
