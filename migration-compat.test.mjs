import { test } from "node:test";
import assert from "node:assert/strict";
import { normalizeCharset, withCluster, withServer } from "mylitedb/testing";

const options = { executable: process.env.MYLITEDB_TEST_BINARY };

test("TCP profiles start at MySQL 8.4", async () => {
  await assert.rejects(withServer(async () => {}, { ...options, version: "8.0" }), /Unsupported MySQL version/);
});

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
      await c.query("CREATE TABLE fixture(id INT PRIMARY KEY, value INT)");
      await c.query("INSERT INTO fixture VALUES(1,4)");
      await c.beginTransaction();
      await c.query("SELECT * FROM fixture FOR UPDATE");
      assert.deepEqual(await server.query("SELECT trx_rows_locked FROM information_schema.innodb_trx WHERE trx_mysql_thread_id=?", [c.threadId]),
        [{ trx_rows_locked: 1 }]);
      await c.rollback();
      await c.beginTransaction();
      const [update] = await c.query("UPDATE fixture SET value=5 WHERE id=1");
      assert.equal(update.affectedRows, 1);
      const rows = await server.query(
        "SELECT p.id,p.user,p.command,t.trx_rows_locked,t.trx_tables_locked FROM information_schema.processlist p " +
        "JOIN information_schema.innodb_trx t ON p.id=t.trx_mysql_thread_id WHERE p.id=?", [c.threadId]);
      assert.deepEqual(rows, [{ id: c.threadId, user: "root", command: "Sleep", trx_rows_locked: 1, trx_tables_locked: 1 }]);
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

test("SQL_BUFFER_RESULT preserves select labels, literals and quoted identifiers", () =>
  withServer(async server => {
    const c = await server.connect();
    try {
      await c.query("CREATE TABLE t1(id INT, `SQL_BUFFER_RESULT` INT)");
      await c.query("INSERT INTO t1 VALUES(7,8),(7,9)");
      const [rows] = await c.query("SELECT SQL_BUFFER_RESULT t.id FROM t1 t");
      assert.deepEqual(rows, [{id:7}, {id:7}]);
      const [distinct] = await c.execute(
        "SELECT DISTINCT /* test */ sql_buffer_result t.id + 1 FROM t1 t WHERE id=?", [7]);
      assert.deepEqual(distinct, [{"t.id + 1":8}]);
      assert.deepEqual((await c.query(
        "SELECT `SQL_BUFFER_RESULT`, 'SQL_BUFFER_RESULT' AS label FROM t1 WHERE `SQL_BUFFER_RESULT`=8"
      ))[0], [{SQL_BUFFER_RESULT:8, label:"SQL_BUFFER_RESULT"}]);
    } finally { await c.end(); }
  }, options));

test("schema comparison queries return creation options and routine creation collation", () =>
  withServer(async server => {
    const c = await server.connect();
    try {
      await c.query("CREATE DATABASE inspect_db CHARACTER SET latin1");
      await c.query("USE inspect_db");
      await c.query("CREATE TABLE parent (id INT PRIMARY KEY) ROW_FORMAT=DYNAMIC");
      await c.query("CREATE TABLE child (id INT, CONSTRAINT fk FOREIGN KEY(id) REFERENCES parent(id))");
      await c.query("CREATE VIEW visible AS SELECT id FROM parent");
      await c.query("CREATE PROCEDURE inspect_rows() SELECT 1");
      await c.query("CREATE FUNCTION inspect_value() RETURNS INT DETERMINISTIC RETURN 2");
      await c.query("ALTER DATABASE inspect_db CHARACTER SET utf8mb4");
      const metadata = async sql => (await c.execute("SELECT SQL_BUFFER_RESULT " + sql, ["inspect_db"]))[0];
      const tables = await metadata("table_name,table_type,table_comment,engine,table_collation,create_options " +
        "FROM information_schema.tables WHERE table_schema=? ORDER BY table_name");
      assert.deepEqual(tables.map(t => [t.table_name,t.create_options]),
        [["child",""],["parent","row_format=DYNAMIC"],["visible",null]]);
      const routines = await metadata("routine_name,routine_type,definer,database_collation,routine_comment," +
        "UPPER(is_deterministic),UPPER(sql_data_access),UPPER(security_type),sql_mode " +
        "FROM information_schema.routines WHERE routine_schema=? AND routine_definition IS NOT NULL ORDER BY routine_name");
      assert.deepEqual(routines.map(r => [r.routine_type,r.database_collation]),
        [["PROCEDURE","latin1_swedish_ci"],["FUNCTION","latin1_swedish_ci"]]);
      const columns = await metadata("column_name,table_name,srs_id FROM information_schema.columns WHERE table_schema=?");
      assert.ok(columns.length >= 2 && columns.every(c => c.srs_id === null));
      const keys = await metadata("rc.constraint_name,kcu.column_name FROM information_schema.referential_constraints rc " +
        "JOIN information_schema.key_column_usage kcu ON kcu.constraint_name=rc.constraint_name " +
        "WHERE rc.constraint_schema=? ORDER BY BINARY rc.constraint_name,kcu.ordinal_position");
      assert.deepEqual(keys, [{constraint_name:"fk",column_name:"id"}]);
    } finally { await c.end(); }
  }, options));

test("TO_DAYS hash subpartitions route dates and report metadata", () =>
  withServer(async server => {
    const q = sql => server.query(sql);
    await q("CREATE TABLE calendar (d DATE) PARTITION BY RANGE (YEAR(d)) " +
      "SUBPARTITION BY HASH(TO_DAYS(d)) SUBPARTITIONS 2 (PARTITION p0 VALUES LESS THAN MAXVALUE)");
    await q("INSERT INTO calendar VALUES ('2024-01-01'),('2024-01-02'),(NULL)");
    const parts = await q("SELECT SQL_BUFFER_RESULT subpartition_name,subpartition_method,subpartition_expression,partition_comment " +
      "FROM information_schema.partitions WHERE table_schema=DATABASE() AND table_name='calendar' ORDER BY subpartition_ordinal_position");
    assert.deepEqual(parts.map(p => [p.subpartition_name,p.subpartition_method,p.subpartition_expression,p.partition_comment]),
      [["p0sp0","HASH","to_days(`d`)",""],["p0sp1","HASH","to_days(`d`)",""]]);
    for (const n of [0,1]) {
      const rows = await q("SELECT TO_DAYS(d) AS day_num FROM calendar PARTITION(p0sp" + n + ")");
      assert.equal(rows.length, 2 - n);
      for (const row of rows) assert.equal((row.day_num ?? 0) % 2, n);
    }
    const [table] = await q("SELECT create_options FROM information_schema.tables WHERE table_name='calendar'");
    assert.equal(table.create_options, "partitioned");
  }, options));

