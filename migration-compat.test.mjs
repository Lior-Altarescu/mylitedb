import { test } from "node:test";
import assert from "node:assert/strict";
import { withCluster, withServer } from "mylitedb/testing";

const options = { executable: process.env.MYLITEDB_TEST_BINARY };

test("Skeema settings are atomic, scoped and inherited by new sessions", () =>
  withServer(async server => {
    const a = await server.connect();
    const b = await server.connect();
    const read = async c => (await c.query(
      "SELECT @@information_schema_stats_expiry AS ttl, @@global.information_schema_stats_expiry AS base"
    ))[0][0];
    try {
      await a.query("SET default_storage_engine='InnoDB', foreign_key_checks=0, information_schema_stats_expiry=0");
      assert.deepEqual(await read(a), { ttl: 0, base: 86400 });
      assert.deepEqual(await read(b), { ttl: 86400, base: 86400 });
      await assert.rejects(a.query("SET information_schema_stats_expiry=60, default_storage_engine='invalid'"), { errno: 1286 });
      await assert.rejects(a.query("SET information_schema_stats_expiry='invalid'"), { errno: 1232 });
      assert.equal((await read(a)).ttl, 0);
      await a.query("SET GLOBAL information_schema_stats_expiry=45");
      assert.deepEqual(await read(b), { ttl: 86400, base: 45 });
      const c = await server.connect();
      try {
        assert.deepEqual(await read(c), { ttl: 45, base: 45 });
      } finally { await c.end(); }
      await a.query("SET SESSION information_schema_stats_expiry=DEFAULT");
      assert.equal((await read(a)).ttl, 45);
      await a.execute("SET information_schema_stats_expiry=?", [1]);
      assert.equal((await a.query("SHOW VARIABLES LIKE 'information_schema_stats_expiry'"))[0][0].Value, "1");
      await a.query("SET information_schema_stats_expiry=-1");
      assert.equal((await read(a)).ttl, 0);
    } finally { await a.end(); await b.end(); }
  }, options));

test("explicit processlist names, joins and sleeping lock holders", () =>
  withServer(async server => {
    const c = await server.connect();
    try {
      await c.query("CREATE TABLE fixture(id INT PRIMARY KEY)");
      await c.query("INSERT INTO fixture VALUES(1)");
      await c.beginTransaction();
      await c.query("SELECT * FROM fixture FOR UPDATE");
      const rows = await server.query(
        "SELECT p.id,p.user,p.command,t.trx_rows_locked FROM information_schema.processlist p " +
        "JOIN information_schema.innodb_trx t ON p.id=t.trx_mysql_thread_id WHERE p.id=?", [c.threadId]);
      assert.deepEqual(rows, [{ id: c.threadId, user: "root", command: "Sleep", trx_rows_locked: 1 }]);
      const [self] = await c.execute("SELECT iD, USER AS owner FROM information_schema.processlist WHERE id=?", [c.threadId]);
      assert.deepEqual(self, [{ iD: c.threadId, owner: "root" }]);
      await c.rollback();
      assert.equal((await server.query("SELECT * FROM information_schema.innodb_trx")).length, 0);
    } finally { await c.end(); }
  }, options));

