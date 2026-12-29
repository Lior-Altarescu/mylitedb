import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { once } from "node:events";
import { chmod, mkdtemp, readFile, rm, stat, symlink, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import mysql from "mysql2/promise";
import { MyLiteDBServer } from "mylitedb/server";
import { withServer } from "mylitedb/testing";

const executable = process.env.MYLITEDB_TEST_BINARY;
const unix = { skip: process.platform === "win32" };

test("Unix sockets authenticate the startup account and reject missing passwords", unix, async () => {
  const parent = await mkdtemp(join(tmpdir(), "ml-"));
  const dir = join(parent, "private");
  const binary = resolve(executable ?? (existsSync("bin/mylite-wire") ? "bin/mylite-wire" : "target/release/mylite-wire"));
  const args = [dir, "8.4", "--password-stdin"];
  try {
    const empty = spawnSync(binary, args, { input: "\n", timeout: 5000 });
    assert.equal(empty.status, 1);
    const child = spawn(binary, args, { stdio: ["pipe", "pipe", "inherit"] });
    const done = once(child, "exit");
    const password = randomBytes(24).toString("hex");
    child.stdin.end(password + "\n");
    try {
      const socketPath = await Promise.race([
        once(child.stdout, "data").then(([data]) => data.toString().trim()),
        done.then(() => { throw Error("socket server exited early"); }),
      ]);
      assert.equal((await stat(dir)).mode & 0o077, 0);
      const opts = { socketPath, database: "ddl_test", user: "root", password };
      for (const invalid of [{ password: "" }, { password: "incorrect" }, { user: "unknown" }])
        await assert.rejects(mysql.createConnection({ ...opts, ...invalid }), { errno: 1045 });
      const conn = await mysql.createConnection(opts);
      try {
        assert.deepEqual((await conn.query("SELECT 42 AS n"))[0], [{ n: 42 }]);
      } finally { await conn.end(); }
    } finally {
      child.kill();
      await done;
    }
  } finally { await rm(parent, { recursive: true, force: true }); }
});

test("general log hides SQL text by default", () =>
  withServer(async server => {
    await server.query("SELECT 'private fixture' AS v");
    await server.query("SET GLOBAL general_log=OFF");
    const rows = await server.query("SELECT argument FROM mysql.general_log");
    assert.ok(rows.length >= 2);
    assert.ok(rows.every(row => row.argument.toString() === "[redacted]"));
  }, { executable, generalLog: true }));

test("text logging filters sensitive URLs and API tokens", () =>
  withServer(async server => {
    await server.query("SELECT 'https://example.invalid/a' AS v");
    await server.query("SELECT 'fixture' AS api_key");
    await server.query("SET GLOBAL general_log=OFF");
    const rows = await server.query("SELECT argument FROM mysql.general_log");
    assert.equal(rows.filter(r => r.argument.toString() === "[redacted]").length, 2);
  }, { executable, generalLog: true, logQueryText: true }));

test("private storage rejects shared directories and symbolic links", unix, async () => {
  const dataDir = await mkdtemp(join(tmpdir(), "mylite-data-"));
  try {
    await chmod(dataDir, 0o755);
    await assert.rejects(MyLiteDBServer.start({ executable, dataDir }), /private/);
    await chmod(dataDir, 0o700);
    await symlink(dataDir, join(dataDir, "alias"));
    await assert.rejects(MyLiteDBServer.start({ executable, dataDir: join(dataDir, "alias") }), /symlink/);
    await withServer(async server => {
      await server.query("CREATE TABLE fixtures(id INT)");
      assert.equal((await stat(join(dataDir, "mylitedb-tables-v1.json"))).mode & 0o077, 0);
    }, { executable, dataDir });
  } finally { await rm(dataDir, { recursive: true, force: true }); }
});

test("account snapshots protect verifiers and require the original private key", async () => {
  const dataDir = await mkdtemp(join(tmpdir(), "mylite-snapshot-"));
  const key = join(dataDir, ".mylitedb-accounts-v1.key");
  const path = join(dataDir, "mylitedb-tables-v1.json");
  try {
    await withServer(async server => {
      await server.query("CREATE USER 'fixture_user' IDENTIFIED BY ? PASSWORD HISTORY 2",
        [randomBytes(24).toString("hex")]);
      const snapshot = await readFile(path, "utf8");
      assert.ok(snapshot.includes('"sealed_v1"'));
      assert.ok(!snapshot.includes('"verifier"') && !snapshot.includes('"password_records"'));
      if (process.platform !== "win32") assert.equal((await stat(key)).mode & 0o077, 0);
    }, { executable, dataDir });
    await writeFile(key, randomBytes(32));
    await assert.rejects(MyLiteDBServer.start({ executable, dataDir }), /Invalid table snapshot/);
    await rm(key);
    await assert.rejects(MyLiteDBServer.start({ executable, dataDir }), /Invalid table snapshot/);
    assert.ok(!existsSync(key));
  } finally { await rm(dataDir, { recursive: true, force: true }); }
});

test("strict TLS policy fails closed without certificates", async () => {
  const previous = process.env.MYLITEDB_REQUIRE_TLS;
  process.env.MYLITEDB_REQUIRE_TLS = "1";
  try {
    await assert.rejects(MyLiteDBServer.start({ executable }), /requires a TLS certificate/);
    await assert.rejects(MyLiteDBServer.start({ executable, tls: { required: false } }), /requires a TLS certificate/);
  } finally {
    if (previous === undefined) delete process.env.MYLITEDB_REQUIRE_TLS;
    else process.env.MYLITEDB_REQUIRE_TLS = previous;
  }
});