test("dirty page status and missing key columns match MySQL", () =>
  withServer(async server => {
    const q = sql => server.query(sql);
    assert.deepEqual(await q("SHOW GLOBAL STATUS LIKE 'innodb_buffer_pool_pages_dirty'"),
      [{Variable_name:"Innodb_buffer_pool_pages_dirty",Value:"0"}]);
    await q("CREATE TABLE valid(id INT)");
    for (const sql of [
      "CREATE TABLE invalid(id INT, KEY k(missing))",
      "CREATE INDEX k ON valid(missing)",
      "ALTER TABLE valid ADD UNIQUE KEY k(missing)"
    ]) await assert.rejects(q(sql), {errno:1072,sqlState:"42000",message:"Key column 'missing' doesn't exist in table"});
    await assert.rejects(q("SELECT missing FROM valid"), {errno:1054});
    await q("CREATE INDEX k ON valid(id)");
  }, options));

test("custom replication IDs agree across discovery, stop and restart", async () => {
  const nodes = [{serverId:42}, {serverId:78}];
  await withCluster(async ({primary,replicas:[r]}) => {
    assert.deepEqual(await primary.query("SELECT @@server_id AS id"), [{id:42}]);
    assert.deepEqual(await r.query("SELECT @@server_id AS id"), [{id:78}]);
    const [replica] = await primary.query("SHOW REPLICAS");
    assert.equal(replica.Server_Id, 78);
    assert.equal(replica.Source_Id, 42);
    assert.equal((await primary.query("SHOW SLAVE HOSTS"))[0].Master_Id, 42);
    await r.query("STOP SLAVE IO_THREAD");
    assert.deepEqual(await primary.query("SHOW REPLICAS"), []);
    await r.query("START SLAVE IO_THREAD");
    const [status] = await r.query("SHOW REPLICA STATUS");
    assert.equal(status.Source_Server_Id,42);
    assert.equal(status.Replica_IO_Running,"Yes");
    assert.equal((await primary.query("SHOW REPLICAS"))[0].Server_Id,78);
  }, {...options,nodes});
  await assert.rejects(withCluster(async () => {}, {...options,nodes:[{serverId:2},{serverId:2}]}), /duplicate replication serverId/);
});

test("combined sql_log_bin assignments are atomic, privileged and session-local", () =>
  withServer(async server => {
    const c = await server.connect();
    const read = async conn => (await conn.query("SELECT @@session.sql_log_bin AS logging, @@foreign_key_checks AS fk"))[0][0];
    try {
      await c.query("SET default_storage_engine='InnoDB', foreign_key_checks=0, sql_log_bin=0");
      assert.deepEqual(await read(c), {logging:0,fk:0});
      assert.deepEqual(await server.query("SELECT @@session.sql_log_bin AS logging, @@foreign_key_checks AS fk"), [{logging:1,fk:1}]);
      await assert.rejects(c.query("SET sql_log_bin=1, default_storage_engine='missing'"), {errno:1286});
      await assert.rejects(c.query("SET foreign_key_checks=1, sql_log_bin=2"), {errno:1231});
      await assert.rejects(c.query("SET foreign_key_checks=1, @@global.sql_log_bin=1"), {errno:1228});
      assert.deepEqual(await read(c), {logging:0,fk:0});
      await c.execute("SET @@session.sql_log_bin=?, foreign_key_checks=?", [true,true]);
      await c.beginTransaction();
      await assert.rejects(c.query("SET foreign_key_checks=0, sql_log_bin=0"), {errno:1694});
      assert.deepEqual(await read(c), {logging:1,fk:1});
      await c.rollback();
      await c.query("CREATE USER limited");
      await c.query("GRANT SELECT ON ddl_test.* TO limited");
      const reader = await server.connect({user:"limited", password:""});
      try {
        await assert.rejects(reader.query("SET foreign_key_checks=0, sql_log_bin=0"), {errno:1227});
        assert.deepEqual(await read(reader), {logging:1,fk:1});
      } finally { await reader.end(); }
    } finally { await c.end(); }
  }, options));

test("named date subpartitions infer and enforce a common count", () =>
  withServer(async server => {
    const head = " (d DATE) PARTITION BY RANGE(YEAR(d)) SUBPARTITION BY HASH(TO_DAYS(d)) ";
    const part = "PARTITION p0 VALUES LESS THAN MAXVALUE (SUBPARTITION s0, SUBPARTITION s1)";
    await server.query("CREATE TABLE p" + head + "(" + part + ")");
    await server.query("INSERT INTO p VALUES ('2024-01-01'),('2024-01-02')");
    for (const name of ["s0","s1"]) {
      assert.equal((await server.query("SELECT d FROM p PARTITION(" + name + ")")).length, 1);
    }
    await assert.rejects(server.query("CREATE TABLE bad" + head + "SUBPARTITIONS 3 (" + part + ")"), /count mismatch/);
    await assert.rejects(server.query("CREATE TABLE bad" + head +
      "(PARTITION early VALUES LESS THAN (2024) (SUBPARTITION one)," + part + ")"), /count mismatch/);
  }, options));

test("computed FROM_UNIXTIME returns DATETIME metadata for queries and prepared statements", () =>
  withServer(async server => {
    const c = await server.connect({timezone:"Z"});
    try {
      await c.query("CREATE TABLE stamps(j JSON)");
      const sql = "SELECT FROM_UNIXTIME(MAX(JSON_EXTRACT(j,'$.time'))/1000) AS updatedAt FROM stamps";
      assert.equal((await c.query(sql))[1][0].columnType, 12);
      await c.query("INSERT INTO stamps VALUES (?)", ['{"time":1700000000123}']);
      for (const method of ["query","execute"]) {
        const [[row],fields] = await c[method](sql);
        assert.equal(fields[0].columnType, 12);
        assert.equal(row.updatedAt.getTime(), 1700000000123);
      }
    } finally { await c.end(); }
  }, options));

