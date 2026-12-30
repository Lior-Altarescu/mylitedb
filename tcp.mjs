import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { randomBytes } from "node:crypto";
import { fileURLToPath } from "node:url";
import { resolve } from "node:path";
import { readFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { createRequire } from "node:module";

const packageVersion = createRequire(import.meta.url)("./package.json").version;

function executable(path) {
  if (path) return resolve(path);
  const name = process.platform === "win32" ? "mylite-wire.exe" : "mylite-wire";
  const platform = fileURLToPath(
    new URL(
      `./bin/${process.platform}-${process.arch}/${name}`,
      import.meta.url,
    ),
  );
  if (existsSync(platform)) return platform;
  if (process.platform === "linux" && process.arch === "x64") {
    const linux = fileURLToPath(new URL("./bin/mylite-wire", import.meta.url));
    if (existsSync(linux)) return linux;
  }
  const local = fileURLToPath(new URL(`./target/release/${name}`, import.meta.url));
  if (existsSync(local)) return local;
  throw new Error(
    "Missing mylite-wire. Install the npm package, run npm run build:server in a checkout, or pass executable",
  );
}
export class MyLiteDBServer {
  #conn;
  #online = true;
  get online() {
    return this.#online && !this.owner.closed;
  }
  static async start(options = {}) {
    return (await launch(options, 0))[0];
  }
  constructor(owner, index, connectionOptions, identity = {}) {
    this.alias = identity.alias;
    this.advertisedPort = identity.advertisedPort ?? connectionOptions.port;
    this.owner = owner;
    this.index = index;
    this.connectionOptions = Object.freeze(connectionOptions);
  }
  getHost() {
    return this.alias ?? this.connectionOptions.host;
  }
  getPort() {
    return this.port;
  }
  getMappedPort(port) {
    if (port !== 3306) throw RangeError("Expected MySQL port 3306");
    return this.port;
  }
  getDatabase() {
    return this.connectionOptions.database;
  }
  getUsername() {
    return this.connectionOptions.user;
  }
  getPassword() {
    return this.connectionOptions.password;
  }
  getConnectionUri() {
    const { user, password, host, port, database } = this.connectionOptions;
    return (
      "mysql://" +
      encodeURIComponent(user) +
      ":" +
      encodeURIComponent(password) +
      "@" +
      host +
      ":" +
      port +
      "/" +
      encodeURIComponent(database)
    );
  }
  get pid() {
    return this.owner.pid;
  }
  get port() {
    return this.connectionOptions.port;
  }
  async connect(options = {}) {
    if (this.owner.closed) throw Error("Server stopped");
    if (!this.#online) throw Object.assign(Error("Node offline"), {code:"MYLITEDB_NODE_OFFLINE"});
    const { default: mysql } = await import("mysql2/promise");
    return mysql.createConnection({ ...this.connectionOptions, ...options });
  }
  async createPool(options = {}) {
    const { default: mysql } = await import("mysql2/promise");
    if (this.owner.closed || !this.#online) throw Error("Node offline");
    const pool = mysql.createPool({ ...this.connectionOptions, ...options });
    this.owner.pools.set(pool, this.index);
    return pool;
  }
  async query(sql, params = []) {
    if (this.owner.closed) throw Error("Server stopped");
    const conn = await (this.#conn ??= this.connect().catch((e) => {
      this.#conn = undefined;
      throw e;
    }));
    try {
      return (await conn.query(sql, params))[0];
    } catch (e) {
      if (e.fatal || conn.connection?._closing) this.#conn = undefined;
      throw e;
    }
  }
  async getBinlogCheckpoint(channel) {
    if (typeof channel !== "string" || !/^[a-zA-Z0-9_.-]{1,64}$/.test(channel))
      throw Error("Invalid checkpoint name");
    return (await this.owner.control(this.index, "readCheckpoint", {channel})).cursor;
  }
  async pullBinlog(source, cursor, options) {
    const { pullBinlog } = await import("./binlog-import.mjs");
    return pullBinlog(this, source, cursor, options);
  }
  async *followBinlog(connect, cursor, options) {
    const { followBinlog } = await import("./binlog-import.mjs");
    yield* followBinlog(this, connect, cursor, options);
  }
  async applyBinlog(bytes) {
    const { applyBinlog } = await import("./binlog-import.mjs");
    return applyBinlog(this, bytes);
  }
  async crash() {
    await this.owner.control(this.index, "crash");
    this.#online = false;
    await this.owner.closePools(this.index);
    this.#conn = undefined;
  }
  async restart() {
    await this.owner.control(this.index, "restart");
    this.#online = true;
    this.#conn = undefined;
  }
  async partition() {
    await this.owner.control(this.index, "isolate");
  }
  async heal() {
    await this.owner.control(this.index, "heal");
  }
  async setReplicationLag(ms) {
    if (!Number.isInteger(ms) || ms < 0 || ms > 86400000)
      throw RangeError("Invalid replication delay");
    await this.owner.control(this.index, "delay", ms);
  }
  async startReplication() {
    await this.query("START REPLICA");
  }
  async stopReplication() {
    await this.query("STOP REPLICA");
  }
  stop() {
    return this.owner.stop();
  }
}
// Serialize attachment and removal, including simultaneous start() calls. Each
// standalone server owns its listener and pools, while sharing a wire process.
const hosts = new Map();
let pending = Promise.resolve();
function serialize(operation) {
  const result = pending.then(operation);
  pending = result.catch(() => {});
  return result;
}

function attach(host, index, port, config) {
  host.active.add(index);
  let stopping;
  const owner = {
    get closed() { return !!stopping || host.closed; },
    pid: host.pid,
    pools: host.pools,
    closePools: host.closePools.bind(host),
    control(...args) {
      if (this.closed) throw Error("Server stopped");
      return host.control(...args);
    },
    stop() {
      return stopping ??= serialize(async () => {
        host.active.delete(index);
        if (!host.active.size) {
          if (hosts.get(host.path) === host) hosts.delete(host.path);
          await host.stop();
        } else if (!host.closed) {
          await host.closePools(index);
          await host.drain(index);
          await host.control(index, "remove");
        }
      });
    },
  };
  const { user, password, database } = config;
  return new MyLiteDBServer(owner, index, {
    host: "127.0.0.1", port, user, password, database,
    ...(config.clientSsl && { ssl: { ...config.clientSsl } }),
  }, config.nodes[0]);
}

function identities(options, count) {
  const nodes = options.nodes ?? Array.from({length: count}, (_, i) => i ? {} : options);
  if (!Array.isArray(nodes) || nodes.length !== count)
    throw RangeError("Expected one identity per node");
  const seen = new Set(["localhost", "127.0.0.1"]);
  const ids = new Set();
  return nodes.map(({ alias, advertisedPort, serverId }, index) => {
    const id = serverId === undefined ? index + 1 : serverId;
    if (!Number.isInteger(id) || id < 1 || id > 0xffffffff || ids.has(id))
      throw RangeError("Invalid or duplicate replication serverId");
    ids.add(id);
    if (alias === undefined && advertisedPort === undefined) return { serverId };
    if (typeof alias !== "string" || !/^[a-z0-9][a-z0-9_.-]{0,252}$/i.test(alias) ||
        seen.has(alias.toLowerCase()))
      throw Error("Invalid or duplicate replication alias");
    seen.add(alias.toLowerCase());
    advertisedPort ??= 3306;
    if (!Number.isInteger(advertisedPort) || advertisedPort < 1 || advertisedPort > 65535)
      throw RangeError("Invalid advertised port");
    return { alias, advertisedPort, serverId };
  });
}

export async function launch(options, replicas) {
  const {
    version = "8.4",
    port = 0,
    database = "ddl_test",
    user = "root",
    password = randomBytes(24).toString("hex"),
    coPrimary = false,
  } = options;
  if (![false, true, "readOnly"].includes(coPrimary))
    throw TypeError('Expected coPrimary to be false, true or "readOnly"');
  if (!["8.4", "9.7", "26.7", "26.10"].includes(version))
    throw Error("Unsupported MySQL version");
  if (
    !Number.isInteger(port) ||
    port < 0 ||
    port > 65535 ||
    !Number.isInteger(replicas) ||
    replicas < 0 ||
    replicas > 32 ||
    (coPrimary && replicas === 0)
  )
    throw RangeError("Invalid port or replica count");
  if (
    typeof password !== "string" || password.includes("\0") ||
    [user, database].some(
      (v) => typeof v !== "string" || !v || v.includes("\0"),
    )
  )
    throw Error("Expected nonempty user and database and a string password");
  if (options.initSql !== undefined && options.initFile !== undefined)
    throw Error("Choose initSql or initFile");
  const initSql =
    options.initFile === undefined
      ? options.initSql
      : await readFile(options.initFile, "utf8");
  if (initSql !== undefined && typeof initSql !== "string")
    throw TypeError("Expected SQL text");
  if (options.binlog !== undefined && typeof options.binlog !== "boolean")
    throw TypeError("Expected a boolean binlog option");
  if (options.binlogAccounts !== undefined && typeof options.binlogAccounts !== "boolean")
    throw TypeError("Expected a boolean binlogAccounts option");
  if (options.logQueryText !== undefined && typeof options.logQueryText !== "boolean")
    throw TypeError("Expected a boolean logQueryText option");
  if (options.generalLog !== undefined && typeof options.generalLog !== "boolean")
    throw TypeError("Expected a boolean generalLog option");
  if (options.mysqlNativePassword !== undefined && typeof options.mysqlNativePassword !== "boolean")
    throw TypeError("Expected a boolean mysqlNativePassword option");
  if (options.mysqlNativePassword && version !== "8.4")
    throw Error("mysqlNativePassword requires MySQL 8.4");
  if (options.disconnectOnExpiredPassword !== undefined && typeof options.disconnectOnExpiredPassword !== "boolean")
    throw TypeError("Expected a boolean disconnectOnExpiredPassword option");
  if (options.binlogAccounts && !options.binlog)
    throw TypeError("binlogAccounts requires binlog to be enabled");
  let tls;
  let ssl;
  const enforceTLS = process.env.MYLITEDB_REQUIRE_TLS === "1";
  if (enforceTLS && (!options.tls || options.tls.required === false))
    throw Error("MYLITEDB_REQUIRE_TLS=1 requires a TLS certificate and key");
  if (options.tls !== undefined) {
    const { cert, key, ca, serverCa, required = true } = options.tls ?? {};
    if (!cert || !key || (ca !== undefined && (typeof ca !== "string" || !ca)) || typeof required !== "boolean")
      throw TypeError("Expected TLS cert and key paths and an optional boolean required");
    if (required) {
      // Trust only PEM certificates, never copy a combined PEM's private key to clients.
      const pem = await readFile(serverCa ?? ca ?? cert, "utf8");
      const roots = pem.match(/^-{5}BEGIN CERTIFICATE-{5}\r?\n[A-Za-z0-9+/=\r\n]+^-{5}END CERTIFICATE-{5}$/gm);
      if (!roots) throw Error("Expected a TLS server CA certificate");
      ssl = { ca: roots.join("\n"), rejectUnauthorized: true, verifyIdentity: true };
    }
    tls = { cert: resolve(cert), key: resolve(key), ca: ca === undefined ? undefined : resolve(ca), required };
  }
  let clusterDir;
  if (options.clusterDir !== undefined) {
    if (!replicas || typeof options.clusterDir !== "string" || !options.clusterDir.trim())
      throw TypeError("Expected a cluster directory path and at least one replica");
    clusterDir = resolve(options.clusterDir);
  }
  let dataDir;
  if (options.dataDir !== undefined) {
    if (replicas) throw TypeError("Table storage requires a standalone server");
    if (typeof options.dataDir !== "string" || !options.dataDir.trim())
      throw TypeError("Expected a data directory path");
    dataDir = resolve(options.dataDir);
  }
  let persistedGlobalsDir;
  if (options.persistedGlobalsDir !== undefined) {
    if (replicas) throw TypeError("Persisted globals require a standalone server");
    if (typeof options.persistedGlobalsDir !== "string" || !options.persistedGlobalsDir.trim())
      throw TypeError("Expected a persisted globals directory path");
    persistedGlobalsDir = resolve(options.persistedGlobalsDir);
  }
  const path = executable(options.executable);
  const config = { version, port, database, user, password, replicas, coPrimary,
    initSql, tls, dataDir, clusterDir, persistedGlobalsDir, binlog: options.binlog, binlogAccounts: options.binlogAccounts,
    generalLog: options.generalLog, logQueryText: options.logQueryText,
    mysqlNativePassword: options.mysqlNativePassword,
    ...(options.disconnectOnExpiredPassword === undefined ? {} : { disconnectOnExpiredPassword: options.disconnectOnExpiredPassword }),
    nodes: identities(options, replicas + 1), standalone: replicas === 0 };
  // The trust roots are for mysql2 only, outside the child process protocol.
  Object.defineProperty(config, "clientSsl", { value: ssl });
  if (replicas) return startHost(path, config);
  return serialize(async () => {
    const host = hosts.get(path);
    if (!host || host.closed) return startHost(path, config);
    const { index, ports, tls: enabled, persistedGlobals, tableStorage } = await host.control(0, "add", config);
    if (dataDir && !tableStorage) {
      await host.control(index, "remove");
      throw Error("Wire executable lacks table storage support");
    }
    if (persistedGlobalsDir && !persistedGlobals) {
      await host.control(index, "remove");
      throw Error("Wire executable lacks persisted globals support");
    }
    if (tls && !enabled) {
      await host.control(index, "remove");
      throw Error("Wire executable lacks TLS support");
    }
    return [attach(host, index, ports[0], config)];
  });
}

async function startHost(path, config) {
  const { user, password, database } = config;
  const child = spawn(path, ["--tcp"], {
    stdio: ["pipe", "pipe", "inherit"],
  });
  const lines = createInterface({ input: child.stdout })[
    Symbol.asyncIterator
  ]();
  const exit = once(child, "close").catch((e) => {
    throw e;
  });
  const owner = {
    closed: false,
    pools: new Map(),
    async closePools(index) {
      const pending = [];
      for (const [pool, node] of this.pools) {
        if (index !== undefined && index !== node) continue;
        this.pools.delete(pool);
        pending.push(pool.end());
      }
      await Promise.allSettled(pending);
    },
    pid: child.pid,
    async stop() {
      if (!this.closed) {
        this.closed = true;
        // Let in-flight pool commands finish while the listeners are still alive.
        await this.closePools();
        await this.drain();
        child.stdin.end();
      }
      await exit;
    },
  };
  child.stdin.on("error", () => child.kill());
  child.on("close", () => {
    owner.closed = true;
    void owner.closePools();
  });
  const next = async () => {
    const result = await Promise.race([
      lines.next(),
      exit.then(() => ({ done: true })),
    ]);
    if (result.done) throw Error("Server exited");
    return JSON.parse(result.value);
  };
  let queue = Promise.resolve();
  // External pools are invisible to the JS owner. Wait for the wire worker
  // to finish writing admitted replies, with a bound for blocked clients.
  owner.drain = async id => {
    const deadline = performance.now() + 12000;
    while (performance.now() < deadline) {
      const response = await owner.control(id, "activeQueries").catch(() => null);
      if (!response?.busy) break;
      await new Promise(resolve => setTimeout(resolve, 40));
    }
  };
  owner.control = (id, action, value) => {
    const task = queue.then(async () => {
      if (owner.closed && action !== "activeQueries") throw Error("Server stopped");
      child.stdin.write(JSON.stringify({ id, action, value }) + "\n");
      const response = await next();
      if (response.error) throw Error(response.error);
      return response;
    });
    queue = task.catch(() => {});
    return task;
  };
  try {
    child.stdin.write(JSON.stringify(config) + "\n");
    const { ports, error, standalone, tls, persistedGlobals, tableStorage, primary, wireVersion, privateLogs } = await next();
    if (error) throw Error(error);
    if (wireVersion !== packageVersion) {
      throw Error(`mylite-wire version mismatch at ${path}. Expected ${packageVersion}, got ${wireVersion ?? "unversioned"}. Reinstall mylitedb or rebuild with npm run build:server.`);
    }
    if (!privateLogs) throw Error("Wire executable lacks private logging defaults. Rebuild with npm run build:server.");
    if (config.clusterDir) {
      if (!Number.isInteger(primary) || primary < 0 || primary >= ports.length)
        throw Error("Wire executable lacks cluster storage support");
      owner.primaryIndex = primary;
    }
    if (config.dataDir && !tableStorage)
      throw Error("Wire executable lacks table storage support");
    if (config.persistedGlobalsDir && !persistedGlobals)
      throw Error("Wire executable lacks persisted globals support");
    if (config.tls && !tls) throw Error("Wire executable lacks TLS support");
    if (standalone && config.standalone) {
      owner.path = path;
      owner.active = new Set();
      hosts.set(path, owner);
      return [attach(owner, 0, ports[0], config)];
    }
    return ports.map(
      (port, index) =>
        new MyLiteDBServer(owner, index, {
          host: "127.0.0.1",
          port,
          user,
          password,
          database,
          ...(config.clientSsl && { ssl: { ...config.clientSsl } }),
        }, config.nodes[index]),
    );
  } catch (e) {
    child.kill();
    await exit.catch(() => {});
    throw e;
  }
}