test("DDL failures have MySQL numbers and do not create partial objects", () =>
  withServer(async server => {
    const q = sql => server.query(sql);
    await assert.rejects(q("select 1; select 2"), {errno: 1064, sqlState: "42000", message: /near 'select 2' at line 1/});
    await assert.rejects(q("select 1; select 'private fixture'"), error =>
      error.errno === 1064 && !error.sqlMessage.includes("private fixture"));
    await assert.rejects(q("CREATE DATABASE ddl_test"), {errno: 1007, message: /Can't create database 'ddl_test'; database exists/});
    await assert.rejects(q("CREATE TABLE bad(id INT NULL PRIMARY KEY)"), {errno: 1171});
    await assert.rejects(q("CREATE TABLE bad(id INT) CHARSET=badcharset"), {errno: 1115});
    await assert.rejects(q("CREATE TABLE bad(id VARCHAR(10) CHARACTER SET badcharset)"), {errno: 1115});
    assert.deepEqual(await q("SHOW TABLES"), []);
    assert.ok(Number((await q("SHOW GLOBAL STATUS LIKE 'Queries'"))[0].Value) > 0);
  }, options));

test("schema tools can inspect trigger, routine and charset metadata", () =>
  withServer(async server => {
    const q = sql => server.query(sql);
    await q("CREATE TABLE test(id INT) DEFAULT CHARSET=latin1");
    await q("CREATE TRIGGER tr BEFORE INSERT ON test FOR EACH ROW SET NEW.id=1");
    await q("CREATE PROCEDURE p() SELECT 1");
    await q("CREATE FUNCTION f() RETURNS INT DETERMINISTIC RETURN 1");
    const [trigger] = await q("SELECT trigger_name,action_statement FROM information_schema.TRIGGERS WHERE event_object_schema=DATABASE()");
    assert.equal(trigger.trigger_name, "tr");
    assert.match(trigger.action_statement, /SET NEW/);
    const routines = await q("SELECT routine_name,routine_type,data_type,routine_definition FROM information_schema.ROUTINES WHERE routine_schema=DATABASE() ORDER BY routine_name");
    assert.deepEqual(routines.map(r => [r.routine_name, r.routine_type, r.data_type, r.routine_definition]),
      [["f", "FUNCTION", "int", "RETURN 1"], ["p", "PROCEDURE", "", "SELECT 1"]]);
    assert.deepEqual(await q("SELECT table_name,table_collation FROM information_schema.TABLES WHERE table_schema=DATABASE()"),
      [{ table_name: "test", table_collation: "latin1_swedish_ci" }]);
    await q("CREATE TABLE legacy(id INT) DEFAULT CHARSET=latin2");
    assert.deepEqual(await q("SELECT table_collation FROM information_schema.TABLES WHERE table_name='legacy'"),
      [{ table_collation: "latin2_general_ci" }]);
    assert.deepEqual(await q("SELECT * FROM TEST"), []);
    await assert.rejects(q("DELETE FROM TEST"), {errno: 1146});
    await q("CREATE TABLE Test(id INT)");
    await assert.rejects(q("SELECT * FROM TEST"), {errno: 1146});
  }, options));

test("date partitions and nested JSON timestamp aggregates", () =>
  withServer(async server => {
    const c = await server.connect({dateStrings:true});
    try {
      await c.query("CREATE TABLE events(d DATE, j JSON) PARTITION BY RANGE (TO_DAYS(d)) " +
        "(PARTITION old_rows VALUES LESS THAN (TO_DAYS('2024-01-01')), PARTITION recent VALUES LESS THAN MAXVALUE)");
      const sql = "SELECT FROM_UNIXTIME(MAX(JSON_EXTRACT(j,'$.time'))/1000) AS last_seen FROM events";
      assert.deepEqual((await c.query(sql))[0], [{ last_seen: null }]);
      await c.query("INSERT INTO events VALUES('2023-12-31',?),('2024-01-01',?)", ['{"time":999}', '{"time":1700000000123}']);
      assert.deepEqual((await c.query(sql))[0], [{ last_seen: "2023-11-14 22:13:20.123000" }]);
      assert.deepEqual((await c.query("SELECT d FROM events PARTITION(recent)"))[0], [{ d:"2024-01-01" }]);
    } finally { await c.end(); }
  }, options));

test("legacy replication control, active backlog and read-only primary", () =>
  withCluster(async ({primary, replicas:[r]}) => {
    await r.setReplicationLag(30000);
    await primary.query("CREATE TABLE changes(id INT)");
    const [modern] = await r.query("SHOW REPLICA STATUS");
    assert.ok(modern.Seconds_Behind_Source >= 1);
    const [legacy] = await r.query("SHOW SLAVE STATUS");
    assert.ok(legacy.Seconds_Behind_Master >= 1);
    await r.query("STOP SLAVE SQL_THREAD FOR CHANNEL ''");
    assert.equal((await r.query("SHOW REPLICA STATUS"))[0].Replica_SQL_Running, "No");
    await r.setReplicationLag(0);
    await r.query("START SLAVE SQL_THREAD");
    await primary.query("SET GLOBAL read_only=ON");
    assert.deepEqual(await primary.query("SELECT @@read_only AS ro"), [{ ro: 1 }]);
  }, options));

test("routine metadata and case fallback respect grants", () =>
  withServer(async server => {
    const { randomBytes } = await import("node:crypto");
    const password = randomBytes(24).toString("hex");
    await server.query("CREATE TABLE restricted(id INT)");
    await server.query("CREATE PROCEDURE demo() SELECT 1");
    await server.query("CREATE USER 'caller'@'localhost' IDENTIFIED BY ?", [password]);
    await server.query("GRANT EXECUTE ON PROCEDURE ddl_test.demo TO 'caller'@'localhost'");
    const c = await server.connect({user: "caller", password});
    try {
      const [rows] = await c.query("SELECT routine_name,routine_definition FROM information_schema.routines WHERE routine_name='demo'");
      assert.deepEqual(rows, [{routine_name:"demo", routine_definition:null}]);
      await assert.rejects(c.query("SELECT * FROM RESTRICTED"), {errno:1142});
      await assert.rejects(c.query("SET GLOBAL information_schema_stats_expiry=1"), {errno:1227});
    } finally { await c.end(); }
  }, options));