test("MySQL 8.4 replica discovery, delayed application and legacy thread controls", () =>
  withCluster(async ({primary, replicas:[r]}) => {
    const status = async () => (await r.query("SHOW SLAVE STATUS"))[0];
    assert.deepEqual(await primary.query("SELECT VERSION() AS v, @@version AS n"), [{v:"8.4.10",n:"8.4.10"}]);
    assert.equal((await primary.query("SHOW MASTER STATUS")).length,1);
    assert.equal((await primary.query("SHOW SLAVE HOSTS")).length,2);
    await r.query("STOP SLAVE");
    assert.equal((await status()).Slave_SQL_Running,"No");
    await r.query("CHANGE MASTER TO MASTER_DELAY=60");
    await r.query("START SLAVE IO_THREAD, SQL_THREAD");
    await primary.query("CREATE TABLE queued(id INT)");
    const delayed = await status();
    assert.equal(delayed.Slave_IO_Running,"Yes");
    assert.equal(delayed.Slave_SQL_Running,"Yes");
    assert.ok(delayed.Seconds_Behind_Master >= 1);
    await r.query("STOP SLAVE");
    await r.query("CHANGE MASTER TO MASTER_DELAY=0");
    await r.query("START SLAVE");
    assert.deepEqual(await r.query("SELECT * FROM queued"), []);
    assert.equal((await status()).Seconds_Behind_Master,0);
    await primary.query("SET GLOBAL read_only=1");
    assert.deepEqual(await primary.query("SELECT @@global.read_only AS ro"), [{ro:1}]);
    assert.deepEqual(await primary.query("SHOW SLAVE STATUS"), []);
    assert.equal((await primary.query("SHOW REPLICAS")).length,2);
  }, {...options,version:"8.4", replicas:2}));

test("migration session lock timeout is atomic and connection-local", () =>
  withServer(async server => {
    const c = await server.connect();
    const read = async conn => (await conn.query(
      "SELECT @@session.lock_wait_timeout AS timeout_s, @@foreign_key_checks AS fk, @@sql_log_bin AS logging"
    ))[0][0];
    try {
      const initial = await read(c);
      await c.query("SET foreign_key_checks=0, lock_wait_timeout=5");
      assert.deepEqual(await read(c), {timeout_s:5, fk:0, logging:1});
      await c.query("SET default_storage_engine='InnoDB', foreign_key_checks=0, lock_wait_timeout=5, sql_log_bin=0");
      const expected = {timeout_s:5, fk:0, logging:0};
      assert.deepEqual(await read(c), expected);
      await assert.rejects(c.query("SET foreign_key_checks=1, lock_wait_timeout='bad'"), {errno:1232});
      await assert.rejects(c.query("SET lock_wait_timeout=7, sql_log_bin=2"), {errno:1231});
      assert.deepEqual(await read(c), expected);
      const other = await server.connect();
      try { assert.deepEqual(await read(other), initial); }
      finally { await other.end(); }
      await c.execute("SET @@session.lock_wait_timeout=?, foreign_key_checks=?", [8, 1]);
      assert.deepEqual(await read(c), {timeout_s:8, fk:1, logging:0});
      await c.query("SET @saved_timeout=@@lock_wait_timeout, lock_wait_timeout=-1");
      assert.equal((await c.query("SHOW WARNINGS"))[0][0].Code, 1292);
      assert.equal((await read(c)).timeout_s, 1);
      await c.query("SET LOCAL lock_wait_timeout=@saved_timeout, sql_log_bin=1");
      assert.equal((await read(c)).timeout_s, 8);
      await c.query("SET SESSION lock_wait_timeout=DEFAULT, sql_log_bin=1");
      assert.deepEqual(await read(c), initial);
    } finally { await c.end(); }
  }, options));

test("partition sizes include only the rows and indexes of each leaf", () =>
  withServer(async server => {
    const sizes = name => server.query(
      "SELECT p.data_length AS bytes_used, p.index_length AS index_bytes " +
      "FROM information_schema.partitions p WHERE p.table_name=? " +
      "ORDER BY p.partition_ordinal_position, p.subpartition_ordinal_position", [name]);
    await server.query("CREATE TABLE plain (id INT PRIMARY KEY)");
    assert.deepEqual(await sizes("plain"), [{bytes_used:16384, index_bytes:0}]);
    await server.query("CREATE TABLE buckets (id INT, payload VARCHAR(1000), KEY by_id (id)) " +
      "PARTITION BY RANGE(id) SUBPARTITION BY HASH(id) SUBPARTITIONS 2 " +
      "(PARTITION lo VALUES LESS THAN (20), PARTITION hi VALUES LESS THAN MAXVALUE)");
    await server.query("INSERT INTO buckets (id) VALUES (1),(3),(5),(7),(9),(11)");
    const rows = await sizes("buckets");
    assert.equal(rows.length, 4);
    assert.ok(rows.every(r => r.index_bytes === 16384));
    assert.deepEqual(rows.map(r => r.bytes_used), [16384,32768,16384,16384]);
    assert.deepEqual(await server.query(
      "SELECT data_length AS d, index_length AS i FROM information_schema.tables WHERE table_name='buckets'"),
      [{d:81920, i:65536}]);
  }, options));

test("combined ALTER keeps functional indexes and column collations replayable", () =>
  withServer(async server => {
    await server.query("CREATE TABLE changeset (id INT, label VARCHAR(12), KEY bump ((id+1)))");
    await server.query("INSERT INTO changeset VALUES (1, 'a')");
    await server.query("ALTER TABLE changeset DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci, " +
      "MODIFY COLUMN label VARCHAR(32) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL, " +
      "ADD COLUMN extra INT DEFAULT 3, RENAME INDEX bump TO next_id");
    assert.deepEqual(await server.query("SELECT * FROM changeset"), [{id:1,label:"a",extra:3}]);
    const ddl = async () => (await server.query("SHOW CREATE TABLE changeset"))[0]["Create Table"];
    const saved = await ddl();
    assert.match(saved, /next_id/);
    assert.match(saved, /utf8mb4_bin/i);
    await assert.rejects(server.query("ALTER TABLE changeset DROP INDEX next_id, MODIFY label TEXT COLLATE missing_ci"), {errno:1273});
    assert.equal(await ddl(), saved);
    await server.query(saved.replace("changeset", "restored"));
    assert.deepEqual(await server.query("SELECT column_name AS c, collation_name AS co FROM information_schema.columns " +
      "WHERE table_name='restored' AND column_name='label'"), [{c:"label",co:"utf8mb4_bin"}]);
    await server.query("ALTER TABLE changeset CHANGE label title VARCHAR(32) COLLATE utf8mb4_general_ci, " +
      "DROP KEY next_id, ADD KEY shifted ((id+2))");
    assert.match(await ddl(), /shifted/);
    assert.doesNotMatch(await ddl(), /next_id/);
    await server.query("ALTER TABLE changeset RENAME COLUMN id TO seq");
    assert.match((await server.query("SHOW KEYS FROM changeset WHERE Key_name='shifted'"))[0].Expression, /seq/);
    assert.deepEqual(await server.query("SELECT seq, title FROM changeset"), [{seq:1,title:"a"}]);
  }, options));

