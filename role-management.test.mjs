import { showCreateUser } from "./differential/show-create-user.mjs";
import { describeAccess } from "./differential/describe-access.mjs";
import { grantReports } from "./differential/grant-reports.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { withServer } from "mylitedb/testing";

const executable = process.env.MYLITEDB_TEST_BINARY;

test("default roles at creation grant membership, later changes only select granted roles", () =>
  withServer(async server => {
    await server.query("CREATE ROLE reader_role, other_role");
    await server.query("CREATE TABLE records (id INT)");
    await server.query("GRANT SELECT ON ddl_test.* TO reader_role");
    await assert.rejects(server.query("CREATE USER visitor, guest DEFAULT ROLE reader_role, missing_role"), { errno: 3162 });
    await server.query("CREATE USER visitor, guest DEFAULT ROLE reader_role");
    const visitor = await server.connect({ user: "visitor", password: "" });
    try {
      assert.deepEqual((await visitor.query("SELECT * FROM records"))[0], []);
      await assert.rejects(visitor.query("ALTER USER visitor DEFAULT ROLE other_role"), { errno: 3530 });
      await assert.rejects(visitor.query("ALTER USER guest DEFAULT ROLE NONE"), { errno: 1227 });
      await visitor.query("ALTER USER visitor DEFAULT ROLE NONE");
      await visitor.query("SET ROLE DEFAULT");
      await assert.rejects(visitor.query("SELECT * FROM records"), { errno: 1142 });
      await visitor.query("SET ROLE ALL EXCEPT other_role");
      assert.deepEqual((await visitor.query("SELECT * FROM records"))[0], []);
    } finally {
      await visitor.end();
    }
  }, { executable }));

test("account management, role creation and role delegation have distinct authority", () =>
  withServer(async server => {
    await server.query("CREATE USER manager, registrar, member1, protected1");
    for (const name of ["manager", "registrar"]) {
      await server.query("GRANT SELECT ON ddl_test.* TO " + name);
    }
    await server.query("GRANT CREATE ROLE, DROP ROLE, ROLE_ADMIN ON *.* TO manager");
    await server.query("GRANT CREATE USER ON *.* TO registrar");
    await server.query("GRANT SYSTEM_USER ON *.* TO protected1");
    await assert.rejects(server.query("GRANT CREATE ROLE ON ddl_test.* TO member1"), { errno: 1221 });
    const manager = await server.connect({ user: "manager", password: "" });
    const registrar = await server.connect({ user: "registrar", password: "" });
    try {
      await manager.query("CREATE ROLE audits");
      await assert.rejects(manager.query("CREATE USER test_user"), { errno: 1227 });
      await registrar.query("CREATE USER test_user");
      await assert.rejects(registrar.query("GRANT audits TO member1"), { errno: 1227 });
      await assert.rejects(registrar.query("CREATE USER new_user DEFAULT ROLE audits"), { errno: 1227 });
      await assert.rejects(registrar.query("ALTER USER protected1 ACCOUNT LOCK"), { errno: 1227 });
      await assert.rejects(registrar.query("RENAME USER protected1 TO renamed"), { errno: 1227 });
      await assert.rejects(manager.query("DROP ROLE protected1"), { errno: 1227 });
      await assert.rejects(manager.query("GRANT audits TO member1, protected1"), { errno: 1227 });
      await assert.rejects(server.query("SET DEFAULT ROLE audits TO member1"), { errno: 3530 });
      await manager.query("GRANT audits TO member1");
      await registrar.query("ALTER USER member1 DEFAULT ROLE audits");
      await manager.query("REVOKE audits FROM member1");
      await manager.query("DROP ROLE audits");
      await registrar.query("DROP USER test_user");
    } finally {
      await Promise.all([manager.end(), registrar.end()]);
    }
  }, { executable }));

test("SHOW GRANTS expands active and specified roles without changing membership", () =>
  withServer(
    async (server) => {
      const admin = await server.connect();
      try {
        await grantReports(admin, (user) =>
          server.connect({ user, password: "" }),
        );
      } finally {
        await admin.end();
      }
    },
    { executable },
  ));

