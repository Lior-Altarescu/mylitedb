import { test } from "node:test";
import assert from "node:assert/strict";
import * as helpers from "mylitedb/testing";

test("KILL QUERY interrupts a wait and preserves its connection", async () => {
  await helpers.withServer(async (server) => {
    const waiting = await server.connect();
    try {
      const [{ g }] = await server.query("SELECT @@global.server_uuid AS g");
      const impossible = `${g}:999999`;
      const interrupted = assert.rejects(waiting.query(
        `SELECT WAIT_FOR_EXECUTED_GTID_SET('${impossible}',10)`,
      ), { errno: 1317 });
      await new Promise((resolve) => setTimeout(resolve, 80));
      await server.query(`KILL QUERY ${waiting.threadId}`);
      await interrupted;
      assert.equal((await waiting.query("SELECT 7 AS n"))[0][0].n, 7);
    } finally {
      await waiting.end();
    }
  }, { executable: process.env.MYLITEDB_TEST_BINARY });
});

test("KILL cannot cross node boundaries", async () => {
  await helpers.withCluster(async ({ primary, replicas: [replica] }) => {
    const victim = await replica.connect();
    try {
      await assert.rejects(primary.query(`KILL CONNECTION ${victim.threadId}`), { errno: 1094 });
      assert.equal((await victim.query("SELECT 1 AS n"))[0][0].n, 1);
    } finally {
      await victim.end();
    }
  }, { executable: process.env.MYLITEDB_TEST_BINARY });
});

test("KILL CONNECTION requires privilege and rolls back the target", async () => {
  await helpers.withServer(async (server) => {
    const password = "kill-test-password";
    await server.query("CREATE TABLE kill_rows(id INT)");
    await server.query("CREATE USER 'limited'@'%' IDENTIFIED BY ?", [password]);
    await server.query("GRANT SELECT ON *.* TO 'limited'@'%' ");
    const victim = await server.connect();
    const limited = await server.connect({ user: "limited", password });
    try {
      await victim.beginTransaction();
      await victim.query("INSERT INTO kill_rows VALUES (1)");
      await assert.rejects(limited.query(`KILL CONNECTION ${victim.threadId}`), { errno: 1095 });
      await server.query(`KILL ${victim.threadId}`);
      await assert.rejects(victim.query("SELECT 1"));
      assert.deepEqual(await server.query("SELECT * FROM kill_rows"), []);
    } finally {
      await limited.end();
      await victim.end().catch(() => {});
    }
  }, { executable: process.env.MYLITEDB_TEST_BINARY });
});

test("KILL CONNECTION releases table locks on the wire", async () => {
  await helpers.withServer(async (server) => {
    await server.query("CREATE TABLE held(id INT)");
    const owner = await server.connect();
    try {
      await owner.query("LOCK TABLES held WRITE");
      await assert.rejects(server.query("SELECT * FROM held"), { errno: 1205 });
      await server.query(`KILL CONNECTION ${owner.threadId}`);
      await server.query("INSERT INTO held VALUES (1)");
      assert.deepEqual(await server.query("ANALYZE TABLE held"), [
        { Table: "ddl_test.held", Op: "analyze", Msg_type: "status", Msg_text: "OK" },
      ]);
    } finally {
      await owner.end().catch(() => {});
    }
  }, { executable: process.env.MYLITEDB_TEST_BINARY });
});

test("KILL respects session ownership and SYSTEM_USER", async () => {
  await helpers.withServer(async (server) => {
    await server.query("CREATE USER 'app'@'%'");
    await server.query("GRANT SELECT ON ddl_test.* TO 'app'@'%'");
    await server.query("CREATE USER 'ops'@'%'");
    await server.query("GRANT SELECT ON ddl_test.* TO 'ops'@'%'");
    await server.query("GRANT CONNECTION_ADMIN ON *.* TO 'ops'@'%'");
    const connect = user => server.connect({ user, password: "" });
    const app = await connect("app"), peer = await connect("app"), ops = await connect("ops");
    const admin = await server.connect();
    try {
      await app.query(`KILL QUERY ${peer.threadId}`);
      await assert.rejects(app.query(`KILL QUERY ${ops.threadId}`), { errno: 1095 });
      await assert.rejects(app.query("KILL QUERY 4294967294"), { errno: 1094 });
      await assert.rejects(ops.query(`KILL QUERY ${admin.threadId}`), { errno: 1095 });
      await ops.query(`KILL QUERY ${app.threadId}`);
      await app.query(`KILL CONNECTION ${peer.threadId}`);
      await assert.rejects(peer.query("SELECT 1"));
    } finally {
      await Promise.allSettled([app.end(), peer.end(), ops.end(), admin.end()]);
    }
  }, { executable: process.env.MYLITEDB_TEST_BINARY });
});

test("SLEEP yields to other sessions and KILL QUERY returns 1", async () => {
  await helpers.withServer(async (server) => {
    const sleeper = await server.connect();
    try {
      const start = performance.now();
      const [rows] = await sleeper.execute("SELECT SLEEP(?) AS waited", [0.05]);
      assert.deepEqual(rows, [{ waited: 0 }]);
      assert.ok(performance.now() - start >= 45);
      const pending = sleeper.query("SELECT SLEEP(8) AS interrupted");
      const deadline = Date.now() + 3000;
      while (!(await server.query("SHOW PROCESSLIST")).some(
        (r) => r.Id === sleeper.threadId && r.State === "User sleep",
      )) {
        assert.ok(Date.now() < deadline, "SLEEP was not visible");
        await new Promise((resolve) => setTimeout(resolve, 10));
      }
      await server.query(`KILL QUERY ${sleeper.threadId}`);
      assert.deepEqual((await pending)[0], [{ interrupted: 1 }]);
      assert.deepEqual((await sleeper.query("SELECT SLEEP(0)"))[0], [{"SLEEP(0)": 0}]);
      for (const value of ["NULL", "-1"]) {
        await assert.rejects(sleeper.query(`SELECT SLEEP(${value})`), {errno: 1210});
      }
    } finally {
      await sleeper.end();
    }
  }, { executable: process.env.MYLITEDB_TEST_BINARY });
});