test("ALTER preserves multi-valued JSON keys and data across restart", () =>
  withServer(async server => {
    await server.query("CREATE TABLE sample (id INT, doc JSON, KEY items ((CAST(doc AS UNSIGNED ARRAY))))");
    await server.query("INSERT INTO sample VALUES (1, '[1,2,3]')");
    await server.query("ALTER TABLE sample ADD COLUMN extra INT DEFAULT 3, RENAME INDEX items TO items2");
    await server.restart();
    assert.deepEqual(await server.query("SELECT id, extra FROM sample"), [{id:1, extra:3}]);
    const [key] = await server.query("SHOW KEYS FROM sample WHERE Key_name='items2'");
    assert.equal(key.Expression, "cast(`doc` as unsigned array)");
    assert.equal(key.Cardinality, 3);
  }, options));

test("DROP PARTITION removes only the named LIST partitions and preserves indexes", () =>
  withServer(async server => {
    await server.query("CREATE TABLE pt (id INT) PARTITION BY LIST(id) (" +
      "PARTITION p0 VALUES IN (0), PARTITION p1 VALUES IN (1))");
    await server.query("INSERT INTO pt VALUES (0),(1)");
    await server.query("ALTER TABLE pt DROP PARTITION `p0`");
    assert.deepEqual(await server.query("SELECT * FROM pt"), [{id:1}]);
    await assert.rejects(server.query("INSERT INTO pt VALUES (0)"), {errno:1526});
    await assert.rejects(server.query("ALTER TABLE pt DROP PARTITION p1"), {errno:1508});
    await server.query("CREATE TABLE grp (id INT PRIMARY KEY) PARTITION BY LIST(id) PARTITIONS 3 (" +
      "PARTITION a VALUES IN (0,3), PARTITION b VALUES IN (1,4), PARTITION c VALUES IN (2,5))");
    await server.query("INSERT INTO grp VALUES (0),(1),(2),(3),(4),(5)");
    await assert.rejects(server.query("ALTER TABLE grp DROP PARTITION a, missing"), {errno:1507});
    assert.equal((await server.query("SELECT * FROM grp")).length, 6);
    await server.query("ALTER TABLE grp DROP PARTITION `A`,c");
    await server.restart();
    assert.deepEqual(await server.query("SELECT id FROM grp ORDER BY id"), [{id:1},{id:4}]);
    await assert.rejects(server.query("INSERT INTO grp VALUES (4)"), {errno:1062});
    assert.deepEqual(await server.query("SELECT partition_name AS p, partition_ordinal_position AS n " +
      "FROM information_schema.partitions WHERE table_name='grp'"), [{p:"b",n:1}]);
    const ddl = (await server.query("SHOW CREATE TABLE grp"))[0]["Create Table"];
    await server.query(ddl.replace("grp", "restored"));
  }, options));

test("ALTER COPY accepts case-sensitive latin1 and validates the character set", () =>
  withServer(async server => {
    await server.query("CREATE TABLE u (id INT, name VARCHAR(36))");
    await server.query("INSERT INTO u VALUES (1,'abc'),(2,'ABC')");
    const alter = "ALTER TABLE u ALGORITHM=COPY, MODIFY COLUMN name VARCHAR(36) ";
    await server.query(alter + "CHARACTER SET latin1 COLLATE latin1_general_cs");
    await assert.rejects(server.query(alter + "CHARACTER SET utf8mb4 COLLATE latin1_general_cs"), {errno:1253});
    await assert.rejects(server.query(alter + "CHARACTER SET latin1 COLLATE latin1_missing"), {errno:1273});
    assert.deepEqual(await server.query("SELECT id FROM u WHERE name='abc'"), [{id:1}]);
    assert.deepEqual(await server.query("SELECT character_set_name AS cs, collation_name AS co " +
      "FROM information_schema.columns WHERE table_name='u' AND column_name='name'"),
      [{cs:"latin1",co:"latin1_general_cs"}]);
  }, options));

test("DROP PARTITION checks privileges and uses the old RANGE boundaries", () =>
  withServer(async server => {
    await server.query("CREATE TABLE rangeset (id INT PRIMARY KEY) PARTITION BY RANGE(id) " +
      "SUBPARTITION BY HASH(id) SUBPARTITIONS 2 (PARTITION lo VALUES LESS THAN (10), " +
      "PARTITION mid VALUES LESS THAN (20), PARTITION hi VALUES LESS THAN MAXVALUE)");
    await server.query("INSERT INTO rangeset VALUES (1),(11),(12),(21)");
    await server.query("CREATE USER editor");
    await server.query("GRANT SELECT, ALTER ON ddl_test.* TO editor");
    const c = await server.connect({user:"editor",password:""});
    try {
      await assert.rejects(c.query("ALTER TABLE rangeset DROP PARTITION mid"), {errno:1142});
    } finally { await c.end(); }
    await assert.rejects(server.query("ALTER TABLE rangeset DROP PARTITION mid, mid"), {errno:1507});
    await server.query("ALTER TABLE rangeset DROP PARTITION mid");
    assert.deepEqual(await server.query("SELECT id FROM rangeset ORDER BY id"), [{id:1},{id:21}]);
    await server.query("INSERT INTO rangeset VALUES (11)");
    assert.deepEqual(await server.query("SELECT id FROM rangeset PARTITION(hi) ORDER BY id"), [{id:11},{id:21}]);
    await server.query("CREATE TABLE plain (id INT)");
    await assert.rejects(server.query("ALTER TABLE plain DROP PARTITION p0"), {errno:1505});
    await server.query("CREATE TABLE hashed (id INT) PARTITION BY HASH(id) PARTITIONS 2");
    await assert.rejects(server.query("ALTER TABLE hashed DROP PARTITION p0"), {errno:1512});
  }, options));