test("SYSTEM_USER protects direct grantees and authorizes editors through active nested roles", () =>
  withServer(
    async (server) => {
      await server.query("CREATE ROLE sr_admin, sr_inherit");
      await server.query("GRANT SYSTEM_USER ON *.* TO sr_admin");
      await server.query("GRANT sr_admin TO sr_inherit");
      await server.query("CREATE USER sr_editor, sr_target");
      await server.query("GRANT CREATE USER ON *.* TO sr_editor");
      await server.query("GRANT SELECT ON ddl_test.* TO sr_editor");
      await server.query("GRANT sr_inherit TO sr_target, sr_editor");
      const editor = await server.connect({ user: "sr_editor", password: "" });
      const lock = () => editor.query("ALTER USER sr_target ACCOUNT LOCK");
      const unlock = () => editor.query("ALTER USER sr_target ACCOUNT UNLOCK");
      try {
        await lock();
        await server.query("SET DEFAULT ROLE sr_inherit TO sr_target");
        await unlock();
        await server.query("GRANT SYSTEM_USER ON *.* TO sr_target");
        await assert.rejects(lock(), { errno: 1227, sqlState: "42000" });
        await editor.query("SET ROLE ALL");
        await unlock();
        await editor.query("SET ROLE NONE");
        await assert.rejects(lock(), { errno: 1227, sqlState: "42000" });
      } finally {
        await editor.end();
      }
    },
    { executable },
  ));

test("DESCRIBE and SHOW FULL COLUMNS respect grants on tables and views", () =>
  withServer(
    async (server) => {
      const admin = await server.connect();
      try {
        const rows = await describeAccess(admin, (user) =>
          server.connect({ user, password: "", database: "" }),
        );
        const expected = [
          [
            ["id", "select"],
            ["price", "update"],
          ],
          [],
          [],
          [
            ["id", "select"],
            ["price", "select"],
            ["hidden", "select"],
          ],
        ];
        assert.deepEqual(rows, [...expected, ...expected]);
      } finally {
        await admin.end();
      }
    },
    { executable },
  ));

test("SHOW CREATE USER reports policies and limits access to other accounts",()=>withServer(async server=>{
  const rows=await showCreateUser(server.query.bind(server),opts=>server.connect({...opts,database:undefined}));
  assert.deepEqual(rows[1],rows.at(-1));
  assert.match(rows[0][0]["CREATE USER for scu_role@%"],/PASSWORD EXPIRE ACCOUNT LOCK/);
  assert.match(rows[2][0]["CREATE USER for scu_policy@%"],/PASSWORD_LOCK_TIME UNBOUNDED/);
  const [row]=await server.query("SHOW CREATE USER 'scu_reader'");
  assert.match(row["CREATE USER for scu_reader@%"],/ AS <secret> REQUIRE NONE/);
},{executable}));

test("SHOW CREATE USER distinguishes quoted names and rejects malformed targets",()=>withServer(async server=>{
  await server.query("CREATE USER 'CURRENT_USER' ACCOUNT LOCK");
  const [literal]=await server.query("SHOW CREATE USER 'CURRENT_USER'");
  assert.match(literal["CREATE USER for CURRENT_USER@%"],/ACCOUNT LOCK/);
  assert.notDeepEqual(await server.query("SHOW CREATE USER CURRENT_USER()"),[literal]);
  await server.query("CREATE USER 'a`b'@'localhost'");
  const [escaped]=await server.query("SHOW CREATE USER 'a`b'@'localhost'");
  assert.ok(escaped["CREATE USER for a`b@localhost"].startsWith("CREATE USER `a``b`@`localhost` "));
  for (const suffix of ["CURRENT_USER(1)","'CURRENT_USER' extra","'a','b'"]) {
    await assert.rejects(server.query("SHOW CREATE USER "+suffix),{errno:1064});
  }
},{executable}));

test("global SHOW DATABASES reveals names without granting schema access", () =>
  withServer(async server => {
    await server.query("CREATE DATABASE `v8-k3`");
    await server.query("CREATE TABLE `v8-k3`.`s2-w4` (`c4-r8` INT)");
    await server.query("CREATE USER 'z7-j5'@'%'");
    await assert.rejects(server.query("GRANT SHOW DATABASES ON `v8-k3`.* TO 'z7-j5'@'%'"), { errno: 1221 });
    await server.query("GRANT SHOW DATABASES ON *.* TO 'z7-j5'@'%'");
    const grants = await server.query("SHOW GRANTS FOR 'z7-j5'@'%'");
    assert.ok(grants.some(row => Object.values(row)[0].includes("GRANT SHOW DATABASES ON *.*")));
    const client = await server.connect({ user: "z7-j5", password: "", database: undefined });
    try {
      const visible = async () => (await client.query("SHOW DATABASES LIKE 'v8-k3'"))[0].length;
      assert.equal(await visible(), 1);
      await assert.rejects(client.query("USE `v8-k3`"), { errno: 1044 });
      await assert.rejects(client.query("SELECT * FROM `v8-k3`.`s2-w4`"), { errno: 1142 });
      await server.query("REVOKE SHOW DATABASES ON *.* FROM 'z7-j5'@'%'");
      assert.equal(await visible(), 0);
    } finally {
      await client.end();
    }
  }, { executable }));
