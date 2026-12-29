import assert from "node:assert/strict";
import { createHash, randomBytes } from "node:crypto";
import { test } from "node:test";
import { promisify } from "node:util";
import mysql from "mysql";
import { withServer } from "mylitedb/testing";

const options = {
  executable: process.env.MYLITEDB_TEST_BINARY,
  version: "8.4",
  database: "m4-q9",
};
const generate = () => randomBytes(24).toString("hex");

async function legacy(server, credentials, run) {
  const client = mysql.createConnection({ ...server.connectionOptions, ...credentials });
  try {
    await promisify(client.connect).call(client);
    if (run) await run(promisify(client.query).bind(client), promisify(client.changeUser).bind(client));
  } finally {
    client.destroy();
  }
}

test("legacy mysql clients remain disabled by default", () =>
  withServer(async server => {
    await assert.rejects(legacy(server, {}), { errno: 1251 });
    await assert.rejects(
      server.query("CREATE USER 'f4-y3'@'%' IDENTIFIED WITH mysql_native_password BY ?", [generate()]),
      { errno: 1524 },
    );
  }, options));

test("opt-in legacy mysql verifies startup and native accounts, including changeUser", () =>
  withServer(async server => {
    const password = generate();
    const replacement = generate();
    const credentials = { user: "f4-y3", password };
    await server.query("CREATE TABLE `m8-k2` (`w3-r5` INT)");
    await server.query("INSERT INTO `m8-k2` VALUES (17)");
    await server.query("CREATE USER 'f4-y3'@'%' IDENTIFIED WITH mysql_native_password BY ?", [password]);
    await server.query("GRANT SELECT ON `m8-k2` TO 'f4-y3'@'%'");
    await server.query("CREATE USER 'p3-q9'@'%' IDENTIFIED WITH caching_sha2_password BY ?", [password]);
    await assert.rejects(legacy(server, { user: "p3-q9", password }), { errno: 1251 });
    await assert.rejects(legacy(server, { password: generate() }), { errno: 1045 });
    await assert.rejects(legacy(server, { ...credentials, password: generate() }), { errno: 1045 });
    await legacy(server, {}, async (query, changeUser) => {
      assert.equal((await query("SELECT 1 AS `z2-k3`"))[0]["z2-k3"], 1);
      await changeUser({ ...credentials, database: server.getDatabase() });
      assert.equal((await query("SELECT `w3-r5` FROM `m8-k2`"))[0]["w3-r5"], 17);
      await assert.rejects(query("DELETE FROM `m8-k2`"), { errno: 1142 });
    });
    await legacy(server, credentials);
    await server.query("ALTER USER 'f4-y3'@'%' IDENTIFIED WITH 'mysql_native_password' BY ?", [replacement]);
    await assert.rejects(legacy(server, credentials), { errno: 1045 });
    const next = { ...credentials, password: replacement };
    await legacy(server, next);
    const modern = await server.connect(next);
    await modern.end();
    await server.query("ALTER USER 'f4-y3'@'%' ACCOUNT LOCK");
    await assert.rejects(legacy(server, next), { errno: 3118 });
    const log = (await server.query("SELECT argument FROM mysql.general_log")).map(row => row.argument.toString("utf8")).join("\n");
    assert.ok(!log.includes(password) && !log.includes(replacement));
  }, { ...options, mysqlNativePassword: true, generalLog: true, logQueryText: true }));

test("replacing the startup password revokes the original legacy verifier", () =>
  withServer(async server => {
    await legacy(server, {});
    const password = generate();
    await server.query("ALTER USER 'j7-x2'@'localhost' IDENTIFIED BY ?", [password]);
    await assert.rejects(legacy(server, {}), { errno: 1251 });
    const modern = await server.connect({ password });
    await modern.end();
  }, { ...options, user: "j7-x2", mysqlNativePassword: true }));

test("legacy mysql authenticates imported native verifiers without exposing them", () =>
  withServer(async server => {
    const password = generate();
    const digest = input => createHash("sha1").update(input).digest();
    const verifier = "*" + digest(digest(password)).toString("hex").toUpperCase();
    await server.query("CREATE USER 'u2-s5'@'%' IDENTIFIED WITH mysql_native_password AS ?", [verifier]);
    await server.query("GRANT SELECT ON `m4-q9`.* TO 'u2-s5'@'%'");
    await legacy(server, { user: "u2-s5", password });
    await assert.rejects(legacy(server, { user: "u2-s5", password: generate() }), { errno: 1045 });
    const shown = JSON.stringify(await server.query("SHOW CREATE USER 'u2-s5'@'%'"));
    const log = (await server.query("SELECT argument FROM mysql.general_log")).map(row => row.argument.toString("utf8")).join("\n");
    assert.ok(!shown.includes(verifier) && !log.includes(verifier));
  }, { ...options, mysqlNativePassword: true, generalLog: true, logQueryText: true }));

test("8.0 allows the legacy mysql driver only with explicit opt-in", async () => {
  const profile = {...options, version:"8.0"};
  await withServer(server => assert.rejects(legacy(server, {}), {errno:1251}), profile);
  await withServer(server => legacy(server, {}, async query => {
    assert.equal((await query("SELECT VERSION() AS v"))[0].v, "8.0.46");
  }), {...profile, mysqlNativePassword:true});
});

test("legacy opt-in accepts implicit password accounts and revokes access on password change", () =>
  withServer(async server => {
    const password = generate();
    const credentials = { user: "implicit_login", password };
    await assert.rejects(server.query("CREATE USER 'implicit_login' IDENTIFIED BY *"), { errno: 1064 });
    await server.query("CREATE USER 'implicit_login' IDENTIFIED BY ?", [password]);
    await server.query("GRANT ALL PRIVILEGES ON *.* TO 'implicit_login'@'%'");
    await server.query("FLUSH PRIVILEGES");
    await legacy(server, credentials, async query => {
      assert.equal((await query("SELECT 1 AS ok"))[0].ok, 1);
    });
    await assert.rejects(legacy(server, { ...credentials, password: generate() }), { errno: 1045 });
    const modern = await server.connect(credentials);
    await modern.end();
    await server.query("ALTER USER 'implicit_login'@'%' IDENTIFIED BY ?", [generate()]);
    await assert.rejects(legacy(server, credentials), { errno: 1251 });
  }, { ...options, mysqlNativePassword: true }));