test("metadata preserves declared program names and distinguishes utf8mb4 from utf8 aliases", () =>
  withServer(async s => {
    await s.query("CREATE TABLE t931(c931 INT, c932 VARCHAR(2) PRIMARY KEY) DEFAULT CHARSET=utf8");
    await s.query("CREATE TRIGGER TICKER BEFORE INSERT ON t931 FOR EACH ROW SET NEW.c932='x'");
    await s.query("CREATE PROCEDURE MiXeD() BEGIN END");
    await s.query("CREATE FUNCTION d931.`AddOne`(i INT) RETURNS INT DETERMINISTIC RETURN i+1");
    assert.deepEqual(await s.query("SELECT TRIGGER_NAME FROM information_schema.triggers WHERE trigger_schema='d931'"),
      [{ TRIGGER_NAME: "TICKER" }]);
    assert.deepEqual(await s.query("SELECT ROUTINE_NAME,SPECIFIC_NAME FROM information_schema.routines WHERE routine_schema='d931' ORDER BY ROUTINE_NAME"),
      [{ ROUTINE_NAME: "AddOne", SPECIFIC_NAME: "AddOne" }, { ROUTINE_NAME: "MiXeD", SPECIFIC_NAME: "MiXeD" }]);
    await s.query("CALL mixed()");
    assert.deepEqual(await s.query("SELECT d931.addone(1) AS n"), [{ n: 2 }]);
    await s.query("DROP TRIGGER ticker");
    assert.deepEqual(await s.query("SELECT TRIGGER_NAME FROM information_schema.triggers WHERE trigger_schema='d931'"), []);
    const [row] = await s.query("SELECT character_set_name FROM information_schema.columns WHERE table_schema='d931' AND column_name='c932'");
    assert.equal(row.character_set_name, "utf8mb3");
    const [joined] = await s.query("SELECT c.CHARACTER_SET_NAME, t.TABLE_NAME, t.TABLE_COLLATION FROM information_schema.COLLATION_CHARACTER_SET_APPLICABILITY c JOIN information_schema.TABLES t ON c.COLLATION_NAME = t.TABLE_COLLATION WHERE t.TABLE_SCHEMA='d931'");
    assert.equal(joined.CHARACTER_SET_NAME, "utf8mb3");
    assert.equal(joined.TABLE_COLLATION, "utf8mb3_general_ci");
    assert.equal(normalizeCharset(joined.CHARACTER_SET_NAME), normalizeCharset("utf8"));
    const [key] = await s.query(
      "SELECT CASE WHEN c.CHARACTER_SET_NAME='utf8mb3' THEN 'utf8' ELSE c.CHARACTER_SET_NAME END AS cs " +
      "FROM information_schema.COLLATION_CHARACTER_SET_APPLICABILITY c JOIN information_schema.TABLES t " +
      "ON c.COLLATION_NAME=t.TABLE_COLLATION WHERE t.TABLE_SCHEMA='d931' AND t.TABLE_NAME='t931'");
    assert.equal(key.cs, "utf8");
    const validation = { utf8Alias: "utf8" };
    assert.equal(normalizeCharset(joined.CHARACTER_SET_NAME, validation), "utf8");
    assert.equal(normalizeCharset("UTF8", validation), "utf8");
    assert.equal(normalizeCharset("utf8mb4", validation), "utf8mb4");
    assert.equal(normalizeCharset(null), null);
    assert.equal(normalizeCharset(row.character_set_name), normalizeCharset("UTF8"));
    assert.notEqual(normalizeCharset(row.character_set_name), normalizeCharset("utf8mb4"));
    assert.match((await s.query("SHOW CREATE TABLE t931"))[0]["Create Table"], /DEFAULT CHARSET=utf8 /i);
  }, { ...options, database: "d931" }));

test("two replicas expose independent receiver, applier, lag and read-only source state", () =>
  withCluster(async cluster => {
    const { primary, replicas: [a, b] } = cluster;
    const status = async node => (await node.query("SHOW REPLICA STATUS"))[0];
    assert.equal((await status(a)).Seconds_Behind_Source, 0);
    await a.query("STOP REPLICA");
    await a.query("CHANGE REPLICATION SOURCE TO SOURCE_DELAY=1");
    await a.query("START REPLICA");
    for (const view of ["replication_connection_status", "replication_applier_status"]) {
      assert.deepEqual(await a.query("SELECT SERVICE_STATE FROM performance_schema." + view), [{ SERVICE_STATE: "ON" }]);
    }
    assert.equal((await primary.query("SHOW REPLICAS")).length, 2);
    await primary.query("CREATE TABLE workload(id INT)");
    await primary.query("INSERT INTO workload VALUES(1)");
    const delayed = await status(a);
    assert.equal(delayed.Replica_IO_Running, "Yes");
    assert.equal(delayed.Replica_SQL_Running, "Yes");
    assert.ok(delayed.Seconds_Behind_Source >= 1);
    assert.equal(delayed.SQL_Delay, 1);
    assert.equal(delayed.SQL_Remaining_Delay, 1);
    assert.equal((await status(b)).Seconds_Behind_Source, 0);
    await cluster.waitForReplication();
    assert.equal((await status(a)).Seconds_Behind_Source, 0);
    assert.equal((await status(a)).SQL_Remaining_Delay, null);
    assert.deepEqual(await a.query("SELECT * FROM workload"), [{ id: 1 }]);
    await primary.query("SET GLOBAL read_only=ON");
    assert.deepEqual(await primary.query("SELECT @@global.read_only AS ro"), [{ ro: 1 }]);
    assert.deepEqual(await primary.query("SHOW REPLICA STATUS"), []);
    assert.equal((await primary.query("SHOW REPLICAS")).length, 2);
  }, { ...options, version: "8.4", replicas: 2 }));

test("generated JSON column DDL is canonical and can be replayed", () =>
  withServer(async s => {
    await s.query("CREATE TABLE docs (entity JSON, entity_id VARCHAR(36) CHARACTER SET latin1 COLLATE latin1_general_cs GENERATED ALWAYS AS (entity ->> '$._id') STORED NOT NULL)");
    const ddl = async () => (await s.query("SHOW CREATE TABLE docs"))[0]["Create Table"];
    const sql = await ddl();
    assert.ok(sql.includes("`entity_id` varchar(36) CHARACTER SET latin1 COLLATE latin1_general_cs GENERATED ALWAYS AS (json_unquote(json_extract(`entity`,_utf8mb4'$._id'))) STORED NOT NULL"), sql);
    await s.query("DROP TABLE docs");
    await s.query(sql);
    assert.equal(await ddl(), sql);
    await s.query("INSERT INTO docs(entity) VALUES (?)", [JSON.stringify({_id: "abc"})]);
    assert.deepEqual(await s.query("SELECT entity_id FROM docs"), [{entity_id: "abc"}]);
  }, options));

test("trailing REMOVE PARTITIONING rebuilds keys and columns atomically", () =>
  withServer(async s => {
    await s.query("CREATE TABLE rp(id INT,k INT, PRIMARY KEY(id,k)) PARTITION BY HASH(k) PARTITIONS 2");
    await s.query("INSERT INTO rp VALUES (1,1),(1,2)");
    const alter = "ALTER TABLE rp ALGORITHM=COPY, DROP COLUMN k, DROP PRIMARY KEY, ADD PRIMARY KEY(id) REMOVE PARTITIONING";
    const ddl = async () => (await s.query("SHOW CREATE TABLE rp"))[0]["Create Table"];
    const before = await ddl();
    await assert.rejects(s.query(alter), {errno:1062});
    assert.equal(await ddl(), before);
    await s.query("DELETE FROM rp WHERE k=2");
    await s.query(alter);
    assert.doesNotMatch(await ddl(), /PARTITION/i);
    assert.match(await ddl(), /PRIMARY KEY \(`id`\)/);
    assert.deepEqual(await s.query("SELECT * FROM rp"), [{id:1}]);
  }, options));