test("INSERT waits for SLEEP values and can be interrupted before writing", async () => {
  await helpers.withServer(async (server) => {
    const writer = await server.connect();
    try {
      await writer.query("CREATE TABLE waits (id INT)");
      const start = performance.now();
      await writer.execute("INSERT INTO waits VALUES (?), (SLEEP(?)), (SLEEP(?))", [7, 0.03, 0.03]);
      assert.ok(performance.now() - start >= 55);
      const pending = assert.rejects(
        writer.query("INSERT INTO waits (id) VALUES (9), (SLEEP(8))"), { errno: 1317 },
      );
      const deadline = Date.now() + 3000;
      while (!(await server.query("SHOW PROCESSLIST")).some(
        (r) => r.Id === writer.threadId && r.State === "User sleep",
      )) {
        assert.ok(Date.now() < deadline, "INSERT sleep was not visible");
        await new Promise(resolve => setTimeout(resolve, 10));
      }
      await server.query(`KILL QUERY ${writer.threadId}`);
      await pending;
      await assert.rejects(writer.query("INSERT INTO waits VALUES (SLEEP(-1))"), { errno: 1210 });
      assert.deepEqual((await writer.query("SELECT id FROM waits ORDER BY id"))[0],
        [{ id: 0 }, { id: 0 }, { id: 7 }]);
      await server.query("SET SESSION lock_wait_timeout=1");
      await server.query("DROP TABLE waits");
    } finally {
      await writer.end();
    }
  }, { executable: process.env.MYLITEDB_TEST_BINARY });
});

test("DROP waits for a sleeping INSERT before recreating its table", async () => {
  await helpers.withServer(async server => {
    const writer = await server.connect();
    try {
      await server.query("CREATE TABLE pending_rows(id INT)");
      const insert = writer.query("INSERT INTO pending_rows (id) VALUES (SLEEP(0.4))");
      const deadline = Date.now() + 3000;
      while (!(await server.query("SHOW PROCESSLIST")).some(
        row => row.Id === writer.threadId && row.State === "User sleep",
      )) {
        assert.ok(Date.now() < deadline);
        await new Promise(resolve => setTimeout(resolve, 10));
      }
      await server.query("CREATE TABLE unrelated(id INT)");
      const drop = server.query("DROP TABLE IF EXISTS pending_rows");
      const [[result]] = await Promise.all([insert, drop]);
      assert.equal(result.affectedRows, 1);
      await server.query("CREATE TABLE pending_rows(id INT)");
      assert.deepEqual(await server.query("SELECT * FROM pending_rows"), []);
    } finally { await writer.end(); }
  }, { executable: process.env.MYLITEDB_TEST_BINARY });
});

test("monitored pool reads and writes finish before graceful shutdown", async () => {
  await helpers.withServer(async s => {
    await s.query("CREATE TABLE t941(c941 INT)");
    const pool = await s.createPool({connectionLimit:2});
    const queries = Promise.all([
      pool.query("SELECT SLEEP(0.5) AS n"),
      pool.query("INSERT INTO t941 VALUES (SLEEP(0.5))"),
    ]);
    const monitor = async () => {
      for (let i = 0; i < 50; i++) {
        const active = (await s.query("SHOW FULL PROCESSLIST")).filter(r => r.Info?.includes("SLEEP("));
        if (active.length === 2) return s.stop();
        await new Promise(resolve => setTimeout(resolve, 10));
      }
      assert.fail("both pool commands should be visible");
    };
    const [[[rows], [result]]] = await Promise.all([queries, monitor()]);
    assert.equal(rows[0].n, 0);
    assert.equal(result.affectedRows, 1);
  }, { executable:process.env.MYLITEDB_TEST_BINARY, version:"8.4" });
});

test("graceful shutdown flushes application-owned pool responses", async () => {
  const { default: mysql } = await import("mysql");
  const { promisify } = await import("node:util");
  await helpers.withServer(async s => {
    await s.query("CREATE TABLE t962(c963 INT)");
    const pool = mysql.createPool({...s.connectionOptions, connectionLimit:2});
    const query = promisify(pool.query.bind(pool));
    try {
      const stopWhileBusy = async () => {
        for (let i = 0; i < 60; i++) {
          const active = (await s.query("SHOW FULL PROCESSLIST")).filter(r => r.Info?.includes("SLEEP("));
          if (active.length === 2) return s.stop();
          await new Promise(resolve => setTimeout(resolve, 10));
        }
        assert.fail("both external queries should be visible");
      };
      const [rows, result] = await Promise.all([
        query("SELECT SLEEP(0.6) AS n"),
        query("INSERT INTO t962 VALUES(SLEEP(0.6))"),
        stopWhileBusy(),
      ]);
      assert.equal(rows[0].n, 0);
      assert.equal(result.affectedRows, 1);
    } finally { await promisify(pool.end.bind(pool))(); }
  }, { executable:process.env.MYLITEDB_TEST_BINARY, version:"8.4", mysqlNativePassword:true });
});