test("routine visibility distinguishes schema readers from global metadata grants", () =>
  withServer(async s => {
    const { randomBytes } = await import("node:crypto");
    const password = randomBytes(24).toString("hex");
    await s.query("CREATE FUNCTION increment_value(i INT) RETURNS INT DETERMINISTIC RETURN i+1");
    await s.query("CREATE PROCEDURE DoWork() BEGIN END");
    await s.query("CREATE USER 'inspector'@'localhost' IDENTIFIED BY ?", [password]);
    await s.query("GRANT SELECT ON ddl_test.* TO 'inspector'@'localhost'");
    const read = async () => {
      const c = await s.connect({user:"inspector",password});
      try {
        return (await c.query("SELECT ROUTINE_NAME, ROUTINE_DEFINITION FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA='ddl_test' ORDER BY ROUTINE_NAME"))[0];
      } finally { await c.end(); }
    };
    assert.deepEqual(await read(), []);
    await assert.rejects(s.query("GRANT SHOW_ROUTINE ON ddl_test.* TO 'inspector'@'localhost'"));
    for (const right of ["SHOW_ROUTINE", "SELECT"]) {
      await s.query("GRANT " + right + " ON *.* TO 'inspector'@'localhost'");
      const rows = await read();
      assert.deepEqual(rows.map(r => r.ROUTINE_NAME), ["DoWork","increment_value"]);
      assert.ok(rows.every(r => r.ROUTINE_DEFINITION != null));
      await s.query("REVOKE " + right + " ON *.* FROM 'inspector'@'localhost'");
      assert.deepEqual(await read(), []);
    }
  }, options));

test("reciprocal replication reports both links on the read-only node", () =>
  withCluster(async ({primary, replicas:[secondary]}) => {
    assert.deepEqual(await secondary.query("SHOW REPLICAS"), []);
    await primary.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1', SOURCE_PORT=?, SOURCE_AUTO_POSITION=1", [secondary.port]);
    await primary.query("START REPLICA");
    for (const [node, id, peer] of [[primary, 31, 32], [secondary, 32, 31]]) {
      const [status] = await node.query("SHOW REPLICA STATUS");
      const [child] = await node.query("SHOW REPLICAS");
      assert.equal(child.Server_Id, peer);
      assert.equal(child.Source_Id, id);
      assert.equal(status.Source_Server_Id, peer);
      assert.equal(status.Replica_IO_Running, "Yes");
    }
    assert.deepEqual(await secondary.query("SELECT @@server_id AS id, @@read_only AS ro"), [{id:32,ro:1}]);
  }, {...options, nodes:[{serverId:31},{serverId:32}]}));

test("schema grants allow index discovery and filtered key lookups", () =>
  withServer(async s => {
    const { randomBytes } = await import("node:crypto");
    await s.query("CREATE TABLE sample_items(id INT PRIMARY KEY, payload JSON NOT NULL)");
    await s.query("INSERT INTO sample_items VALUES(1, '{}')");
    for (const [user, grant] of [["sample_reader", "SELECT"], ["sample_writer", "ALL PRIVILEGES"]]) {
      const password = randomBytes(24).toString("hex");
      await s.query("CREATE USER ?@'%' IDENTIFIED BY ?", [user, password]);
      await s.query("GRANT " + grant + " ON ddl_test.* TO ?@'%'", [user]);
      const c = await s.connect({user, password});
      try {
        await c.query("USE ddl_test");
        for (const sql of ["SHOW KEYS FROM sample_items", "SHOW INDEX FROM sample_items",
          "SHOW INDEXES IN sample_items WHERE Key_name='PRIMARY'"]) {
          const [rows] = await c.query(sql);
          assert.equal(rows.length, 1);
          const r = rows[0];
          assert.deepEqual([r.Table, r.Non_unique, r.Key_name, r.Seq_in_index, r.Column_name, r.Index_type, r.Expression],
            ["sample_items", 0, "PRIMARY", 1, "id", "BTREE", null]);
        }
        const sql = "SHOW KEYS FROM sample_items WHERE Key_name=? AND Column_name IS NULL";
        assert.deepEqual((await c.execute(sql, ["PRIMARY"]))[0], []);
      } finally { await c.end(); }
    }
  }, options));

test("column grants expose ordinary index parts without exposing values or expressions", () =>
  withServer(async s => {
    const { randomBytes } = await import("node:crypto");
    const password = randomBytes(24).toString("hex");
    await s.query("CREATE TABLE partial_items(id INT PRIMARY KEY, v INT, KEY by_v(v), INDEX by_expr ((v+1)))");
    await s.query("CREATE TABLE other_items(id INT PRIMARY KEY)");
    await s.query("CREATE USER 'limited_reader'@'%' IDENTIFIED BY ?", [password]);
    await s.query("GRANT SELECT(id) ON ddl_test.partial_items TO 'limited_reader'@'%'");
    const c = await s.connect({user:"limited_reader", password});
    try {
      for (const target of ["other_items", "missing_items"]) {
        await assert.rejects(c.query("SHOW INDEX FROM " + target + " WHERE Key_name='PRIMARY'"), {errno:1142});
      }
      const [rows] = await c.query("SHOW KEYS FROM partial_items");
      assert.deepEqual(rows.map(r => r.Key_name).sort(), ["PRIMARY", "by_v"]);
      await assert.rejects(c.query("SELECT v FROM partial_items"), {errno:1143});
      await assert.rejects(c.query("UPDATE partial_items SET v=1"), {errno:1142});
      const [stats] = await c.query("SELECT INDEX_NAME FROM information_schema.STATISTICS WHERE TABLE_SCHEMA='ddl_test'");
      assert.deepEqual(stats.map(r => r.INDEX_NAME).sort(), ["PRIMARY", "by_v"]);
      await s.query("GRANT SELECT ON ddl_test.partial_items TO 'limited_reader'@'%'");
      const [expressions] = await c.query("SHOW INDEX FROM partial_items WHERE Column_name IS NULL");
      assert.deepEqual(expressions.map(r => r.Key_name), ["by_expr"]);
      await s.query("REVOKE SELECT ON ddl_test.partial_items FROM 'limited_reader'@'%'");
      await assert.rejects(c.query("SHOW INDEX FROM partial_items WHERE Column_name IS NULL"), {errno:1142});
    } finally { await c.end(); }
  }, options));

test("qualified index discovery checks the requested schema even without a default", () =>
  withServer(async s => {
    const { randomBytes } = await import("node:crypto");
    const password = randomBytes(24).toString("hex");
    await s.query("CREATE DATABASE db731");
    for (const db of ["db731", "ddl_test"]) {
      await s.query("CREATE TABLE " + db + ".t731(c731 INT PRIMARY KEY, c732 INT, KEY k731(c732))");
    }
    await s.query("CREATE USER 'u731'@'%' IDENTIFIED BY ?", [password]);
    const connect = () => s.connect({user:"u731", password, database:undefined});
    const denial = {errno:1142, sqlState:"42000", code:"ER_TABLEACCESS_DENIED_ERROR",
      sqlMessage:"SELECT command denied to user 'u731'@'localhost' for table 't731'"};
    const denied = await connect();
    try {
      await assert.rejects(denied.query("SHOW KEYS FROM db731.t731"), denial);
    } finally { await denied.end(); }
    await s.query("GRANT SELECT ON db731.t731 TO 'u731'@'%'");
    const c = await connect();
    try {
      for (const kind of ["KEYS", "INDEX", "INDEXES"]) {
        const sql = "SHOW " + kind + " FROM ";
        const [rows] = await c.query(sql + "db731.t731");
        assert.deepEqual(rows.map(r => r.Key_name).sort(), ["PRIMARY", "k731"]);
        assert.deepEqual((await c.query(sql + "t731 IN db731"))[0], rows);
        const [filtered] = await c.execute(sql + "`db731`.`t731` WHERE Key_name=?", ["k731"]);
        assert.deepEqual(filtered.map(r => r.Column_name), ["c732"]);
        await assert.rejects(c.query(sql + "ddl_test.t731"), denial);
      }
      await c.query("USE db731");
      assert.deepEqual((await c.query("SHOW KEYS FROM t731"))[0],
        (await c.query("SHOW KEYS FROM db731.t731"))[0]);
      await assert.rejects(c.query("SHOW KEYS FROM t731 FROM ddl_test"), denial);
      await assert.rejects(c.query("INSERT INTO t731 VALUES(1,2)"), {errno:1142});
    } finally { await c.end(); }
  }, options));

test("functional array metadata preserves JSON path case and canonicalizes casts", () =>
  withServer(async s => {
    for (const [i, [input, output]] of [
      ["SIGNED","signed"], ["CHAR(36)","char(36)"], ["DECIMAL(32)","decimal(32, 0)"],
      ["DECIMAL","decimal(10, 0)"], ["DECIMAL(12,3)","decimal(12, 3)"]
    ].entries()) {
      const t = "t740_" + i;
      await s.query("CREATE TABLE " + t + " (c740 JSON, KEY k740 ((CAST(" +
        "JSON_EXTRACT(JSON_EXTRACT(c740,'$.A740'),'$.B740[*]') AS " + input + " ARRAY))))");
      const expected = "cast(json_extract(json_extract(`c740`,_utf8mb4'$.A740'),_utf8mb4'$.B740[*]') as " + output + " array)";
      const [part] = await s.query("SHOW KEYS FROM ddl_test." + t + " WHERE Key_name='k740' AND Column_name IS NULL");
      assert.equal(part.Expression, expected);
      const [stat] = await s.query("SELECT EXPRESSION FROM information_schema.STATISTICS WHERE TABLE_NAME=?", [t]);
      assert.equal(stat.EXPRESSION, expected);
    }
  }, options));

test("SHOW CREATE makes implicit virtual storage explicit and replayable", () =>
  withServer(async s => {
    await s.query("CREATE TABLE t801(c801 JSON, c802 VARCHAR(100) GENERATED ALWAYS AS (c801 ->> '$.F801'), c803 INT AS (1) VIRTUAL)");
    const ddl = (await s.query("SHOW CREATE TABLE t801"))[0]["Create Table"];
    assert.ok(ddl.includes("`c802` varchar(100) GENERATED ALWAYS AS (json_unquote(json_extract(`c801`,_utf8mb4'$.F801'))) VIRTUAL"), ddl);
    assert.equal(ddl.match(/\bVIRTUAL\b/g)?.length, 2);
    await s.query("DROP TABLE t801");
    await s.query(ddl);
    assert.equal((await s.query("SHOW CREATE TABLE t801"))[0]["Create Table"], ddl);
  }, options));

test("JSON extraction binds before arithmetic in stored partition keys and queries", () =>
  withServer(async s => {
    await s.query(`CREATE TABLE t811(c811 JSON, c812 TINYINT UNSIGNED
      GENERATED ALWAYS AS (MOD(FLOOR(c811 -> '$.F811' / 86400000),5)) STORED NOT NULL)
      PARTITION BY LIST(c812) (PARTITION p810 VALUES IN (0), PARTITION p811 VALUES IN (1))`);
    await s.query(`INSERT INTO t811(c811) VALUES ('{"F811":86400000}')`);
    assert.deepEqual(await s.query("SELECT c812 FROM t811"), [{c812:1}]);
    const ddl = (await s.query("SHOW CREATE TABLE t811"))[0]["Create Table"];
    assert.ok(ddl.includes("json_extract(`c811`,_utf8mb4'$.F811') / 86400000"), ddl);
    assert.ok(ddl.includes("STORED NOT NULL"), ddl);
    const [r] = await s.query(`SELECT 2 * c811 -> '$.F811' + 3 AS c813,
      c811 ->> '$.F811' / 2 AS c814 FROM t811`);
    assert.equal(Number(r.c813), 172800003);
    assert.equal(Number(r.c814), 43200000);
  }, options));

test("zero-match scans retain locks only at stronger isolation levels", () =>
  withServer(async s => {
    await s.query("CREATE TABLE t961(c961 INT, c962 INT)");
    await s.query("INSERT INTO t961(c962) VALUES (6)");
    const writer = await s.connect();
    try {
      await s.query("SET SESSION innodb_lock_wait_timeout=1");
      for (const [isolation, count] of [["REPEATABLE READ", 1], ["READ COMMITTED", 0]]) {
        await writer.query("SET SESSION TRANSACTION ISOLATION LEVEL " + isolation);
        await writer.beginTransaction();
        const [result] = await writer.query("UPDATE t961 SET c962=8 WHERE c961=7");
        assert.equal(result.affectedRows, 0);
        const rows = await s.query(
          "SELECT trx_rows_locked, trx_tables_locked, trx_rows_modified FROM information_schema.innodb_trx " +
          "JOIN information_schema.processlist ON id=trx_mysql_thread_id WHERE command='Sleep' AND id=?",
          [writer.threadId]);
        assert.deepEqual(rows, [{trx_rows_locked:count, trx_tables_locked:count, trx_rows_modified:0}]);
        if (count) {
          await assert.rejects(s.query("SELECT * FROM t961 FOR UPDATE NOWAIT"), {errno:3572});
          await assert.rejects(s.query("INSERT INTO t961 VALUES (7,9)"), {errno:1205});
        } else {
          assert.equal((await s.query("SELECT * FROM t961 FOR UPDATE NOWAIT")).length, 1);
        }
        await writer.rollback();
        assert.equal((await s.query("SELECT * FROM t961 FOR UPDATE NOWAIT")).length, 1);
      }
      await s.query("INSERT INTO t961 VALUES (7,9)");
      assert.deepEqual(await s.query("SELECT c962 FROM t961 ORDER BY c962"), [{c962:6},{c962:9}]);
    } finally { await writer.end(); }
  }, { ...options, version: "8.4" }));

test("creating a schema preserves idle scan locks and survives a concurrent commit", () =>
  withServer(async s => {
    const writer = await s.connect();
    const creator = await s.connect();
    try {
      await writer.query("CREATE TABLE t971(c971 INT, c972 INT)");
      await writer.query("INSERT INTO t971(c972) VALUES (7)");
      await writer.beginTransaction();
      const [miss] = await writer.query("UPDATE t971 SET c972=8 WHERE c971=3");
      assert.equal(miss.affectedRows, 0);
      const locks = () => s.query(
        "SELECT trx_rows_locked, trx_tables_locked FROM information_schema.innodb_trx WHERE trx_mysql_thread_id=?",
        [writer.threadId]);
      const expected = [{trx_rows_locked:1, trx_tables_locked:1}];
      assert.deepEqual(await locks(), expected);
      const [created] = await creator.query("CREATE DATABASE IF NOT EXISTS d971 DEFAULT CHARACTER SET latin1");
      assert.equal(created.affectedRows, 1);
      assert.deepEqual(await locks(), expected);
      await assert.rejects(s.query("SELECT * FROM t971 FOR UPDATE NOWAIT"), {errno:3572});
      await writer.query("UPDATE t971 SET c972=9 WHERE c972=7");
      await creator.query("CREATE DATABASE d972");
      await writer.commit();
      assert.deepEqual(await locks(), []);
      assert.deepEqual(await s.query("SELECT c972 FROM t971"), [{c972:9}]);
      await s.query("USE d972");
      await s.query("USE d971");
      assert.deepEqual(await s.query(
        "SELECT DEFAULT_CHARACTER_SET_NAME FROM information_schema.schemata WHERE schema_name='d971'"),
        [{DEFAULT_CHARACTER_SET_NAME:"latin1"}]);
    } finally {
      await writer.end();
      await creator.end();
    }
  }, { ...options, version:"8.4" }));

test("replica cleanup can drop unrelated schemas while an idle scan holds locks", () =>
  withCluster(async cluster => {
    const {primary, replicas:[replica]} = cluster;
    await primary.query("CREATE DATABASE d981");
    await primary.query("CREATE TABLE d981.t981(c981 INT, c982 INT)");
    await primary.query("INSERT INTO d981.t981(c982) VALUES(7)");
    await primary.query("CREATE DATABASE d982");
    await primary.query("CREATE TABLE d982.t981(c981 INT)");
    await cluster.waitForReplication();
    await replica.query("STOP REPLICA");
    await replica.query("SET GLOBAL read_only=OFF");
    const writer = await replica.connect();
    const cleanup = await replica.connect();
    try {
      await writer.beginTransaction();
      const [miss] = await writer.query("UPDATE d981.t981 SET c982=9 WHERE c981=5");
      assert.equal(miss.affectedRows, 0);
      const locks = () => replica.query(
        "SELECT trx_rows_locked FROM information_schema.innodb_trx WHERE trx_mysql_thread_id=?",
        [writer.threadId]);
      assert.deepEqual(await locks(), [{trx_rows_locked:1}]);
      await cleanup.query("CREATE DATABASE IF NOT EXISTS d983");
      const [{g}] = await primary.query("SELECT @@global.gtid_executed AS g");
      const [[{delta}]] = await cleanup.query("SELECT GTID_SUBTRACT(@@global.gtid_executed, ?) AS delta", [g]);
      assert.ok(delta);
      await cleanup.query("DROP DATABASE IF EXISTS d983");
      await cleanup.query("DROP DATABASE IF EXISTS d983");
      await writer.query("UPDATE d981.t981 SET c982=9 WHERE c982=7");
      await cleanup.query("DROP DATABASE d982");
      await cleanup.query("SET SESSION lock_wait_timeout=1");
      await assert.rejects(cleanup.query("DROP DATABASE d981"), {errno:1205});
      assert.deepEqual(await locks(), [{trx_rows_locked:1}]);
      await writer.commit();
      assert.deepEqual(await replica.query("SELECT c982 FROM d981.t981"), [{c982:9}]);
      for (const db of ["d982","d983"]) {
        assert.deepEqual(await replica.query("SHOW DATABASES LIKE '" + db + "'"), []);
      }
      await cleanup.query("DROP DATABASE d981");
    } finally {
      await writer.end();
      await cleanup.end();
    }
  }, { ...options, version:"8.4", replicas:1 }));

test("direct and cluster monitors see lag before the configured delay expires", () =>
  withCluster(async cluster => {
    const {primary, replicas:[replica]} = cluster;
    const direct = await replica.connect();
    try {
      await replica.query("STOP REPLICA");
      await replica.query("CHANGE REPLICATION SOURCE TO SOURCE_DELAY=3");
      await replica.query("START REPLICA");
      await primary.query("CREATE TABLE t984(c984 INT)");
      await new Promise(resolve => setTimeout(resolve, 1000));
      const status = async () => {
        const [[row]] = await direct.query("SHOW REPLICA STATUS");
        return [row, (await replica.query("SHOW REPLICA STATUS"))[0]];
      };
      for (const row of await status()) {
        assert.equal(row.SQL_Delay, 3);
        assert.ok(row.Seconds_Behind_Source >= 1);
        assert.ok(row.SQL_Remaining_Delay > 0);
      }
      assert.deepEqual(await replica.query("SHOW TABLES LIKE 't984'"), []);
      await cluster.waitForReplication({timeout:8000});
      for (const row of await status()) {
        assert.equal(row.SQL_Delay, 3);
        assert.equal(row.Seconds_Behind_Source, 0);
        assert.equal(row.SQL_Remaining_Delay, null);
      }
      assert.equal((await replica.query("SHOW TABLES LIKE 't984'")).length, 1);
    } finally { await direct.end(); }
  }, { ...options, version:"8.4", replicas:1 }));
