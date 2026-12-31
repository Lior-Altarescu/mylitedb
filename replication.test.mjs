import { test } from "node:test";
import assert from "node:assert/strict";
import { MyLiteDBServer } from "mylitedb/server";
import { isReadOnlyCoPrimary, withCluster, withServer } from "mylitedb/testing";
const executable = process.env.MYLITEDB_TEST_BINARY;
const start = (alias, extra) => MyLiteDBServer.start({executable, alias, ...extra});

async function replicationUser(server) {
  await server.query("CREATE USER 'repl'@'%' IDENTIFIED BY 'fixture'");
  await server.query("GRANT REPLICATION SLAVE ON *.* TO 'repl'@'%'");
}

async function follow(replica, source, password = "fixture") {
  await replica.query(
    "CHANGE REPLICATION SOURCE TO SOURCE_HOST=?, SOURCE_PORT=?, SOURCE_USER='repl', SOURCE_PASSWORD=?, SOURCE_AUTO_POSITION=1",
    [source.getHost(), source.advertisedPort, password],
  );
  await replica.startReplication();
}

test("independent servers bootstrap and follow a chain with their own credentials", async (t) => {
  const [a, b, c] = await Promise.all([start("mysql-primary"), start("middle"), start()]);
  t.after(() => Promise.all([a.stop(), b.stop(), c.stop()]));
  await assert.rejects(start("MYSQL-PRIMARY"), /duplicate/i);
  await replicationUser(a);
  await a.query("CREATE TABLE item(id INT PRIMARY KEY)");
  await a.query("INSERT INTO item VALUES (1)");
  await assert.rejects(follow(b, a, "wrong"), { errno: 1045 });
  await assert.rejects(b.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='mysql-primary'"), {errno:1045});
  await follow(b, a);
  await follow(c, b);
  const [status] = await b.query("SHOW REPLICA STATUS");
  assert.equal(status.Source_Host, "mysql-primary");
  assert.equal(status.Source_Port, 3306);
  assert.equal((await a.query("SHOW REPLICAS"))[0].Host, "middle");
  assert.deepEqual(await c.query("SELECT * FROM item"), [{id:1}]);
  await a.query("INSERT INTO item VALUES (2)");
  assert.deepEqual(await c.query("SELECT * FROM item ORDER BY id"), [{id:1},{id:2}]);
  await assert.rejects(b.connect({password:a.getPassword()}),{errno:1045});
  const fresh = await b.connect();
  await fresh.end();
  await a.stop();
  assert.equal(a.online, false);
  await b.query("INSERT INTO item VALUES (3)");
  assert.deepEqual(await c.query("SELECT id FROM item WHERE id=3"), [{id:3}]);
  await assert.rejects(a.connect(), /stopped/i);
});

test("loopback source by port, RESET MASTER and bidirectional replication", async (t) => {
  const [a,b] = await Promise.all([start(undefined, {version:"8.4"}),start()]);
  t.after(() => Promise.all([a.stop(), b.stop()]));
  for (const [i,server] of [a,b].entries()) {
    await replicationUser(server);
    assert.ok((await server.query("SHOW BINARY LOG STATUS"))[0].Executed_Gtid_Set);
    await server.query(i ? "RESET BINARY LOGS AND GTIDS" : "RESET MASTER");
    const [status] = await server.query("SHOW BINARY LOG STATUS");
    assert.equal(status.Position, 158);
    assert.equal(status.Executed_Gtid_Set, "");
    assert.deepEqual(await server.query("SELECT @@global.gtid_executed AS e, @@global.gtid_purged AS p"), [{e:"",p:""}]);
  }
  await follow(a,b);
  await follow(b,a);
  await a.query("CREATE TABLE dual_write(k INT)");
  await b.query("INSERT INTO dual_write VALUES (42)");
  assert.deepEqual(await a.query("SELECT * FROM dual_write"), [{k:42}]);
  await assert.rejects(a.query("RESET MASTER"), {errno:3081});
});

test("cluster aliases survive promotion, support explicit ports and never resolve arbitrary hosts", async () => {
  await withCluster(async (cluster) => {
    const [a,b,c] = cluster.nodes;
    assert.deepEqual(cluster.nodes.map(n=>n.getHost()),["alpha","beta","gamma"]);
    assert.equal(a.connectionOptions.host,"127.0.0.1");
    await c.stopReplication();
    await assert.rejects(c.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='external.example',SOURCE_PORT=?", [a.port]), {errno:1200});
    await assert.rejects(c.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='beta',SOURCE_PORT=3306"),{errno:1200});
    await c.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='beta',SOURCE_PORT=3307");
    await c.startReplication();
    await a.query("CREATE TABLE table1 (i INT)");
    await cluster.waitForReplication();
    await cluster.promote(0);
    for (const replica of [a,c]) {
      const [s] = await replica.query("SHOW REPLICA STATUS");
      assert.equal(s.Source_Host,"beta");
      assert.equal(s.Source_Port,3307);
    }
    assert.equal(b, cluster.primary);
  },{executable,nodes:[{alias:"alpha"},{alias:"beta",advertisedPort:3307},{alias:"gamma"}]});
});

test("an ordinary session cannot clear the server log", async () => withServer(async s=>{
  await s.query("CREATE USER 'limited'@'%' IDENTIFIED BY 'pw'");
  await s.query("GRANT SELECT ON *.* TO 'limited'@'%'");
  const c=await s.connect({user:"limited",password:"pw"});
  try { await assert.rejects(c.query("RESET BINARY LOGS AND GTIDS"), {errno:1227}); }
  finally { await c.end(); }
},{executable}));

test("stopping one server releases its port and alias before stop resolves", async (t) => {
  const keeper = await start("keeper");
  t.after(() => keeper.stop());
  const first = await start("reusable");
  t.after(() => first.stop());
  await first.query("CREATE TABLE old_state(i INT)");
  const { port } = first;
  await first.stop();
  const replacement = await start("reusable", { port });
  t.after(() => replacement.stop());
  assert.equal(replacement.port, port);
  assert.deepEqual(await replacement.query("SHOW TABLES"), []);
  assert.deepEqual(await keeper.query("SELECT 1 AS n"), [{ n: 1 }]);
});

test("a cluster detects a one-sided log reset and resumes after both histories reset", async () => {
  await withCluster(async ({ primary, replicas: [replica] }) => {
    await primary.query("CREATE TABLE retained(i INT)");
    await replica.stopReplication();
    await primary.query("RESET BINARY LOGS AND GTIDS");
    await replica.startReplication();
    const [status] = await replica.query("SHOW REPLICA STATUS");
    assert.equal(status.Replica_SQL_Running, "No");
    await replica.stopReplication();
    await replica.query("RESET BINARY LOGS AND GTIDS");
    await replica.startReplication();
    await primary.query("INSERT INTO retained VALUES (8)");
    assert.deepEqual(await replica.query("SELECT * FROM retained"), [{ i: 8 }]);
  }, { executable });
});

test("independent replicas can reparent by alias after their primary stops", async (t) => {
  const [source, next, leaf] = await Promise.all([
    start("source"), start("next"), start("leaf"),
  ]);
  t.after(() => Promise.all([source.stop(), next.stop(), leaf.stop()]));
  await replicationUser(source);
  await follow(next, source);
  await follow(leaf, source);
  await source.query("CREATE TABLE failover(id INT)");
  await source.stop();
  await assert.rejects(follow(leaf, source), { errno: 1200 });
  await follow(leaf, next);
  await next.query("INSERT INTO failover VALUES (42)");
  assert.deepEqual(await leaf.query("SELECT * FROM failover"), [{ id: 42 }]);
  assert.equal((await leaf.query("SHOW REPLICA STATUS"))[0].Source_Host, "next");
});

test("named channels preserve source configuration across RESET and isolate the default channel", async () => {
  await withCluster(async ({ primary, replicas: [replica] }) => {
    const client = await replica.connect();
    const query = async sql => (await client.query(sql))[0];
    try {
      await query("STOP REPLICA FOR CHANNEL ''");
      await query("RESET REPLICA ALL FOR CHANNEL ''");
      const change = "CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1', SOURCE_PORT=" +
        primary.port + ", SOURCE_AUTO_POSITION=1, SOURCE_DELAY=5 FOR CHANNEL ";
      await assert.rejects(query(change + "'" + "x".repeat(65) + "'"), { errno: 3076 });
      await assert.rejects(query(change + "'group_replication_applier'"), { errno: 3139 });
      await query(change + "'East'");
      await query(change + "'West'");
      assert.deepEqual((await query("SHOW REPLICA STATUS")).map(r=>r.Channel_Name).sort(), ["east","west"]);
      await assert.rejects(query("CHANGE REPLICATION SOURCE TO SOURCE_DELAY=0"), {errno:3079});
      await query("STOP REPLICA");
      assert.deepEqual((await query("SHOW WARNINGS")).map(r=>r.Code),[3084,3084]);
      await query("RESET REPLICA ALL FOR CHANNEL 'west'");
      assert.deepEqual(await query("SHOW REPLICA STATUS FOR CHANNEL ''"), []);
      const status = async () => (await query("SHOW REPLICA STATUS FOR CHANNEL 'EAST'"))[0];
      assert.equal((await status()).Channel_Name, "east");
      assert.equal((await status()).SQL_Delay, 5);
      await query("RESET REPLICA FOR CHANNEL 'east'");
      assert.equal((await status()).SQL_Delay, 0);
      assert.equal((await status()).Source_Port, primary.port);
      await query("START REPLICA FOR CHANNEL 'east'");
      await assert.rejects(query("RESET REPLICA FOR CHANNEL 'east'"), { errno: 3081 });
      await query("START REPLICA SQL_THREAD FOR CHANNEL 'east'");
      assert.equal((await query("SHOW WARNINGS"))[0].Code, 3083);
      await query("STOP REPLICA IO_THREAD FOR CHANNEL 'east'");
      await query("STOP REPLICA IO_THREAD FOR CHANNEL 'east'");
      assert.deepEqual(await query("SHOW WARNINGS"), [{
        Level: "Note", Code: 3084, Message: "Replication thread(s) for channel 'east' are already stopped.",
      }]);
      assert.equal((await status()).Replica_SQL_Running, "Yes");
      await query("STOP REPLICA FOR CHANNEL 'east'");
      await query("RESET REPLICA ALL FOR CHANNEL 'east'");
      await assert.rejects(status(), { errno: 3074 });
      assert.deepEqual(await query("SHOW REPLICA STATUS"), []);
    } finally {
      await client.end();
    }
  }, { executable });
});

test("replication operators can configure channels without RELOAD or monitor access", async () => {
  await withCluster(async ({ primary, replicas: [replica] }) => {
    await primary.query("CREATE USER 'rpl_operator'@'%'");
    await primary.query("GRANT SELECT ON ddl_test.* TO 'rpl_operator'@'%'");
    await primary.query("GRANT REPLICATION_SLAVE_ADMIN ON *.* TO 'rpl_operator'@'%'");
    const client = await replica.connect({ user: "rpl_operator", password: "" });
    try {
      await client.query("STOP REPLICA");
      await client.query("CHANGE REPLICATION SOURCE TO SOURCE_DELAY=1 FOR CHANNEL ''");
      await assert.rejects(client.query("RESET REPLICA"), { errno: 1227 });
      await assert.rejects(client.query("SHOW REPLICA STATUS"), { errno: 1227 });
      await assert.rejects(client.query("SHOW REPLICAS"), { errno: 1227 });
      assert.equal((await replica.query("SHOW REPLICA STATUS"))[0].SQL_Delay, 1);
      await client.query("START REPLICA");
    } finally {
      await client.end();
    }
  }, { executable });
});

test("replication configuration tracks source defaults, option changes, warnings and resets", async () => {
  await withCluster(async ({ primary, replicas: [r] }) => {
    const connection = "performance_schema.replication_connection_configuration";
    const applier = "performance_schema.replication_applier_configuration";
    const config = async () => (await r.query("SELECT * FROM " + connection))[0];
    const change = options => r.query("CHANGE REPLICATION SOURCE TO " + options);
    await r.query("STOP REPLICA");
    await r.query("RESET REPLICA ALL");
    await r.query("SET GLOBAL replica_net_timeout=9");
    assert.deepEqual(await r.query("SELECT * FROM " + connection), []);
    assert.deepEqual(await r.query("SELECT * FROM " + applier), []);
    await change("SOURCE_HOST='origin', SOURCE_PORT=3307, SOURCE_DELAY=3");
    const initial = await config();
    assert.equal(initial.HOST, primary.getHost());
    assert.equal(initial.PORT, 3307);
    assert.equal(initial.SSL_ALLOWED, "NO");
    assert.equal(initial.HEARTBEAT_INTERVAL, 4.5);
    await change("SOURCE_CONNECT_RETRY=8, SOURCE_RETRY_COUNT=27, SOURCE_HEARTBEAT_PERIOD=1.25, " +
      "GET_SOURCE_PUBLIC_KEY=1, SOURCE_SSL=1");
    const saved = await config();
    assert.equal(saved.CONNECTION_RETRY_INTERVAL, 8);
    assert.equal(saved.CONNECTION_RETRY_COUNT, 27);
    assert.equal(saved.GET_PUBLIC_KEY, "YES");
    assert.equal(saved.SSL_ALLOWED, "YES");
    assert.equal(saved.HEARTBEAT_INTERVAL, 1.25);
    await assert.rejects(change("SOURCE_RETRY_COUNT=6, SOURCE_DELAY=2147483648"), { errno: 1729 });
    assert.deepEqual(await config(), saved);
    await r.query("RESET REPLICA");
    assert.deepEqual(await config(), saved);
    assert.deepEqual(await r.query("SELECT DESIRED_DELAY FROM " + applier), [{ DESIRED_DELAY: 0 }]);
    await change("SOURCE_HEARTBEAT_PERIOD=0.0001");
    assert.equal((await r.query("SHOW WARNINGS"))[0].Code, 1703);
    assert.equal((await config()).HEARTBEAT_INTERVAL, 0);
    await change("SOURCE_HEARTBEAT_PERIOD=10");
    assert.equal((await r.query("SHOW WARNINGS"))[0].Code, 1704);
    await assert.rejects(r.query("SELECT @@session.replica_net_timeout"), { errno: 1238 });
  }, { executable, version: "8.4", nodes: [{ alias: "origin", advertisedPort: 3307 }, { alias: "copy" }] });
});

async function clusterDirectory(t) {
  const {mkdtemp,rm}=await import("node:fs/promises");
  const {tmpdir}=await import("node:os");
  const {join}=await import("node:path");
  const path=await mkdtemp(join(tmpdir(),"mylitedb-cluster-"));
  t.after(()=>rm(path,{recursive:true,force:true}));
  return path;
}

test("clusterDir restores a named chain, stopped receiver and promoted primary across processes",async t=>{
  const clusterDir=await clusterDirectory(t);
  const opts={executable,clusterDir,binlog:true,nodes:[{alias:"west"},{alias:"east"},{alias:"leaf"}],
    initSql:"CREATE TABLE saved_rows(id INT PRIMARY KEY); INSERT INTO saved_rows VALUES(1)"};
  const identities=cluster=>Promise.all(cluster.nodes.map(async n=>(await n.query("SELECT @@server_uuid AS uuid"))[0].uuid));
  const rows="SELECT id FROM saved_rows ORDER BY id";
  let uuids;
  await withCluster(async cluster=>{
    uuids=await identities(cluster);
    assert.equal(new Set(uuids).size,3);
    await assert.rejects(withCluster(async()=>{},opts),/Cannot lock cluster/);
    const [primary,,leaf]=cluster.nodes;
    await primary.query("INSERT INTO saved_rows VALUES(2)");
    await cluster.waitForReplication();
    await leaf.stopReplication();
    await leaf.query("RESET REPLICA ALL");
    await leaf.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='east', SOURCE_PORT=3306, SOURCE_AUTO_POSITION=1, SOURCE_CONNECT_RETRY=7, SOURCE_RETRY_COUNT=19 FOR CHANNEL 'mirror'");
    await leaf.query("START REPLICA FOR CHANNEL 'mirror'");
    await leaf.query("STOP REPLICA IO_THREAD FOR CHANNEL 'mirror'");
    process.kill(primary.pid,"SIGKILL");
  },opts);
  await assert.rejects(withCluster(async()=>{},{...opts,nodes:[opts.nodes[1],opts.nodes[0],opts.nodes[2]]}),/Incompatible cluster topology/);
  await withCluster(async cluster=>{
    assert.deepEqual(await identities(cluster),uuids);
    const [primary,east,leaf]=cluster.nodes;
    const [status]=await leaf.query("SHOW REPLICA STATUS");
    assert.equal(status.Source_Host,"east");
    assert.equal(status.Source_UUID,uuids[1]);
    assert.equal(status.Channel_Name,"mirror");
    assert.equal(status.Connect_Retry,7);
    assert.equal(status.Source_Retry_Count,19);
    assert.equal(status.Replica_IO_Running,"No");
    assert.equal(status.Replica_SQL_Running,"Yes");
    await primary.query("INSERT INTO saved_rows VALUES(3)");
    assert.deepEqual(await leaf.query(rows),[{id:1},{id:2}]);
    await leaf.query("START REPLICA IO_THREAD FOR CHANNEL 'mirror'");
    await cluster.waitForReplication();
    assert.deepEqual(await leaf.query(rows),[{id:1},{id:2},{id:3}]);
    for(const n of [east,leaf]) assert.equal((await n.query("SHOW BINLOG EVENTS IN 'binlog.000002'")).filter(e=>e.Event_type==="Write_rows").length,1);
    assert.equal(await cluster.promote(0),east);
    await east.query("INSERT INTO saved_rows VALUES(4)");
    await cluster.waitForReplication();
  },opts);
  await withCluster(async cluster=>{
    assert.deepEqual(await identities(cluster),uuids);
    assert.equal(cluster.primary,cluster.nodes[1]);
    await cluster.primary.query("INSERT INTO saved_rows VALUES(5)");
    await cluster.waitForReplication();
    for (const node of cluster.nodes) {
      assert.deepEqual(await node.query(rows),[1,2,3,4,5].map(id=>({id})));
      const [vars]=await node.query("SELECT @@global.read_only AS ro");
      assert.equal(vars.ro,Number(node!==cluster.primary));
    }
  },opts);
});

test("clusterDir keeps a lagging replica separate until explicit reseed",async t=>{
  const opts={executable,clusterDir:await clusterDirectory(t),initSql:"CREATE TABLE behind(id INT PRIMARY KEY)"};
  await withCluster(async ({primary,replicas:[replica]})=>{
    await replica.stopReplication();
    await primary.query("INSERT INTO behind VALUES(1)");
  },opts);
  await withCluster(async cluster=>{
    const [replica]=cluster.replicas;
    await replica.startReplication();
    assert.equal((await replica.query("SHOW REPLICA STATUS"))[0].Last_IO_Errno,13114);
    assert.deepEqual(await replica.query("SELECT * FROM behind"),[]);
    await assert.rejects(cluster.promote(0),/stale/);
    await replica.crash();
    await cluster.reseed(0);
    await replica.restart();
    await cluster.waitForReplication();
    assert.deepEqual(await replica.query("SELECT * FROM behind"),[{id:1}]);
  },opts);
  await withCluster(async cluster=>{
    await cluster.primary.query("INSERT INTO behind VALUES(2)");
    await cluster.waitForReplication();
    assert.deepEqual(await cluster.replicas[0].query("SELECT * FROM behind ORDER BY id"),[{id:1},{id:2}]);
  },opts);
});

test("clusterDir rejects failed topology saves and corrupted records",async t=>{
  const {mkdir,rename,rmdir,writeFile}=await import("node:fs/promises");
  const {join}=await import("node:path");
  const clusterDir=await clusterDirectory(t);
  const opts={executable,clusterDir};
  await withCluster(async cluster=>{
    const [primary,replica]=cluster.nodes;
    // Windows locks the parent of an open cluster. Block the atomic
    // replacement at its destination without moving any open files.
    const topology = join(clusterDir, "mylitedb-cluster-v1.json");
    await rename(topology, topology + ".saved");
    await mkdir(topology);
    try {
      await assert.rejects(cluster.promote(0),/Failed to save cluster topology/);
      await assert.rejects(replica.stopReplication(),/Failed to save cluster topology/);
      await assert.rejects(replica.query(
        "CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1', SOURCE_PORT=?, SOURCE_AUTO_POSITION=1 FOR CHANNEL 'second'",
        [primary.port]), /Failed to save cluster topology/);
      assert.equal(cluster.primary,primary);
      const channels=await replica.query("SHOW REPLICA STATUS");
      assert.equal(channels.length,1);
      const [status]=channels;
      assert.equal(status.Replica_IO_Running,"Yes");
      assert.equal(status.Replica_SQL_Running,"Yes");
    } finally {
      await rmdir(topology);
      await rename(topology + ".saved", topology);
    }
    await replica.stopReplication();
  },opts);
  await writeFile(join(clusterDir,"mylitedb-cluster-v1.json"),"corrupt");
  await assert.rejects(withCluster(async()=>{},opts),/Invalid cluster topology/);
});

test("clusterDir isolates unlogged rows when recovered histories have the same GTIDs",async t=>{
  const opts={executable,clusterDir:await clusterDirectory(t),initSql:"CREATE TABLE private_rows(id INT PRIMARY KEY)"};
  await withCluster(async ({primary})=>{
    await primary.query("SET SESSION sql_log_bin=0");
    await primary.query("INSERT INTO private_rows VALUES(1)");
  },opts);
  await withCluster(async cluster=>{
    const [primary,replica]=cluster.nodes;
    await primary.query("INSERT INTO private_rows VALUES(2)");
    const [status]=await replica.query("SHOW REPLICA STATUS");
    assert.match(status.Last_SQL_Error,/diverged/);
    assert.deepEqual(await replica.query("SELECT * FROM private_rows"),[]);
    await assert.rejects(cluster.promote(0),/divergent/);
  },opts);
});

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version + " single-member group lifecycle", async () => {
    const {groupLifecycle} = await import("./differential/group-replication.mjs");
    await withServer(async server=>{
      const events = await groupLifecycle(server.query.bind(server),version,33061);
      const online = events.flat().find(row=>row?.MEMBER_STATE==="ONLINE");
      assert.equal(online.MEMBER_ROLE,"PRIMARY");
      assert.equal(online.MEMBER_COMMUNICATION_STACK,version.startsWith("26.") ? "MySQL" : "XCom");
    },{version,executable});
  });
}

test("single-member MySQL stack checks recovery identity and operator privileges at startup", async () => {
  await withServer(async server => {
    const query = server.query.bind(server);
    const startGroup = "START GROUP_REPLICATION";
    const configure = password => query(
      "CHANGE REPLICATION SOURCE TO SOURCE_USER='recovery', SOURCE_PASSWORD=? FOR CHANNEL 'group_replication_recovery'",
      [password],
    );
    await assert.rejects(query("INSTALL PLUGIN group_replication SONAME 'other.so'"));
    await query("INSTALL PLUGIN group_replication SONAME 'group_replication.so'");
    await query("SET GLOBAL group_replication_group_name='b4551d96-03a7-11f1-a56b-0242ac120002'");
    await query("SET GLOBAL group_replication_local_address=?", ["127.0.0.1:" + server.port]);
    await query("SET GLOBAL group_replication_bootstrap_group=ON");
    await query("CREATE USER 'recovery'@'127.0.0.1' IDENTIFIED BY 'fixture'");
    await query("GRANT REPLICATION SLAVE, CONNECTION_ADMIN ON *.* TO 'recovery'@'127.0.0.1'");
    await configure("fixture");
    await assert.rejects(query(startGroup), {errno:3092});
    await query("GRANT GROUP_REPLICATION_STREAM ON *.* TO 'recovery'@'127.0.0.1'");
    await configure("wrong");
    await assert.rejects(query(startGroup), {errno:3092});
    await configure("fixture");
    await query("CREATE USER 'operator'@'%' IDENTIFIED BY 'fixture'");
    await query("GRANT SELECT ON *.* TO 'operator'@'%'");
    const denied = await server.connect({user:"operator",password:"fixture"});
    try {
      await assert.rejects(denied.query(startGroup), {errno:1227});
    } finally { await denied.end(); }
    await query("GRANT GROUP_REPLICATION_ADMIN ON *.* TO 'operator'@'%'");
    const client = await server.connect({user:"operator",password:"fixture"});
    try {
      await client.query(startGroup);
      await assert.rejects(query("UNINSTALL PLUGIN group_replication"), {errno:3093});
      await client.query("STOP GROUP_REPLICATION");
    } finally { await client.end(); }
    await assert.rejects(query("CREATE TABLE blocked(id INT)"), {errno:1290});
    await query("SET GLOBAL read_only=OFF");
    await query("DROP USER 'recovery'@'127.0.0.1'");
    await assert.rejects(query(startGroup), {errno:3092});
    await server.restart();
    assert.deepEqual(await query("SELECT MEMBER_STATE FROM performance_schema.replication_group_members"), [{MEMBER_STATE:"OFFLINE"}]);
    await assert.rejects(query(startGroup), {errno:3092});
  }, {version:"26.10",executable});
});

test("group settings survive simulated and process restarts until reset", async t => {
  const {groupStartup} = await import("./differential/group-replication.mjs");
  const options = {version:"8.4",executable};
  const snapshots = [];
  await withServer(async server=>{
    for (let phase=0;phase<3;phase++) {
      if (phase) await server.restart();
      snapshots.push(await groupStartup(server.query.bind(server),phase));
    }
  },options);
  const dataDir = await clusterDirectory(t);
  const durable = {...options, dataDir, persistedGlobalsDir:dataDir};
  for (let phase=0;phase<3;phase++) {
    await withServer(async server=>{
      assert.deepEqual(await groupStartup(server.query.bind(server),phase),snapshots[phase]);
    },durable);
  }
  await withServer(async server=>{
    assert.deepEqual(await server.query("SELECT MEMBER_STATE FROM performance_schema.replication_group_members"),[]);
  },durable);
});

test("group plugin changes are atomic and settings outlive uninstall", async t=>{
  const {mkdir,rename,writeFile} = await import("node:fs/promises");
  const {join} = await import("node:path");
  const parent = await clusterDirectory(t);
  const dataDir = join(parent,"store");
  await mkdir(dataDir, { mode: 0o700 });
  const options = {version:"8.4",executable,dataDir,persistedGlobalsDir:dataDir};
  const install = "INSTALL PLUGIN group_replication SONAME 'group_replication.so'";
  const uninstall = "UNINSTALL PLUGIN group_replication";
  const weight = "SELECT @@group_replication_member_weight AS wt";
  await withServer(async server=>{
    await server.query(install);
    await server.query("SET PERSIST group_replication_member_weight=70");
    if (process.platform !== "win32") {
      const moved = join(parent,"moved");
      await rename(dataDir,moved);
      try {
        await assert.rejects(server.query("SET PERSIST group_replication_member_weight=28"),{errno:1105});
        await assert.rejects(server.query(uninstall),{errno:1105});
        assert.deepEqual(await server.query(weight),[{wt:70}]);
      } finally {
        await rename(moved,dataDir);
      }
    }
    await server.query(uninstall);
  },options);
  await withServer(async server=>{
    await assert.rejects(server.query(weight),{errno:1193});
    await server.query(install);
    assert.deepEqual(await server.query(weight),[{wt:70}]);
  },options);
  await writeFile(join(dataDir,"mylitedb-group-plugin-v1"),"X");
  await assert.rejects(MyLiteDBServer.start(options), /Invalid group plugin/);
});

test("single-member GTIDs survive reopening a durable binlog", async t => {
  const options = {version:"8.4", executable, binlog:true, dataDir:await clusterDirectory(t)};
  const {groupLifecycle} = await import("./differential/group-replication.mjs");
  const group = "b4551d96-03a7-11f1-a56b-0242ac120002";
  await withServer(async server => {
    await groupLifecycle(server.query.bind(server),"8.4",33061,false);
    const [status] = await server.query("SHOW BINARY LOG STATUS");
    assert.ok(status.Executed_Gtid_Set.includes(group + ":1-3"));
  }, options);
  await withServer(async server => {
    const [status] = await server.query("SHOW BINARY LOG STATUS");
    assert.ok(status.Executed_Gtid_Set.includes(group + ":1-3"));
    assert.deepEqual(await server.query("SELECT id FROM gr_test.items"), [{id:1}]);
    await server.query("INSERT INTO gr_test.items VALUES(2)");
    const [next] = await server.query("SHOW BINARY LOG STATUS");
    assert.ok(next.Executed_Gtid_Set.split(/,\s*/).includes(group + ":1-3"));
    assert.notEqual(next.Executed_Gtid_Set, status.Executed_Gtid_Set);
  }, options);
});

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version + " explicitly writable group secondary replicates without promotion", async () => {
    const {simulatedPair,groupWriters} = await import("./differential/group-replication.mjs");
    await simulatedPair(version,groupWriters);
  });
  test(version + " group pair recovers existing data and switches primary", async () => {
    const {simulatedPair} = await import("./differential/group-replication.mjs");
    await simulatedPair(version);
  });
}

for (const size of [1,3,7,1000000,9223372036854775807n]) {
  test("planned group switches reserve and reclaim GTID blocks of "+size, async () => {
    const {simulatedPair,groupBlocks} = await import("./differential/group-replication.mjs");
    await simulatedPair("8.4",groupBlocks,size);
  });
}

test("group joins validate the donor, protect local data and keep replica channels separate", async () => {
  const options = {version:"8.4",executable};
  await withServer(a => withServer(async b => {
    for (const [i,node] of [a,b].entries()) {
      await node.query("INSTALL PLUGIN group_replication SONAME 'group_replication.so'");
      await node.query("SET GLOBAL group_replication_group_name='b4551d96-03a7-11f1-a56b-0242ac120002'");
      await node.query("SET GLOBAL group_replication_local_address=?", ["127.0.0.1:" + (33061+i)]);
    }
    await a.query("SET SESSION sql_log_bin=OFF");
    await a.query("CREATE USER 'recover'@'127.0.0.1' IDENTIFIED BY 'fixture'");
    await a.query("GRANT REPLICATION SLAVE, GROUP_REPLICATION_STREAM ON *.* TO 'recover'@'127.0.0.1'");
    await a.query("SET SESSION sql_log_bin=ON");
    await a.query("SET GLOBAL group_replication_bootstrap_group=ON");
    await a.query("START GROUP_REPLICATION");
    await a.query("SET GLOBAL group_replication_bootstrap_group=OFF");
    const configure = password => b.query("CHANGE REPLICATION SOURCE TO SOURCE_USER='recover', SOURCE_PASSWORD=? FOR CHANNEL 'group_replication_recovery'",[password]);
    await configure("fixture");
    await assert.rejects(b.query("START GROUP_REPLICATION"), {errno:3092});
    await b.query("SET GLOBAL group_replication_group_seeds='127.0.0.1:33061'");
    await configure("wrong");
    await assert.rejects(b.query("START GROUP_REPLICATION"), {errno:3092});
    await configure("fixture");
    await b.query("START GROUP_REPLICATION");
    assert.deepEqual(await b.query("SHOW REPLICA STATUS"), []);
    assert.deepEqual(await a.query("SHOW REPLICAS"), []);
    const stats = "SELECT MEMBER_ID, VIEW_ID FROM performance_schema.replication_group_member_stats ORDER BY MEMBER_ID";
    const rows = await a.query(stats);
    assert.equal(rows.length,2);
    assert.equal(rows[0].VIEW_ID,rows[1].VIEW_ID);
    assert.deepEqual(await b.query(stats),rows);
    const [{uuid}] = await b.query("SELECT @@server_uuid AS uuid");
    const recovery = await a.connect({user:"recover",password:"fixture",database:undefined});
    try {
      await assert.rejects(recovery.query("SELECT group_replication_set_as_primary(?)",[uuid]),{errno:1227});
    } finally { await recovery.end(); }
    const stable = "SELECT TRANSACTIONS_COMMITTED_ALL_MEMBERS AS ids, LAST_CONFLICT_FREE_TRANSACTION AS last_id FROM performance_schema.replication_group_member_stats ORDER BY COUNT_TRANSACTIONS_LOCAL_PROPOSED DESC";
    const group = "b4551d96-03a7-11f1-a56b-0242ac120002";
    const validating = "SELECT COUNT_TRANSACTIONS_ROWS_VALIDATING AS n FROM performance_schema.replication_group_member_stats";
    await a.query("CREATE TABLE after_join(id INT PRIMARY KEY)");
    const counts = "SELECT COUNT_TRANSACTIONS_CHECKED AS n, COUNT_TRANSACTIONS_LOCAL_PROPOSED AS proposed, COUNT_TRANSACTIONS_REMOTE_APPLIED AS applied FROM performance_schema.replication_group_member_stats ORDER BY COUNT_TRANSACTIONS_LOCAL_PROPOSED DESC";
    await a.query("START TRANSACTION");
    await a.query("INSERT INTO after_join VALUES (8)");
    const first = {ids:group+":1",last_id:group+":1"};
    assert.deepEqual(await b.query(stable),[first,first]);
    assert.deepEqual(await b.query(validating),[{n:0},{n:0}]);
    await a.query("ROLLBACK");
    await a.query("START TRANSACTION");
    await a.query("INSERT INTO after_join VALUES (6)");
    await a.query("SAVEPOINT keep_six");
    await a.query("INSERT INTO after_join VALUES (9)");
    await a.query("ROLLBACK TO SAVEPOINT keep_six");
    await a.query("UPDATE after_join SET id=7 WHERE id=6");
    await a.query("COMMIT");
    for (const server of [a,b]) {
      const committed = {ids:group+":1-2",last_id:group+":2"};
      assert.deepEqual(await server.query(stable),[committed,committed]);
      assert.deepEqual(await server.query(validating),[{n:2},{n:2}]);
      assert.deepEqual(await server.query(counts), [
        {n:2,proposed:2,applied:0}, {n:2,proposed:0,applied:2},
      ]);
    }
    assert.deepEqual(await b.query("SELECT * FROM after_join"), [{id:7}]);
    await b.query("STOP GROUP_REPLICATION");
    for (let id=10; id<266; id++) {
      await a.query("INSERT INTO after_join VALUES (?)",[id]);
    }
    await b.query("START GROUP_REPLICATION");
    assert.deepEqual(await b.query("SELECT COUNT(*) AS n FROM after_join"), [{n:257}]);
    assert.deepEqual(await b.query(validating),[{n:258},{n:258}]);
    assert.deepEqual(await b.query(stable), [
      {ids:group+":1-258",last_id:group+":258"}, {ids:group+":1-258",last_id:""},
    ]);
    assert.deepEqual(await b.query(counts), [
      {n:258,proposed:258,applied:0}, {n:0,proposed:0,applied:0},
    ]);
    await b.query("STOP GROUP_REPLICATION");
    await b.query("SET GLOBAL read_only=OFF");
    await b.query("INSERT INTO after_join VALUES (8)");
    await assert.rejects(b.query("START GROUP_REPLICATION"), {errno:3092});
    assert.deepEqual(await b.query("SELECT * FROM after_join WHERE id < 10 ORDER BY id"), [{id:7},{id:8}]);
    assert.deepEqual(await a.query("SELECT MEMBER_ROLE FROM performance_schema.replication_group_members"), [{MEMBER_ROLE:"PRIMARY"}]);
  },options),options);
});

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version + " group election promotes a weighted survivor and fences a minority", async () => {
    const {simulatedElection} = await import("./differential/group-replication.mjs");
    await simulatedElection(version);
  });
}

test("equal group weights use UUID order and preserve unreachable peers with no majority timeout", async () => {
  const {simulatedElection} = await import("./differential/group-replication.mjs");
  await simulatedElection("8.4","tie");
});

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version + " group healing replays missed writes on the expelled primary", async () => {
    const {simulatedElection} = await import("./differential/group-replication.mjs");
    await simulatedElection(version,"heal");
  });
}

for (const reason of ["disabled", "revoked"]) {
  test("group healing keeps an expelled secondary read-only when recovery is " + reason, async () => {
    const {configureGroup} = await import("./differential/group-replication.mjs");
    const options = {version:"8.4",executable};
    await withServer(a => withServer(b => withServer(async c => {
      const nodes = [a,b,c].map(server=>({port:server.port,query:server.query.bind(server)}));
      let port=33060;
      await configureGroup(nodes,"8.4",()=>++port);
      if (reason==="disabled") await b.query("SET GLOBAL group_replication_autorejoin_tries=0");
      await a.query("SET GLOBAL group_replication_bootstrap_group=ON");
      try { await a.query("START GROUP_REPLICATION"); }
      finally { await a.query("SET GLOBAL group_replication_bootstrap_group=OFF"); }
      await b.query("START GROUP_REPLICATION");
      await c.query("START GROUP_REPLICATION");
      await a.query("CREATE TABLE before_split (id INT PRIMARY KEY)");
      await b.partition();
      await a.query("INSERT INTO before_split VALUES(5)");
      if (reason==="revoked") {
        await a.query("SET SESSION sql_log_bin=OFF");
        try { await a.query("REVOKE GROUP_REPLICATION_STREAM ON *.* FROM 'recovery'@'127.0.0.1'"); }
        finally { await a.query("SET SESSION sql_log_bin=ON"); }
      }
      await b.heal();
      assert.deepEqual(await b.query("SELECT MEMBER_STATE FROM performance_schema.replication_group_members"),[{MEMBER_STATE:"ERROR"}]);
      assert.deepEqual(await b.query("SELECT id FROM before_split"),[]);
      await assert.rejects(b.query("INSERT INTO before_split VALUES(6)"),{errno:1290});
      assert.deepEqual(await c.query("SELECT id FROM before_split"),[{id:5}]);
      if (reason==="revoked") {
        await assert.rejects(b.query("START GROUP_REPLICATION"),{errno:3092});
      } else {
        await b.query("START GROUP_REPLICATION");
        assert.deepEqual(await b.query("SELECT id FROM before_split"),[{id:5}]);
      }
    },options),options),options);
  });
}
for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version+" persisted group bootstrap restores the local primary", async t=>{
    const {autoBootstrap} = await import("./differential/group-replication.mjs");
    const {readFile} = await import("node:fs/promises");
    const {join} = await import("node:path");
    const dataDir = await clusterDirectory(t);
    const options = {version,executable,dataDir,persistedGlobalsDir:dataDir};
    const password = version.startsWith("26.") ? "test-only-recovery-secret" : null;
    await withServer(async server=>{
      options.port = server.port;
      await autoBootstrap(server.query.bind(server),version,server.port,0,password);
    },options);
    if (password) {
      const marker = await readFile(join(dataDir,"mylitedb-group-plugin-v1"));
      assert.ok(!marker.includes(password));
    }
    await withServer(async server=>{
      await autoBootstrap(server.query.bind(server),version,server.port,1,password);
    },options);
  });
}

test("automatic MYSQL stack bootstrap checks recovery credentials on each restart",async ()=>{
  const {autoBootstrap} = await import("./differential/group-replication.mjs");
  await withServer(async server=>{
    const q = server.query.bind(server);
    await autoBootstrap(q,"26.10",server.port,0,null);
    const members = "SELECT MEMBER_STATE FROM performance_schema.replication_group_members";
    const failed = async () => {
      await server.restart();
      assert.deepEqual(await q(members),[{MEMBER_STATE:"OFFLINE"}]);
      assert.deepEqual(await q("SELECT @@read_only AS ro, @@super_read_only AS sro"),[{ro:1,sro:1}]);
      await assert.rejects(q("CREATE DATABASE blocked"),{errno:1290});
      await q("SET GLOBAL read_only=OFF");
    };
    await failed();
    await q("CREATE USER 'recover'@'127.0.0.1' IDENTIFIED BY 'fixture'");
    await q("GRANT REPLICATION SLAVE,GROUP_REPLICATION_STREAM ON *.* TO 'recover'@'127.0.0.1'");
    const setPassword = password=>q("CHANGE REPLICATION SOURCE TO SOURCE_USER='recover', SOURCE_PASSWORD=? FOR CHANNEL 'group_replication_recovery'",[password]);
    await setPassword("wrong");
    await failed();
    await setPassword("fixture");
    await server.restart();
    assert.deepEqual(await q(members),[{MEMBER_STATE:"ONLINE"}]);
    await q("STOP GROUP_REPLICATION");
    await q("SET GLOBAL read_only=OFF");
    await q("DROP USER 'recover'@'127.0.0.1'");
    await failed();
  },{version:"26.10",executable});
});

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version+" crashed group primary returns as a read-only secondary", async ()=>{
    const {simulatedElection} = await import("./differential/group-replication.mjs");
    await simulatedElection(version,"crash-rejoin");
  });
  test(version+" restarted group secondary automatically rejoins and applies retained commits",async ()=>{
    const {simulatedGroupRestart} = await import("./differential/group-replication.mjs");
    await simulatedGroupRestart(version);
  });
}

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version+" group discovery and rejoin through a secondary seed", async ()=>{
    const {simulatedElection} = await import("./differential/group-replication.mjs");
    await simulatedElection(version,"seed");
  });
  test(version+" stopped member catches up through a new primary after the old donor leaves", async ()=>{
    const {simulatedElection} = await import("./differential/group-replication.mjs");
    await simulatedElection(version,"donor");
  });
}

for (const reason of ["expired","purged","revoked","alternate"]) {
  test(reason==="alternate" ? "group uses a secondary donor after the primary purges history" :
    "group donor switch refuses replay when recovery is "+reason, async ()=>{
    const {configureGroup} = await import("./differential/group-replication.mjs");
    const options = {version:"8.4",executable,binlog:true};
    await withServer(a=>withServer(b=>withServer(async c=>{
      let port = 33060;
      const nodes = [a,b,c].map(server=>({port:server.port,query:server.query.bind(server)}));
      await configureGroup(nodes,options.version,()=>++port);
      await a.query("SET GLOBAL group_replication_bootstrap_group=ON");
      try { await a.query("START GROUP_REPLICATION"); }
      finally { await a.query("SET GLOBAL group_replication_bootstrap_group=OFF"); }
      await b.query("START GROUP_REPLICATION");
      await c.query("START GROUP_REPLICATION");
      await a.query("CREATE TABLE donor_log(id INT PRIMARY KEY)");
      await b.query("STOP GROUP_REPLICATION");
      const history = "SELECT @@gtid_executed AS applied";
      const before = await b.query(history);
      await a.query("INSERT INTO donor_log VALUES (1)");
      if (reason==="alternate") {
        await a.query("FLUSH BINARY LOGS");
        const [{File}] = await a.query("SHOW BINARY LOG STATUS");
        await a.query("PURGE BINARY LOGS TO ?",[File]);
        await b.query("START GROUP_REPLICATION");
        assert.deepEqual(await b.query(history),await a.query(history));
        await a.query("INSERT INTO donor_log VALUES (2)");
        assert.deepEqual(await b.query("SELECT * FROM donor_log ORDER BY id"),[{id:1},{id:2}]);
        return;
      }
      await a.query("STOP GROUP_REPLICATION");
      // configureGroup creates independent, unlogged recovery accounts.
      async function localGrant(sql) {
        await c.query("SET SESSION sql_log_bin=OFF");
        try { await c.query(sql); }
        finally { await c.query("SET SESSION sql_log_bin=ON"); }
      }
      if (reason==="expired") {
        for(let id=2;id<=257;id++) await c.query("INSERT INTO donor_log VALUES (?)",[id]);
      } else if (reason==="purged") {
        await c.query("FLUSH BINARY LOGS");
        const [{File}] = await c.query("SHOW BINARY LOG STATUS");
        await c.query("PURGE BINARY LOGS TO ?",[File]);
      } else {
        await localGrant("REVOKE GROUP_REPLICATION_STREAM ON *.* FROM 'recovery'@'127.0.0.1'");
      }
      await assert.rejects(b.query("START GROUP_REPLICATION"),{errno:3092});
      assert.deepEqual(await b.query(history),before);
      assert.deepEqual(await b.query("SELECT * FROM donor_log"),[]);
      await assert.rejects(b.query("INSERT INTO donor_log VALUES (99)"),{errno:1290});
      if (reason==="revoked") {
        await localGrant("GRANT GROUP_REPLICATION_STREAM ON *.* TO 'recovery'@'127.0.0.1'");
        await b.query("START GROUP_REPLICATION");
        assert.deepEqual(await b.query("SELECT * FROM donor_log"),[{id:1}]);
      }
    },options),options),options);
  });
}

for (const version of ["8.4","9.7","26.7","26.10"]) {
  for (const binlog of [false,true]) {
    test(version+" durable group writers preserve reservations and rows on reopen with binlog="+binlog, async t=>{
      const {groupBlocks} = await import("./differential/group-replication.mjs");
      const options = {version,executable,binlog};
      const first = {...options,dataDir:await clusterDirectory(t)};
      const second = {...options,dataDir:await clusterDirectory(t)};
      const state = "SELECT @@server_uuid AS uuid, @@gtid_executed AS ids, @@gtid_purged AS purged";
      const read = "SELECT id FROM gr_test.items ORDER BY id";
      const expected = Array.from({length:25},(_,i)=>({id:i+1}));
      const saved = [];
      await withServer(a=>withServer(async b=>{
        let port = 33060;
        const nodes = [a,b].map(n=>({port:n.port,query:n.query.bind(n)}));
        await groupBlocks(nodes,version,()=>++port,7);
        for (const server of [a,b]) {
          saved.push(await server.query(state));
          assert.deepEqual(await server.query(read),expected);
        }
        assert.equal(saved[0][0].ids,saved[1][0].ids);
      },second),first);
      for (const [i,config] of [first,second].entries()) {
        await withServer(async server=>{
          const [restored] = await server.query(state);
          assert.equal(restored.uuid,saved[i][0].uuid);
          assert.equal(restored.ids,saved[i][0].ids);
          assert.deepEqual(await server.query(read),expected);
          if (!binlog) return;
          assert.equal(restored.purged,saved[i][0].purged);
          const [status] = await server.query("SHOW BINARY LOG STATUS");
          assert.equal(status.Executed_Gtid_Set,saved[i][0].ids);
          assert.ok((await server.query("SHOW BINARY LOGS")).length>=2);
        },config);
      }
    });
  }
}

test("failed durable group snapshots preserve membership, history and reservations",
  {skip:process.platform==="win32"},async t=>{
    const {mkdir,rename} = await import("node:fs/promises");
    const {join} = await import("node:path");
    const {configureGroup} = await import("./differential/group-replication.mjs");
    const parent = await clusterDirectory(t);
    const options = {version:"8.4",executable,binlog:true};
    const first = {...options,dataDir:join(parent,"first")};
    const second = {...options,dataDir:join(parent,"second")};
    for (const config of [first,second]) await mkdir(config.dataDir, { mode: 0o700 });
    async function failSnapshot(server,config,sql) {
      const before = await server.query("SHOW BINARY LOG STATUS");
      const moved = join(parent,"moved");
      await rename(config.dataDir,moved);
      try {
        await assert.rejects(server.query(sql),{errno:1105});
      } finally {
        await rename(moved,config.dataDir);
      }
      assert.deepEqual(await server.query("SHOW BINARY LOG STATUS"),before);
    }
    await withServer(a=>withServer(async b=>{
      let port = 33060;
      await configureGroup([a,b].map(n=>({port:n.port,query:n.query.bind(n)})),options.version,()=>++port);
      await a.query("SET GLOBAL group_replication_bootstrap_group=ON");
      try { await a.query("START GROUP_REPLICATION"); }
      finally { await a.query("SET GLOBAL group_replication_bootstrap_group=OFF"); }
      await a.query("CREATE TABLE group_rows(id INT PRIMARY KEY)");
      await failSnapshot(b,second,"START GROUP_REPLICATION");
      assert.deepEqual(await b.query("SELECT MEMBER_STATE FROM performance_schema.replication_group_members"),[{MEMBER_STATE:"OFFLINE"}]);
      await assert.rejects(b.query("SELECT * FROM group_rows"),{errno:1146});
      await b.query("START GROUP_REPLICATION");
      await a.query("INSERT INTO group_rows VALUES (1)");
      const sql = "INSERT INTO group_rows VALUES (2)";
      await failSnapshot(a,first,sql);
      for (const member of [a,b]) assert.deepEqual(await member.query("SELECT * FROM group_rows"),[{id:1}]);
      await a.query(sql);
      for (const member of [a,b]) {
        assert.deepEqual(await member.query("SELECT * FROM group_rows ORDER BY id"),[{id:1},{id:2}]);
        assert.match((await member.query("SHOW BINARY LOG STATUS"))[0].Executed_Gtid_Set,/:1-3$/);
      }
    },second),first);
  });

test("durable secondary can reopen the initial group snapshot before any subsequent writes",async t=>{
  const {configureGroup} = await import("./differential/group-replication.mjs");
  const options = {version:"8.4",executable,binlog:true};
  const secondary = {...options,dataDir:await clusterDirectory(t)};
  const state = "SELECT @@gtid_executed AS applied, @@gtid_purged AS purged";
  let saved;
  await withServer(a=>withServer(async b=>{
    let port = 33060;
    await configureGroup([a,b].map(n=>({port:n.port,query:n.query.bind(n)})),options.version,()=>++port);
    await a.query("SET GLOBAL group_replication_bootstrap_group=ON");
    try { await a.query("START GROUP_REPLICATION"); }
    finally { await a.query("SET GLOBAL group_replication_bootstrap_group=OFF"); }
    await a.query("CREATE TABLE seed_rows(id INT PRIMARY KEY)");
    await a.query("INSERT INTO seed_rows VALUES (42)");
    await b.query("START GROUP_REPLICATION");
    saved = await b.query(state);
    assert.equal(saved[0].applied,saved[0].purged);
    assert.match(saved[0].applied,/:1-2$/);
    await b.query("STOP GROUP_REPLICATION");
  },secondary),options);
  await withServer(async server=>{
    assert.deepEqual(await server.query(state),saved);
    assert.deepEqual(await server.query("SELECT * FROM seed_rows"),[{id:42}]);
    const logs = await server.query("SHOW BINARY LOGS");
    assert.equal(logs.length,2);
    const events = await server.query("SHOW BINLOG EVENTS");
    assert.ok(events.some(row=>row.Event_type==="Previous_gtids" && row.Info===saved[0].applied));
  },secondary);
});

test("replication preserves UUID defaults and explicit generators through a chain", async t => {
  const [source, middle, leaf] = await Promise.all([start(), start(), start()]);
  t.after(() => Promise.all([source.stop(), middle.stop(), leaf.stop()]));
  await replicationUser(source);
  await source.query("CREATE TABLE generated_ids (id INT PRIMARY KEY, u CHAR(36) DEFAULT (UUID()), s BIGINT UNSIGNED DEFAULT (UUID_SHORT()))");
  await source.query("INSERT INTO generated_ids(id) VALUES (1),(2)");
  await follow(middle, source);
  await follow(leaf, middle);
  const read = server => server.query("SELECT id,u,CAST(s AS CHAR) AS short_id FROM generated_ids ORDER BY id");
  const initial = await read(source);
  assert.deepEqual(await read(leaf), initial);
  await source.query("INSERT INTO generated_ids(id) VALUES (3),(4)");
  await source.query("UPDATE generated_ids SET u=UUID(),s=UUID_SHORT() WHERE id=1");
  const expected = await read(source);
  assert.equal(new Set(expected.map(row => row.u)).size, 4);
  assert.equal(new Set(expected.map(row => row.short_id)).size, 4);
  assert.notEqual(expected[0].u, initial[0].u);
  for (const replica of [middle, leaf]) assert.deepEqual(await read(replica), expected);
});

test("multiple sources merge independent commits and isolate appliers", async () => {
  await withCluster(async ({ nodes: [east, west, target] }) => {
    for (const server of [west, target]) {
      await server.query("STOP REPLICA");
      await server.query("RESET REPLICA ALL");
    }
    await west.query("SET GLOBAL read_only=0");
    for (const name of ["east", "west"]) {
      await target.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST=?, SOURCE_AUTO_POSITION=1 FOR CHANNEL ?", [name, name]);
    }
    const states = () => target.query("SELECT CHANNEL_NAME, SERVICE_STATE FROM performance_schema.replication_applier_status ORDER BY CHANNEL_NAME");
    await target.query("START REPLICA");
    await east.query("CREATE TABLE eastern(id INT PRIMARY KEY)");
    await west.query("CREATE TABLE western(id INT PRIMARY KEY)");
    await target.query("STOP REPLICA SQL_THREAD FOR CHANNEL 'EAST'");
    assert.deepEqual(await states(), [
      {CHANNEL_NAME:"east", SERVICE_STATE:"OFF"},
      {CHANNEL_NAME:"west", SERVICE_STATE:"ON"},
    ]);
    await east.query("INSERT INTO eastern VALUES(1)");
    const [boundary] = await east.query("SHOW BINARY LOG STATUS");
    await east.query("UPDATE eastern SET id=4");
    await west.query("INSERT INTO western VALUES(2)");
    assert.deepEqual(await target.query("SELECT * FROM eastern"), []);
    assert.deepEqual(await target.query("SELECT * FROM western"), [{id:2}]);
    await target.query(`START REPLICA SQL_THREAD UNTIL SOURCE_LOG_FILE='${boundary.File}', SOURCE_LOG_POS=${boundary.Position} FOR CHANNEL 'east'`);
    assert.deepEqual(await target.query("SELECT * FROM eastern"), [{id:1}]);
    assert.equal((await states())[0].SERVICE_STATE, "OFF");
    await target.query("START REPLICA SQL_THREAD FOR CHANNEL 'east'");
    assert.deepEqual(await target.query("SELECT * FROM eastern"), [{id:4}]);
    assert.deepEqual(await target.query("SELECT * FROM western"), [{id:2}]);
    await west.query("CREATE TABLE eastern(id INT PRIMARY KEY)");
    const [failed] = await target.query("SHOW REPLICA STATUS FOR CHANNEL 'west'");
    assert.equal(failed.Replica_SQL_Running, "No");
    assert.match(failed.Last_SQL_Error, /conflict/i);
    await east.query("UPDATE eastern SET id=3");
    assert.deepEqual(await target.query("SELECT * FROM eastern"), [{id:3}]);
    await target.query("STOP REPLICA");
    await target.query("RESET REPLICA ALL");
    assert.deepEqual(await states(), []);
  }, {executable, nodes:[{alias:"east"},{alias:"west"},{alias:"target"}]});
});

test("two channels receiving the same GTIDs publish each transaction once", async () => {
  await withCluster(async ({primary, replicas:[target]}) => {
    await target.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1', SOURCE_PORT=?, SOURCE_AUTO_POSITION=1 FOR CHANNEL 'backup'", [primary.port]);
    await target.query("START REPLICA FOR CHANNEL 'backup'");
    await target.query("STOP REPLICA IO_THREAD FOR CHANNEL ''");
    await primary.query("CREATE TABLE events(id INT PRIMARY KEY)");
    await primary.query("INSERT INTO events VALUES(1)");
    await target.query("START REPLICA IO_THREAD FOR CHANNEL ''");
    await primary.query("INSERT INTO events VALUES(2)");
    assert.deepEqual(await target.query("SELECT * FROM events ORDER BY id"), [{id:1}, {id:2}]);
    const rows = await target.query("SHOW REPLICA STATUS");
    assert.equal(rows.length, 2);
    for (const row of rows) {
      assert.equal(row.Last_SQL_Errno, 0);
      assert.equal(row.Pending_Transactions, 0);
      assert.equal(row.Retrieved_Gtid_Set, row.Executed_Gtid_Set);
    }
    await target.query("STOP REPLICA FOR CHANNEL ''");
    await assert.rejects(target.query("RESET REPLICA ALL"), {errno:3081});
    assert.equal((await target.query("SHOW REPLICA STATUS")).length, 2);
    await target.query("RESET REPLICA ALL FOR CHANNEL ''");
    await primary.query("DELETE FROM events WHERE id=1");
    assert.deepEqual(await target.query("SELECT * FROM events"), [{id:2}]);
  }, {executable});
});

test("table filters omit DDL and rows while advancing GTIDs", async () => {
  await withCluster(async ({primary, replicas:[target]}) => {
    const filter = "CHANGE REPLICATION FILTER REPLICATE_IGNORE_TABLE=(ddl_test.hidden)";
    await assert.rejects(target.query(filter), {errno:3085});
    await target.query("STOP REPLICA SQL_THREAD");
    await assert.rejects(target.query(filter+" FOR CHANNEL 'missing'"), {errno:1794});
    await target.query(filter);
    await target.query("START REPLICA SQL_THREAD");
    await primary.query("CREATE TABLE hidden(id INT PRIMARY KEY)");
    await primary.query("CREATE TABLE visible_rows(id INT PRIMARY KEY)");
    await primary.query("INSERT INTO hidden VALUES (1)");
    await primary.query("INSERT INTO visible_rows VALUES (2)");
    assert.deepEqual(await target.query("SHOW TABLES LIKE 'hidden'"), []);
    assert.deepEqual(await target.query("SELECT * FROM visible_rows"), [{id:2}]);
    const [state] = await target.query("SHOW REPLICA STATUS");
    assert.equal(state.Replicate_Ignore_Table, "ddl_test.hidden");
    assert.equal(state.Executed_Gtid_Set, state.Retrieved_Gtid_Set);
    assert.equal(state.Last_SQL_Errno, 0);
    await target.query("STOP REPLICA");
    await target.query("RESET REPLICA");
    assert.equal((await target.query("SHOW REPLICA STATUS"))[0].Replicate_Ignore_Table, "ddl_test.hidden");
  }, {replicas:1, executable, binlog:true});
});

test("a per-channel filter leaves the other applier and its settings alone", async () => {
  await withCluster(async ({nodes:[a,b,r]}) => {
    for (const server of [b,r]) {
      await server.query("STOP REPLICA");
      await server.query("RESET REPLICA ALL");
    }
    await b.query("SET GLOBAL read_only=0");
    for (const source of ["first","second"]) {
      await r.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST=?, SOURCE_AUTO_POSITION=1 FOR CHANNEL ?",[source,source]);
    }
    await r.query("START REPLICA FOR CHANNEL 'second'");
    const filter = "CHANGE REPLICATION FILTER REPLICATE_WILD_IGNORE_TABLE=('ddl_test.hidden%')";
    await assert.rejects(r.query(filter), {errno:3085});
    await r.query(filter+" FOR CHANNEL 'first'");
    await r.query("START REPLICA FOR CHANNEL 'first'");
    await a.query("CREATE TABLE hidden_first(id INT)");
    await b.query("CREATE TABLE hidden_second(id INT)");
    const tables = await r.query("SHOW TABLES LIKE 'hidden%'");
    assert.deepEqual(tables.map(row=>Object.values(row)[0]), ["hidden_second"]);
    const rules = await r.query("SELECT CHANNEL_NAME FROM performance_schema.replication_applier_filters");
    assert.deepEqual(rules, [{CHANNEL_NAME:"first"}]);
  }, {executable, nodes:[{alias:"first"},{alias:"second"},{alias:"dest"}]});
});

for (const binlog of [false, true]) {
  test(`database filters separate DDL context and row destinations with binlog=${binlog}`, async () => {
    await withCluster(async ({primary, replicas:[target]}) => {
      await primary.query("CREATE DATABASE allowed");
      await primary.query("CREATE DATABASE blocked");
      for (const db of ["allowed", "blocked"]) {
        await primary.query(`CREATE TABLE ${db}.items(id INT PRIMARY KEY)`);
      }
      await target.query("STOP REPLICA SQL_THREAD");
      await target.query("CHANGE REPLICATION FILTER REPLICATE_DO_DB=(allowed, `new-db`), REPLICATE_DO_TABLE=(blocked.items,allowed.items)");
      await target.query("START REPLICA SQL_THREAD");
      await primary.query("USE blocked");
      await primary.query("START TRANSACTION");
      await primary.query("INSERT INTO allowed.items VALUES(1)");
      await primary.query("INSERT INTO blocked.items VALUES(2)");
      await primary.query("COMMIT");
      assert.deepEqual(await target.query("SELECT * FROM allowed.items"), [{id:1}]);
      assert.deepEqual(await target.query("SELECT * FROM blocked.items"), []);
      await target.query("STOP REPLICA SQL_THREAD");
      await target.query("CHANGE REPLICATION FILTER REPLICATE_DO_TABLE=()");
      await target.query("START REPLICA SQL_THREAD");
      await primary.query("CREATE DATABASE skipped DEFAULT CHARACTER SET latin1");
      await primary.query("CREATE DATABASE `new-db` DEFAULT CHARACTER SET latin1");
      await primary.query("CREATE TABLE allowed.skipped(id INT)");
      await primary.query("USE allowed");
      await primary.query("CREATE TABLE blocked.visible_table(id INT)");
      assert.deepEqual(await target.query("SHOW TABLES FROM allowed LIKE 'skipped'"), []);
      assert.equal((await target.query("SHOW TABLES FROM blocked LIKE 'visible_table'")).length, 1);
      await assert.rejects(target.query("SHOW TABLES FROM skipped"), {errno:1049});
      assert.deepEqual(await target.query("SHOW TABLES FROM `new-db`"), []);
      await primary.query("DROP DATABASE `new-db`");
      await assert.rejects(target.query("SHOW TABLES FROM `new-db`"), {errno:1049});
      const [state] = await target.query("SHOW REPLICA STATUS");
      assert.equal(state.Replicate_Do_DB, "allowed,new-db");
      assert.equal(state.Executed_Gtid_Set, state.Retrieved_Gtid_Set);
      assert.equal(state.Last_SQL_Errno, 0);
    }, {replicas:1, executable, binlog});
  });
}

test("rewrite into an existing table preserves local rows and rejects incompatible definitions", async () => {
  await withCluster(async ({primary, replicas:[r]}) => {
    for (const name of ["origin_db","copy_db"]) {
      await primary.query(`CREATE DATABASE ${name}`);
      await primary.query(`CREATE TABLE ${name}.items (id INT PRIMARY KEY)`);
    }
    await primary.query("CREATE TABLE origin_db.different(id INT PRIMARY KEY)");
    await primary.query("CREATE TABLE copy_db.different(id VARCHAR(20) PRIMARY KEY)");
    await primary.query("INSERT INTO copy_db.items VALUES(99)");
    await r.query("STOP REPLICA SQL_THREAD");
    const change = rules => r.query("CHANGE REPLICATION FILTER REPLICATE_REWRITE_DB=" + rules);
    await change("((origin_db,copy_db))");
    await assert.rejects(change("((origin_db,copy_db),(broken))"), {errno:1064});
    assert.equal((await r.query("SHOW REPLICA STATUS"))[0].Replicate_Rewrite_DB,"(origin_db,copy_db)");
    await r.query("START REPLICA SQL_THREAD");
    await primary.query("INSERT INTO origin_db.items VALUES(1),(2)");
    await primary.query("UPDATE origin_db.items SET id=3 WHERE id=1");
    await primary.query("DELETE FROM origin_db.items WHERE id=2");
    assert.deepEqual(await r.query("SELECT * FROM copy_db.items ORDER BY id"), [{id:3},{id:99}]);
    assert.deepEqual(await r.query("SELECT * FROM origin_db.items"), []);
    await primary.query("INSERT INTO origin_db.different VALUES(1)");
    const [state] = await r.query("SHOW REPLICA STATUS");
    assert.equal(state.Replica_SQL_Running, "No");
    assert.match(state.Last_SQL_Error,/conflict/i);
    assert.deepEqual(await r.query("SELECT * FROM copy_db.different"), []);
  }, {executable,replicas:1});
});

for (const binlog of [false,true]) {
  test(`clusterDir retains filtered data without restoring runtime rules with binlog=${binlog}`, async t => {
    const opts = {executable, clusterDir:await clusterDirectory(t), binlog, replicas:1};
    const rows = node => node.query("SELECT id FROM chosen ORDER BY id");
    await withCluster(async ({primary,replicas:[r]}) => {
      await primary.query("CREATE TABLE chosen(id INT PRIMARY KEY)");
      await primary.query("INSERT INTO chosen VALUES(1)");
      await r.query("STOP REPLICA SQL_THREAD");
      await r.query("CHANGE REPLICATION FILTER REPLICATE_IGNORE_TABLE=(ddl_test.chosen)");
      await r.query("START REPLICA SQL_THREAD");
      await primary.query("INSERT INTO chosen VALUES(2)");
      assert.deepEqual(await rows(r), [{id:1}]);
      const [state]=await r.query("SHOW REPLICA STATUS");
      assert.equal(state.Executed_Gtid_Set, state.Retrieved_Gtid_Set);
      if (binlog) process.kill(primary.pid,"SIGKILL");
    }, opts);
    await withCluster(async ({primary,replicas:[r]}) => {
      const [state]=await r.query("SHOW REPLICA STATUS");
      assert.equal(state.Replicate_Ignore_Table, "");
      assert.equal(state.Replica_SQL_Running, "Yes");
      assert.deepEqual(await rows(r), [{id:1}]);
      await primary.query("INSERT INTO chosen VALUES(3)");
      await primary.query("UPDATE chosen SET id=4 WHERE id=1");
      assert.deepEqual(await rows(r), [{id:3},{id:4}]);
      assert.deepEqual(await rows(primary), [{id:2},{id:3},{id:4}]);
      await r.query("STOP REPLICA");
      await r.query("CHANGE REPLICATION SOURCE TO SOURCE_CONNECT_RETRY=17");
    }, opts);
    await withCluster(async ({primary,replicas:[r]}) => {
      const [state]=await r.query("SHOW REPLICA STATUS");
      assert.equal(state.Connect_Retry,17);
      assert.equal(state.Replica_SQL_Running,"No");
      await primary.query("DELETE FROM chosen WHERE id=3");
      await r.query("START REPLICA");
      assert.deepEqual(await rows(r), [{id:4}]);
    },opts);
  });
}

test("a filtered replica missing source history cannot skip to a new snapshot", async t => {
  const opts = {executable, clusterDir:await clusterDirectory(t), replicas:1};
  await withCluster(async ({primary,replicas:[r]}) => {
    await primary.query("CREATE TABLE backlog(id INT PRIMARY KEY)");
    await r.query("STOP REPLICA");
    await r.query("CHANGE REPLICATION FILTER REPLICATE_IGNORE_TABLE=(ddl_test.backlog)");
    await primary.query("INSERT INTO backlog VALUES(1)");
  },opts);
  await withCluster(async ({primary,replicas:[r]}) => {
    await r.query("START REPLICA");
    await primary.query("INSERT INTO backlog VALUES(2)");
    const [state]=await r.query("SHOW REPLICA STATUS");
    assert.equal(state.Last_IO_Errno,13114);
    assert.deepEqual(await r.query("SELECT * FROM backlog"),[]);
  },opts);
});

test("a simulated replica restart clears runtime filters without replaying omitted writes", async () => {
  await withCluster(async ({primary,replicas:[r]}) => {
    await primary.query("CREATE TABLE transient_filter(id INT PRIMARY KEY)");
    await r.query("STOP REPLICA SQL_THREAD");
    await r.query("CHANGE REPLICATION FILTER REPLICATE_IGNORE_TABLE=(ddl_test.transient_filter)");
    await r.query("START REPLICA SQL_THREAD");
    await primary.query("INSERT INTO transient_filter VALUES(1)");
    await r.crash();
    await r.restart();
    await primary.query("INSERT INTO transient_filter VALUES(2)");
    assert.deepEqual(await r.query("SELECT * FROM transient_filter"),[{id:2}]);
    assert.deepEqual(await r.query("SELECT FILTER_NAME FROM performance_schema.replication_applier_filters"),[]);
  }, {executable,replicas:1});
});

for (const binlog of [false, true]) {
  test(`clusterDir recovers independent channels and removes only the selected source with binlog=${binlog}`, async t => {
    const opts = {executable, binlog, clusterDir:await clusterDirectory(t),
      nodes:[{alias:"east"},{alias:"west"},{alias:"target"}]};
    const status = async target => (await target.query("SHOW REPLICA STATUS"))
      .map(c => [c.Channel_Name,c.Source_Host,c.Replica_IO_Running,c.Replica_SQL_Running,c.Connect_Retry]).sort();
    await withCluster(async ({nodes:[east,west,target]}) => {
      for (const node of [west,target]) {
        await node.query("STOP REPLICA");
        await node.query("RESET REPLICA ALL");
      }
      await west.query("SET GLOBAL read_only=0");
      for (const name of ["east","west"]) {
        await target.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST=?, SOURCE_AUTO_POSITION=1, SOURCE_CONNECT_RETRY=7 FOR CHANNEL ?",[name,name]);
      }
      await target.query("START REPLICA");
      await east.query("CREATE TABLE eastern(id INT PRIMARY KEY)");
      await west.query("CREATE TABLE western(id INT PRIMARY KEY)");
      await east.query("INSERT INTO eastern VALUES(1)");
      await west.query("INSERT INTO western VALUES(2)");
      await target.query("STOP REPLICA FOR CHANNEL 'west'");
      await target.query("CHANGE REPLICATION SOURCE TO SOURCE_CONNECT_RETRY=13 FOR CHANNEL 'west'");
      await target.query("START REPLICA IO_THREAD FOR CHANNEL 'west'");
      if (binlog) process.kill(east.pid,"SIGKILL");
    },opts);
    await withCluster(async ({nodes:[east,west,target]}) => {
      assert.deepEqual(await status(target),[["east","east","Yes","Yes",7],["west","west","Yes","No",13]]);
      await west.query("SET GLOBAL read_only=0");
      await east.query("UPDATE eastern SET id=3");
      await west.query("UPDATE western SET id=4");
      assert.deepEqual(await target.query("SELECT * FROM eastern"),[{id:3}]);
      assert.deepEqual(await target.query("SELECT * FROM western"),[{id:2}]);
      await target.query("START REPLICA SQL_THREAD FOR CHANNEL 'west'");
      assert.deepEqual(await target.query("SELECT * FROM western"),[{id:4}]);
      await target.query("STOP REPLICA FOR CHANNEL 'east'");
      await target.query("RESET REPLICA ALL FOR CHANNEL 'east'");
    },opts);
    await withCluster(async ({nodes:[,west,target]}) => {
      assert.deepEqual(await status(target),[["west","west","Yes","Yes",13]]);
      await west.query("SET GLOBAL read_only=0");
      await west.query("INSERT INTO western VALUES(5)");
      assert.deepEqual(await target.query("SELECT * FROM western ORDER BY id"),[{id:4},{id:5}]);
      assert.deepEqual(await target.query("SELECT * FROM eastern"),[{id:3}]);
    },opts);
  });
}

test("clusterDir blocks only the channel with missing source history", async t => {
  const opts = {executable,clusterDir:await clusterDirectory(t),
    nodes:[{alias:"east"},{alias:"west"},{alias:"target"}]};
  await withCluster(async ({nodes:[east,west,target]}) => {
    await west.query("STOP REPLICA");
    await west.query("RESET REPLICA ALL");
    await west.query("SET GLOBAL read_only=0");
    await target.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='west', SOURCE_AUTO_POSITION=1 FOR CHANNEL 'west'");
    await target.query("START REPLICA FOR CHANNEL 'west'");
    await east.query("CREATE TABLE east_data(id INT PRIMARY KEY)");
    await west.query("CREATE TABLE west_data(id INT PRIMARY KEY)");
    await target.query("STOP REPLICA FOR CHANNEL 'west'");
    await west.query("INSERT INTO west_data VALUES(1)");
  },opts);
  await withCluster(async ({nodes:[east,west,target]}) => {
    await target.query("START REPLICA FOR CHANNEL 'west'");
    await west.query("SET GLOBAL read_only=0");
    await west.query("INSERT INTO west_data VALUES(2)");
    await east.query("INSERT INTO east_data VALUES(3)");
    const [state] = await target.query("SHOW REPLICA STATUS FOR CHANNEL 'west'");
    assert.equal(state.Last_IO_Errno,13114);
    assert.deepEqual(await target.query("SELECT * FROM west_data"),[]);
    assert.deepEqual(await target.query("SELECT * FROM east_data"),[{id:3}]);
  },opts);
});

for (const binlog of [false,true]) {
  test(`clusterDir replays received row transactions with the receiver stopped, binlog=${binlog}`, async t => {
    const opts={executable,binlog,clusterDir:await clusterDirectory(t),replicas:1};
    const rows = "SELECT * FROM pending_rows ORDER BY id";
    let executed;
    await withCluster(async ({primary,replicas:[r]})=>{
      await primary.query("CREATE TABLE pending_rows(id INT PRIMARY KEY, v VARCHAR(20))");
      await primary.query("INSERT INTO pending_rows VALUES(1,'old'),(2,'gone')");
      await r.query("STOP REPLICA SQL_THREAD");
      await primary.query("UPDATE pending_rows SET v='changed' WHERE id=1");
      await primary.query("DELETE FROM pending_rows WHERE id=2");
      await primary.query("INSERT INTO pending_rows VALUES(3,NULL)");
      await r.query("STOP REPLICA IO_THREAD");
      executed=(await r.query("SHOW REPLICA STATUS"))[0].Retrieved_Gtid_Set;
      if(binlog) process.kill(primary.pid,"SIGKILL");
    },opts);
    await withCluster(async ({replicas:[r]})=>{
      assert.deepEqual(await r.query(rows),[{id:1,v:"old"},{id:2,v:"gone"}]);
      await r.query("START REPLICA SQL_THREAD");
      const [status]=await r.query("SHOW REPLICA STATUS");
      assert.equal(status.Last_SQL_Error,"");
      assert.equal(status.Replica_IO_Running,"No");
      assert.deepEqual(await r.query(rows),[{id:1,v:"changed"},{id:3,v:null}]);
      assert.equal(status.Executed_Gtid_Set,executed);
    },opts);
    await withCluster(async ({primary,replicas:[r]})=>{
      await r.query("START REPLICA IO_THREAD");
      await primary.query("INSERT INTO pending_rows VALUES(4,'new')");
      assert.deepEqual(await r.query(rows),[{id:1,v:"changed"},{id:3,v:null},{id:4,v:"new"}]);
    },opts);
  });
}

test("clusterDir resumes a partially applied relay across a second restart", async t => {
  const opts={executable,clusterDir:await clusterDirectory(t),replicas:1};
  let first;
  await withCluster(async ({primary,replicas:[r]})=>{
    await primary.query("CREATE TABLE staged(id INT PRIMARY KEY)");
    await r.query("STOP REPLICA SQL_THREAD");
    await primary.query("INSERT INTO staged VALUES(1)");
    first=(await r.query("SHOW REPLICA STATUS"))[0].Retrieved_Gtid_Set;
    await primary.query("INSERT INTO staged VALUES(2)");
  },opts);
  await withCluster(async ({primary,replicas:[r]})=>{
    await r.query("START REPLICA SQL_THREAD UNTIL SQL_AFTER_GTIDS=?",[first]);
    const [status]=await r.query("SHOW REPLICA STATUS");
    assert.equal(status.Last_IO_Errno,0);
    assert.equal(status.Replica_SQL_Running,"No");
    assert.deepEqual(await r.query("SELECT * FROM staged"),[{id:1}]);
    await primary.query("INSERT INTO staged VALUES(3)");
  },opts);
  await withCluster(async ({replicas:[r]})=>{
    await r.query("START REPLICA SQL_THREAD");
    assert.deepEqual(await r.query("SELECT * FROM staged ORDER BY id"),[{id:1},{id:2},{id:3}]);
    assert.equal((await r.query("SHOW REPLICA STATUS"))[0].Last_IO_Errno,0);
  },opts);
});

test("clusterDir preserves a delayed relay until RESET REPLICA discards it", async t => {
  const opts={executable,clusterDir:await clusterDirectory(t),replicas:1};
  await withCluster(async ({primary,replicas:[r]})=>{
    await primary.query("CREATE TABLE delayed_rows(id INT PRIMARY KEY)");
    await r.query("STOP REPLICA");
    await r.query("CHANGE REPLICATION SOURCE TO SOURCE_DELAY=3600");
    await r.query("START REPLICA");
    await primary.query("INSERT INTO delayed_rows VALUES(1)");
  },opts);
  await withCluster(async ({replicas:[r]})=>{
    assert.deepEqual(await r.query("SELECT * FROM delayed_rows"),[]);
    assert.equal((await r.query("SHOW REPLICA STATUS"))[0].Last_IO_Errno,0);
    await r.query("STOP REPLICA");
    await r.query("RESET REPLICA");
  },opts);
  await withCluster(async ({replicas:[r]})=>{
    await r.query("START REPLICA");
    assert.equal((await r.query("SHOW REPLICA STATUS"))[0].Last_IO_Errno,13114);
    assert.deepEqual(await r.query("SELECT * FROM delayed_rows"),[]);
  },opts);
});

test("clusterDir replays independent source queues and republishes each row event once", async t => {
  const opts={executable,binlog:true,clusterDir:await clusterDirectory(t),
    nodes:[{alias:"east"},{alias:"west"},{alias:"target"}]};
  await withCluster(async ({nodes:[east,west,target]})=>{
    for (const node of [west,target]) {
      await node.query("STOP REPLICA");
      await node.query("RESET REPLICA ALL");
    }
    await west.query("SET GLOBAL read_only=0");
    for (const name of ["east","west"]) {
      await target.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST=?, SOURCE_AUTO_POSITION=1 FOR CHANNEL ?",[name,name]);
    }
    await target.query("START REPLICA");
    await east.query("CREATE TABLE eastern(id INT PRIMARY KEY)");
    await west.query("CREATE TABLE western(id INT PRIMARY KEY)");
    await target.query("STOP REPLICA SQL_THREAD");
    await east.query("INSERT INTO eastern VALUES(1)");
    await west.query("INSERT INTO western VALUES(2)");
  },opts);
  await withCluster(async ({nodes:[,,target]})=>{
    await target.query("START REPLICA SQL_THREAD FOR CHANNEL 'west'");
    assert.deepEqual(await target.query("SELECT * FROM western"),[{id:2}]);
    assert.deepEqual(await target.query("SELECT * FROM eastern"),[]);
    await target.query("START REPLICA SQL_THREAD FOR CHANNEL 'east'");
    assert.deepEqual(await target.query("SELECT * FROM eastern"),[{id:1}]);
    const events=await target.query("SHOW BINLOG EVENTS IN 'binlog.000002'");
    assert.equal(events.filter(e=>e.Event_type==="Write_rows").length,2);
  },opts);
});

test("clusterDir skips an already committed relay after a stale topology save", async t => {
  const {readFile,writeFile}=await import("node:fs/promises");
  const {join}=await import("node:path");
  const opts={executable,clusterDir:await clusterDirectory(t),replicas:1};
  const topology=join(opts.clusterDir,"mylitedb-cluster-v1.json");
  await withCluster(async ({primary,replicas:[r]})=>{
    await primary.query("CREATE TABLE once_only(id INT PRIMARY KEY)");
    await r.query("STOP REPLICA SQL_THREAD");
    await primary.query("INSERT INTO once_only VALUES(1)");
    await r.query("STOP REPLICA IO_THREAD");
    await assert.rejects(primary.query("RESET BINARY LOGS AND GTIDS"),{errno:3081});
  },opts);
  const pending=await readFile(topology);
  await withCluster(async ({replicas:[r]})=>{
    await r.query("START REPLICA SQL_THREAD");
    assert.deepEqual(await r.query("SELECT * FROM once_only"),[{id:1}]);
  },opts);
  // Model a crash after the replica snapshot but before relay cleanup.
  await writeFile(topology,pending);
  await withCluster(async ({replicas:[r]})=>{
    await r.query("START REPLICA");
    const [status]=await r.query("SHOW REPLICA STATUS");
    assert.equal(status.Last_SQL_Errno,0);
    assert.equal(status.Last_IO_Errno,0);
    assert.deepEqual(await r.query("SELECT * FROM once_only"),[{id:1}]);
  },opts);
});

test("recovered relay stops at original source offsets on both sides of rotation", async t => {
  const {queueRows,replayRows}=await import("./differential/relay-restart.mjs");
  const opts={executable,binlog:true,clusterDir:await clusterDirectory(t),replicas:1};
  const stops=await withCluster(async ({primary,replicas:[r]})=>{
    const pending=await queueRows(sql=>primary.query(sql),sql=>r.query(sql));
    process.kill(primary.pid,"SIGKILL");
    return pending;
  },opts);
  await withCluster(async ({primary,replicas:[r]})=>{
    const [state]=await r.query("SHOW REPLICA STATUS");
    assert.equal(state.Read_Source_Log_Pos,stops.at(-1).Position);
    assert.equal(state.Source_Log_File,stops.at(-1).File);
    assert.equal(state.Pending_Transactions,3);
    await replayRows(sql=>r.query(sql),stops);
    await r.query("START REPLICA");
    await primary.query("INSERT INTO relay_test.t VALUES(4)");
    assert.deepEqual(await r.query("SELECT id FROM relay_test.t ORDER BY id"),[1,2,3,4].map(id=>({id})));
  },opts);
});

test("partially replayed relay keeps the executed file before rotation across another restart", async t => {
  const {queueRows}=await import("./differential/relay-restart.mjs");
  const opts={executable,binlog:true,clusterDir:await clusterDirectory(t),replicas:1};
  const [first,second]=await withCluster(({primary,replicas:[r]})=>
    queueRows(sql=>primary.query(sql),sql=>r.query(sql)),opts);
  const until = ({File,Position}) =>
    `START REPLICA SQL_THREAD UNTIL SOURCE_LOG_FILE='${File}', SOURCE_LOG_POS=${Position}`;
  await withCluster(async ({replicas:[r]})=>{
    await r.query(until(first));
    assert.deepEqual(await r.query("SELECT id FROM relay_test.t"),[{id:1}]);
  },opts);
  await withCluster(async ({replicas:[r]})=>{
    const [state]=await r.query("SHOW REPLICA STATUS");
    assert.equal(state.Relay_Source_Log_File,first.File);
    assert.equal(state.Exec_Source_Log_Pos,first.Position);
    await r.query(until(first));
    assert.deepEqual(await r.query("SELECT id FROM relay_test.t"),[{id:1}]);
    await r.query(until(second));
    assert.deepEqual(await r.query("SELECT id FROM relay_test.t ORDER BY id"),[{id:1},{id:2}]);
  },opts);
});

for (const binlogAccounts of [false,true]) {
  test(`clusterDir replays pending schema, rows and accounts with account export=${binlogAccounts}`, async t=>{
    const {readFile}=await import("node:fs/promises");
    const {join}=await import("node:path");
    const opts={executable,binlog:true,binlogAccounts,clusterDir:await clusterDirectory(t),replicas:1};
    const password=crypto.randomUUID();
    const sql="SELECT id,label FROM relay_app.items ORDER BY id";
    await withCluster(async ({primary,replicas:[r]})=>{
      await r.query("STOP REPLICA SQL_THREAD");
      await primary.query("CREATE DATABASE relay_app");
      await primary.query("CREATE TABLE relay_app.items(id INT PRIMARY KEY)");
      await primary.query("INSERT INTO relay_app.items VALUES(1)");
      await primary.query("ALTER TABLE relay_app.items ADD COLUMN label VARCHAR(20) DEFAULT 'old'");
      await primary.query("INSERT INTO relay_app.items VALUES(2,'new')");
      await primary.query("CREATE USER 'reader'@'%' IDENTIFIED BY ?",[password]);
      await primary.query("GRANT SELECT ON relay_app.* TO 'reader'@'%'");
      await r.query("STOP REPLICA IO_THREAD");
      const saved=await readFile(join(opts.clusterDir,"mylitedb-cluster-v1.json"),"utf8");
      assert.equal(saved.includes(password),false);
      if (binlogAccounts) process.kill(primary.pid,"SIGKILL");
    },opts);
    await withCluster(async ({replicas:[r]})=>{
      assert.equal((await r.query("SHOW REPLICA STATUS"))[0].Pending_Transactions,7);
      await r.query("START REPLICA SQL_THREAD");
      const [state]=await r.query("SHOW REPLICA STATUS");
      assert.equal(state.Last_SQL_Error,"");
      assert.equal(state.Pending_Transactions,0);
      assert.deepEqual(await r.query(sql),[{id:1,label:"old"},{id:2,label:"new"}]);
      const client=await r.connect({user:"reader",password,database:"relay_app"});
      try {
        assert.deepEqual((await client.query(sql))[0],[{id:1,label:"old"},{id:2,label:"new"}]);
      } finally {await client.end();}
    },opts);
    await withCluster(async ({primary,replicas:[r]})=>{
      await r.query("START REPLICA");
      await primary.query("INSERT INTO relay_app.items VALUES(3,'after')");
      assert.equal((await r.query(sql)).length,3);
    },opts);
  });
}

test("recovered metadata keeps unrelated replica objects and stops on a conflicting table",async t=>{
  const opts={executable,clusterDir:await clusterDirectory(t),replicas:1};
  await withCluster(async ({primary,replicas:[r]})=>{
    await r.query("STOP REPLICA SQL_THREAD");
    await primary.query("CREATE TABLE ok_table(id INT PRIMARY KEY)");
    await primary.query("CREATE TABLE local_data(id INT PRIMARY KEY)");
    await primary.query("CREATE TABLE not_applied(id INT PRIMARY KEY)");
    await r.query("STOP REPLICA IO_THREAD");
  },opts);
  await withCluster(async ({replicas:[r]})=>{
    await r.query("SET GLOBAL read_only=0");
    await r.query("CREATE TABLE local_data(value INT)");
    await r.query("INSERT INTO local_data VALUES(42)");
    await r.query("START REPLICA SQL_THREAD");
    const [status]=await r.query("SHOW REPLICA STATUS");
    assert.match(status.Last_SQL_Error,/metadata conflicts/);
    assert.equal(status.Replica_SQL_Running,"No");
    assert.deepEqual(await r.query("SELECT * FROM ok_table"),[]);
    assert.deepEqual(await r.query("SELECT * FROM local_data"),[{value:42}]);
    assert.deepEqual(await r.query("SHOW TABLES LIKE 'not_applied'"),[]);
  },opts);
});

test("recovered schema accepts subsequent live ALTER and account changes",async t=>{
  const opts={executable,clusterDir:await clusterDirectory(t),replicas:1};
  await withCluster(async ({primary,replicas:[r]})=>{
    await r.query("STOP REPLICA SQL_THREAD");
    await primary.query("CREATE TABLE pending_ddl(id INT PRIMARY KEY)");
    await primary.query("INSERT INTO pending_ddl VALUES(7)");
    await primary.query("CREATE ROLE 'pending_role'");
    await primary.query("CREATE USER 'relay_login'@'%' IDENTIFIED BY 'fixture'");
    await primary.query("GRANT SELECT ON ddl_test.* TO 'pending_role'");
    await primary.query("GRANT 'pending_role' TO 'relay_login'@'%'");
    await primary.query("SET DEFAULT ROLE ALL TO 'relay_login'@'%'");
  },opts);
  await withCluster(async ({primary,replicas:[r]})=>{
    await r.query("START REPLICA SQL_THREAD");
    const [state]=await r.query("SHOW REPLICA STATUS");
    assert.equal(state.Last_SQL_Error,"");
    assert.equal(state.Last_IO_Errno,0);
    const client=await r.connect({user:"relay_login",password:"fixture"});
    try { assert.deepEqual((await client.query("SELECT id FROM pending_ddl"))[0],[{id:7}]); }
    finally {await client.end();}
    await primary.query("ALTER TABLE pending_ddl ADD COLUMN label INT DEFAULT 3");
    await primary.query("ALTER USER 'relay_login'@'%' ACCOUNT LOCK");
    assert.equal((await r.query("SHOW REPLICA STATUS"))[0].Last_SQL_Error,"");
    assert.deepEqual(await r.query("SELECT * FROM pending_ddl"),[{id:7,label:3}]);
    await assert.rejects(r.connect({user:"relay_login",password:"fixture"}),{errno:3118});
  },opts);
});

test("reapplying a table filter before recovery excludes queued CREATE, rows, ALTER and DROP",async t=>{
  const opts={executable,binlog:true,clusterDir:await clusterDirectory(t),replicas:1};
  await withCluster(async ({primary,replicas:[r]})=>{
    await r.query("STOP REPLICA SQL_THREAD");
    await primary.query("CREATE TABLE skip_queue(id INT PRIMARY KEY)");
    await primary.query("CREATE TABLE keep_queue(id INT PRIMARY KEY)");
    await primary.query("INSERT INTO skip_queue VALUES(1)");
    await primary.query("INSERT INTO keep_queue VALUES(2)");
    await primary.query("ALTER TABLE skip_queue ADD COLUMN label INT DEFAULT 3");
    await primary.query("DROP TABLE skip_queue");
  },opts);
  await withCluster(async ({replicas:[r]})=>{
    await r.query("CHANGE REPLICATION FILTER REPLICATE_IGNORE_TABLE=(ddl_test.skip_queue)");
    await r.query("START REPLICA SQL_THREAD");
    const [state]=await r.query("SHOW REPLICA STATUS");
    assert.equal(state.Last_SQL_Error,"");
    assert.equal(state.Pending_Transactions,0);
    assert.deepEqual(await r.query("SHOW TABLES LIKE 'skip_queue'"),[]);
    assert.deepEqual(await r.query("SELECT * FROM keep_queue"),[{id:2}]);
    const events=await r.query("SHOW BINLOG EVENTS IN 'binlog.000002'");
    assert.equal(events.filter(e=>e.Event_type==="Write_rows").length,1);
    assert.ok(!events.some(e=>e.Info?.includes("skip_queue")));
  },opts);
});

test("failed cluster reseed leaves the previous data, log and source in place", async t => {
  const {mkdir,readFile,rename,rmdir}=await import("node:fs/promises");
  const {join}=await import("node:path");
  const clusterDir=await clusterDirectory(t);
  const opts={executable,clusterDir,binlog:true,nodes:[{alias:"west"},{alias:"target"}]};
  const topology=join(clusterDir,"mylitedb-cluster-v1.json");
  const data=join(clusterDir,"node-1","mylitedb-tables-v1.json");
  const staged=join(clusterDir,"node-1","mylitedb-tables-alt-v1.json");
  const read="SELECT id FROM seed_test ORDER BY id";
  await withCluster(async cluster=>{
    const [primary,r]=cluster.nodes;
    await primary.query("CREATE TABLE seed_test(id INT PRIMARY KEY)");
    await primary.query("INSERT INTO seed_test VALUES(1)");
    await r.query("STOP REPLICA");
    await r.query("RESET REPLICA ALL");
    await r.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='west', SOURCE_AUTO_POSITION=1 FOR CHANNEL 'original'");
    await primary.query("INSERT INTO seed_test VALUES(2)");
    const [before]=await r.query("SHOW BINARY LOG STATUS");
    await r.crash();
    const original=await readFile(data);
    await mkdir(staged);
    try {
      await assert.rejects(cluster.reseed(0),/Failed to save table snapshot/);
    } finally { await rmdir(staged); }
    await rename(topology,topology+".save");
    await mkdir(topology);
    try {
      await assert.rejects(cluster.reseed(0),/Failed to save cluster topology/);
    } finally {
      await rmdir(topology);
      await rename(topology+".save",topology);
    }
    assert.deepEqual(await readFile(data),original);
    await assert.rejects(readFile(staged),{code:"ENOENT"});
    await r.restart();
    assert.deepEqual(await r.query(read),[{id:1}]);
    assert.deepEqual((await r.query("SHOW BINARY LOG STATUS"))[0],before);
    assert.equal((await r.query("SHOW REPLICA STATUS"))[0].Channel_Name,"original");
  },opts);
  await withCluster(async ({replicas:[r]})=>{
    assert.deepEqual(await r.query(read),[{id:1}]);
    const [state]=await r.query("SHOW REPLICA STATUS");
    assert.equal(state.Channel_Name,"original");
    assert.equal(state.Replica_IO_Running,"No");
  },opts);
});

test("clusterDir uses only the snapshot selected by the reseed topology after a crash",async t=>{
  const {readFile,writeFile,rename}=await import("node:fs/promises");
  const {join}=await import("node:path");
  const clusterDir=await clusterDirectory(t);
  const opts={executable,clusterDir,binlog:true,replicas:1};
  const data=join(clusterDir,"node-1","mylitedb-tables-v1.json");
  const alternate=join(clusterDir,"node-1","mylitedb-tables-alt-v1.json");
  const read="SELECT id FROM seed_slots ORDER BY id";
  let previous;
  await withCluster(async cluster=>{
    const [primary,r]=cluster.nodes;
    await primary.query("CREATE TABLE seed_slots(id INT PRIMARY KEY)");
    await r.query("STOP REPLICA");
    await primary.query("INSERT INTO seed_slots VALUES(1)");
    await r.crash();
    previous=await readFile(data);
    await cluster.reseed(0);
    process.kill(primary.pid,"SIGKILL");
  },opts);
  // Simulate exiting after switching the topology but before cleanup.
  await writeFile(data,previous);
  await withCluster(async cluster=>{
    const [primary,r]=cluster.nodes;
    assert.deepEqual(await r.query(read),[{id:1}]);
    await primary.query("INSERT INTO seed_slots VALUES(2)");
    assert.deepEqual(await r.query(read),[{id:1},{id:2}]);
    const [status]=await r.query("SHOW BINARY LOG STATUS");
    const events=await r.query("SHOW BINLOG EVENTS IN ?",[status.File]);
    assert.equal(events.filter(e=>e.Event_type==="Write_rows").length,1);
    await r.crash();
    await primary.query("INSERT INTO seed_slots VALUES(3)");
    await cluster.reseed(0);
  },opts);
  // Simulate an interrupted third reseed, before switching the topology.
  await writeFile(alternate,previous);
  await rename(data,data+".away");
  await assert.rejects(withCluster(async()=>{},opts),/Missing active table snapshot/);
  await rename(data+".away",data);
  await withCluster(async ({primary,replicas:[r]})=>{
    assert.deepEqual(await r.query(read),[{id:1},{id:2},{id:3}]);
    await primary.query("INSERT INTO seed_slots VALUES(4)");
    assert.deepEqual(await r.query(read),await primary.query(read));
  },opts);
});

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version+" reseed keeps replica identity and publishes accounts and GTIDs before promotion",async t=>{
    const opts={executable,clusterDir:await clusterDirectory(t),version,replicas:1,binlog:true,binlogAccounts:true};
    let uuid;
    await withCluster(async cluster=>{
      const [primary,r]=cluster.nodes;
      uuid=(await r.query("SELECT @@server_uuid AS id"))[0].id;
      await r.query("STOP REPLICA");
      await primary.query("CREATE TABLE new_seed(id INT PRIMARY KEY)");
      await primary.query("INSERT INTO new_seed VALUES(3)");
      await primary.query("CREATE USER 'seed_reader'@'%' IDENTIFIED BY 'fixture'");
      await primary.query("GRANT SELECT ON ddl_test.* TO 'seed_reader'@'%'");
      await r.crash();
      await cluster.reseed(0);
    },opts);
    await withCluster(async cluster=>{
      const [primary,r]=cluster.nodes;
      assert.equal((await r.query("SELECT @@server_uuid AS id"))[0].id,uuid);
      const executed=async node=>(await node.query("SHOW BINARY LOG STATUS"))[0].Executed_Gtid_Set;
      assert.equal(await executed(r),await executed(primary));
      const reader=await r.connect({user:"seed_reader",password:"fixture"});
      try {assert.deepEqual((await reader.query("SELECT * FROM new_seed"))[0],[{id:3}]);}
      finally {await reader.end();}
      await cluster.promote(0);
      await r.query("INSERT INTO new_seed VALUES(4)");
      assert.deepEqual(await primary.query("SELECT * FROM new_seed ORDER BY id"),[{id:3},{id:4}]);
    },opts);
    await withCluster(async cluster=>{
      assert.equal(cluster.primary,cluster.nodes[1]);
      assert.deepEqual(await cluster.primary.query("SELECT * FROM new_seed ORDER BY id"),[{id:3},{id:4}]);
    },opts);
  });
}

test("reseed cannot orphan a downstream relay that still needs the old source log",async t=>{
  const opts={executable,clusterDir:await clusterDirectory(t),
    nodes:[{alias:"primary"},{alias:"middle"},{alias:"leaf"}]};
  await withCluster(async cluster=>{
    const [,middle,leaf]=cluster.nodes;
    for(const node of [middle,leaf]){
      await node.query("STOP REPLICA");
      await node.query("RESET REPLICA ALL");
    }
    await middle.query("SET GLOBAL read_only=0");
    await leaf.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='middle', SOURCE_AUTO_POSITION=1");
    await leaf.query("START REPLICA");
    await middle.query("CREATE TABLE relay_only(id INT PRIMARY KEY)");
    await leaf.query("STOP REPLICA SQL_THREAD");
    await middle.query("INSERT INTO relay_only VALUES(1)");
    await middle.crash();
    await assert.rejects(cluster.reseed(0),/pending downstream relay/);
  },opts);
  await withCluster(async ({nodes:[,,leaf]})=>{
    await leaf.query("START REPLICA SQL_THREAD");
    assert.deepEqual(await leaf.query("SELECT * FROM relay_only"),[{id:1}]);
  },opts);
});

async function unfinishedCluster(t, options={}) {
  const {createServer}=await import("node:net");
  const {once}=await import("node:events");
  const {readFile}=await import("node:fs/promises");
  const {join}=await import("node:path");
  const clusterDir=await clusterDirectory(t);
  const opts={executable,clusterDir,replicas:2,binlog:true,...options};
  // Binding fails after the initial images are saved and before the final
  // topology is published. No runtime fault injection hook is required.
  const busy=createServer().listen(0,"127.0.0.1");
  await once(busy,"listening");
  try {
    await assert.rejects(withCluster(async()=>{}, {...opts,port:busy.address().port}),
      /in use|permitted|AddrInUse/i);
  } finally { busy.close(); }
  const file=join(clusterDir,"mylitedb-cluster-v1.json");
  const node=i=>join(clusterDir,"node-"+i,"mylitedb-tables-v1.json");
  const text=await readFile(file,"utf8");
  const {initializing}=JSON.parse(text.slice(text.indexOf("\n")+1));
  assert.equal(initializing.uuids.length,3);
  return {opts,file,node,text,uuids:initializing.uuids};
}

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version+" clusterDir resumes interrupted initialization from the original seed",async t=>{
    const {readFile,unlink}=await import("node:fs/promises");
    const initSql="CREATE TABLE boot_rows(id INT PRIMARY KEY); INSERT INTO boot_rows VALUES(7); "+
      "CREATE USER 'boot_reader'@'%' IDENTIFIED BY 'private-boot-fixture'; GRANT SELECT ON boot_db.* TO 'boot_reader'@'%'";
    const {opts,file,node,text,uuids}=await unfinishedCluster(t,{
      version,database:"boot_db",password:"private-launch-fixture",initSql,
    });
    assert.equal(text.includes("private-launch-fixture"),false);
    assert.equal(text.includes("private-boot-fixture"),false);
    // Model an interruption after saving only the first node.
    await unlink(node(1));
    await unlink(node(2));
    const retry={...opts,password:"fresh-launch-fixture",initSql:"INVALID INIT MUST NOT RUN"};
    await withCluster(async cluster=>{
      for(const [i,n] of cluster.nodes.entries()){
        assert.equal((await n.query("SELECT @@server_uuid AS id"))[0].id,uuids[i]);
        const reader=await n.connect({user:"boot_reader",password:"private-boot-fixture",database:"boot_db"});
        try { assert.deepEqual((await reader.query("SELECT * FROM boot_rows"))[0],[{id:7}]); }
        finally {await reader.end();}
      }
      await cluster.primary.query("INSERT INTO boot_rows VALUES(8)");
      await cluster.waitForReplication();
    },retry);
    assert.equal((await readFile(file,"utf8")).includes('"initializing"'),false);
    await withCluster(async ({nodes})=>{
      for (const n of nodes)
        assert.deepEqual(await n.query("SELECT * FROM boot_rows ORDER BY id"),[{id:7},{id:8}]);
    },retry);
  });
}

test("clusterDir refuses unrelated snapshots and changed identities during initialization",async t=>{
  const {copyFile,readFile,unlink}=await import("node:fs/promises");
  const {opts,file,node,text}=await unfinishedCluster(t);
  await assert.rejects(withCluster(async()=>{}, {...opts,replicas:1}), /Incompatible cluster topology/);
  await copyFile(node(0),node(1));
  await assert.rejects(withCluster(async()=>{},opts), /Mismatched initializing cluster node/);
  assert.equal(await readFile(file,"utf8"),text);
  const original=await readFile(node(1));
  await unlink(file);
  await unlink(node(0));
  await assert.rejects(withCluster(async()=>{},opts), /Cluster snapshot without topology/);
  await assert.rejects(readFile(node(0)),{code:"ENOENT"});
  await assert.rejects(readFile(file),{code:"ENOENT"});
  assert.deepEqual(await readFile(node(1)),original);
});

test("clusterDir recovers before the first node write and rejects a missing node after publication", async t=>{
  const {unlink}=await import("node:fs/promises");
  const {opts,node,uuids}=await unfinishedCluster(t,{
    binlog:false, coPrimary:true, initSql:"CREATE TABLE seeded(id INT); INSERT INTO seeded VALUES(5)",
  });
  for(const i of [0,1,2]) await unlink(node(i));
  await withCluster(async ({nodes})=>{
    for(const [i,n] of nodes.entries()){
      assert.equal((await n.query("SELECT @@server_uuid AS id"))[0].id,uuids[i]);
      assert.deepEqual(await n.query("SELECT * FROM seeded"),[{id:5}]);
    }
    await nodes[1].query("INSERT INTO seeded VALUES(6)");
    assert.deepEqual(await nodes[0].query("SELECT * FROM seeded ORDER BY id"),[{id:5},{id:6}]);
  },{...opts,initSql:undefined});
  await unlink(node(2));
  await assert.rejects(withCluster(async()=>{},opts),/Missing or mismatched cluster node snapshot/);
});

for (const binlog of [false,true]) {
  test(`clusterDir rewrites queued and live table DDL after restart with binlog=${binlog}`, async t=>{
    const opts={executable,clusterDir:await clusterDirectory(t),replicas:1,binlog};
    const rewrite="CHANGE REPLICATION FILTER REPLICATE_REWRITE_DB=((ddl_test,mirror))";
    const read="SELECT * FROM mirror.orders ORDER BY id";
    await withCluster(async ({primary,replicas:[r]})=>{
      await primary.query("CREATE DATABASE mirror");
      await r.query("STOP REPLICA SQL_THREAD");
      await primary.query("CREATE TABLE orders(id INT PRIMARY KEY)");
      await primary.query("INSERT INTO orders VALUES(1)");
      await primary.query("ALTER TABLE orders ADD COLUMN qty INT DEFAULT 7");
      await primary.query("INSERT INTO orders VALUES(2,9)");
      await primary.query("CREATE TABLE ddl_test.explicit_name(id INT)");
    },opts);
    await withCluster(async ({primary,replicas:[r]})=>{
      const start=binlog && (await r.query("SHOW BINARY LOG STATUS"))[0];
      await r.query(rewrite);
      await r.query("START REPLICA SQL_THREAD");
      const [state]=await r.query("SHOW REPLICA STATUS");
      assert.equal(state.Last_SQL_Error,"");
      assert.equal(state.Pending_Transactions,0);
      assert.deepEqual(await r.query(read),[{id:1,qty:7},{id:2,qty:9}]);
      assert.deepEqual(await r.query("SHOW TABLES LIKE 'orders'"),[]);
      assert.deepEqual(await r.query("SELECT * FROM ddl_test.explicit_name"),[]);
      if (binlog && (await import("node:zlib")).crc32) {
        await withServer(async sink=>{
          let cursor={file:start.File,position:start.Position};
          for (const changes of [0,1,0,1]) {
            const batch=await sink.pullBinlog(await r.connect(),cursor,{ddlSchema:"mirror"});
            assert.equal(batch.changes,changes);
            cursor=batch.cursor;
          }
          assert.deepEqual(await sink.query(read),await r.query(read));
        },{executable,initSql:"CREATE DATABASE mirror"});
      }
      await primary.query("ALTER TABLE orders ADD COLUMN active INT DEFAULT 1");
      await primary.query("INSERT INTO orders VALUES(3,5,0)");
      assert.equal((await r.query("SHOW REPLICA STATUS"))[0].Last_SQL_Error,"");
      assert.deepEqual((await r.query(read))[2],{id:3,qty:5,active:0});
      await r.query("STOP REPLICA SQL_THREAD");
      await primary.query("DROP TABLE orders");
    },opts);
    await withCluster(async ({replicas:[r]})=>{
      assert.equal((await r.query(read)).length,3);
      await r.query(rewrite);
      await r.query("START REPLICA SQL_THREAD");
      assert.equal((await r.query("SHOW REPLICA STATUS"))[0].Last_SQL_Error,"");
      assert.deepEqual(await r.query("SHOW TABLES FROM mirror LIKE 'orders'"),[]);
    },opts);
  });
}

test("rewritten relay ALTER preserves destination rows on conflict", async t=>{
  const opts={executable,clusterDir:await clusterDirectory(t),replicas:1};
  const rewrite="CHANGE REPLICATION FILTER REPLICATE_REWRITE_DB=((ddl_test,mirror))";
  await withCluster(async ({primary,replicas:[r]})=>{
    await primary.query("CREATE DATABASE mirror");
    await r.query("STOP REPLICA SQL_THREAD");
    await r.query(rewrite);
    await r.query("START REPLICA SQL_THREAD");
    await primary.query("CREATE TABLE inventory(id INT PRIMARY KEY)");
    await primary.query("INSERT INTO inventory VALUES(1)");
    assert.deepEqual(await r.query("SELECT * FROM mirror.inventory"),[{id:1}]);
    await r.query("STOP REPLICA SQL_THREAD");
    await primary.query("ALTER TABLE inventory ADD COLUMN qty INT DEFAULT 7");
  },opts);
  await withCluster(async ({replicas:[r]})=>{
    await r.query("SET GLOBAL read_only=0");
    await r.query("INSERT INTO mirror.inventory VALUES(42)");
    await r.query(rewrite);
    await r.query("START REPLICA SQL_THREAD");
    const [state]=await r.query("SHOW REPLICA STATUS");
    assert.match(state.Last_SQL_Error,/metadata conflicts/);
    assert.equal(state.Replica_SQL_Running,"No");
    assert.deepEqual(await r.query("SELECT * FROM mirror.inventory ORDER BY id"),[{id:1},{id:42}]);
  },opts);
});

async function reopenGroup(t,version,binlog,check,scenario,beforeShutdown) {
  const {coldGroup}=await import("./differential/group-replication.mjs");
  const login=scenario?.startsWith("accounts")?{user:"cold_reader",password:(await import("node:crypto")).randomBytes(16).toString("hex"),database:"gr_test"}:null;
  const options=async ()=>{
    const dataDir=await clusterDirectory(t);
    return {version,binlog,binlogAccounts:!!login && scenario!=="accounts disabled",executable,dataDir,persistedGlobalsDir:dataDir};
  };
  const first=await options(),second=await options();
  let port=33060;
  const run=(phase,...servers)=>coldGroup(servers.map(n=>({port:n.port,query:n.query.bind(n)})),version,()=>++port,phase,login || (scenario?.startsWith("archive")?"archive":scenario==="catch-up"));
  await withServer(a=>withServer(async b=>{
    first.port=a.port;
    second.port=b.port;
    if (login) {
      await b.query("SET SESSION sql_log_bin=OFF");
      await b.query("CREATE ROLE 'member_only'");
      await b.query("SET SESSION sql_log_bin=ON");
    }
    await run(0,a,b);
    await beforeShutdown?.(a,b);
    if (scenario==="missing transaction") {
      await a.query("SET GLOBAL read_only=OFF");
      await a.query("INSERT INTO gr_test.cold VALUES(10)");
    }
    if (scenario==="accounts conflict") {
      await b.query("SET GLOBAL read_only=OFF");
      await b.query("SET SESSION sql_log_bin=OFF");
      await b.query("CREATE USER 'cold_reader'@'%' ACCOUNT LOCK");
    }
    if (scenario==="archive purged") {
      await a.query("FLUSH BINARY LOGS");
      const [{File}]=await a.query("SHOW BINARY LOG STATUS");
      await a.query("PURGE BINARY LOGS TO ?",[File]);
    }
    if (scenario==="unlogged row" || scenario==="archive divergent") {
      await b.query("SET GLOBAL read_only=OFF");
      await b.query("SET SESSION sql_log_bin=OFF");
      await b.query("INSERT INTO gr_test.cold VALUES(10)");
    }
  },second),first);
  if (scenario==="duplicate identity") {
    const {copyFile}=await import("node:fs/promises");
    const {join}=await import("node:path");
    // Clone the complete node identity so startup reaches the duplicate UUID check.
    for (const file of ["mylitedb-tables-v1.json", ".mylitedb-accounts-v1.key"]) {
      await copyFile(join(first.dataDir,file),join(second.dataDir,file));
    }
  }
  await withServer(async a=>{
    await run(1,a);
    await check(a,second,run,login,first);
  },first);
}

for (const version of ["8.4","9.7","26.7","26.10"]) {
  for (const binlog of [false,true]) {
    for (const scenario of binlog?["catch-up","archive"]:["catch-up"]) {
      test(version+" cold group "+scenario+" with binlog="+binlog,async t=>{
        await reopenGroup(t,version,binlog,async (a,second,run)=>{
          await withServer(async b=>{
            const members=await b.query("SELECT MEMBER_STATE FROM performance_schema.replication_group_members");
            assert.equal(members.length,2);
            if (binlog) {
              const events=await b.query("SHOW BINLOG EVENTS IN 'binlog.000002'");
              assert.equal(events.filter(e=>e.Event_type==="Write_rows").length,1);
              assert.equal(events.filter(e=>e.Event_type==="Update_rows").length,1);
              assert.equal(events.filter(e=>e.Event_type==="Query" && /ALTER TABLE/i.test(e.Info)).length,1);
            }
            await run(2,a,b);
          },second);
          await withServer(async b=>{
            assert.deepEqual(await b.query("SELECT * FROM gr_test.cold ORDER BY id"),[{id:1,qty:7},{id:2,qty:7}]);
          },{...second,persistedGlobalsDir:undefined});
        },scenario);
      });
    }
    test(version+" cold group restart with binlog="+binlog,async t=>{
      await reopenGroup(t,version,binlog,async (a,second,run)=>{
        await withServer(async b=>{
          assert.equal((await b.query("SELECT MEMBER_STATE FROM performance_schema.replication_group_members"))[0].MEMBER_STATE,"ONLINE");
          await run(2,a,b);
        },second);
      });
    });
  }
}

for (const failure of ["missing transaction","unlogged row","duplicate identity","purged history","expired history"]) {
  test("cold group restart refuses "+failure,async t=>{
    await reopenGroup(t,"8.4",true,async (a,second)=>{
      if (failure==="purged history") {
        await a.query("INSERT INTO gr_test.cold VALUES(11)");
        await a.query("FLUSH BINARY LOGS");
        const [{File}]=await a.query("SHOW BINARY LOG STATUS");
        await a.query("PURGE BINARY LOGS TO ?",[File]);
      }
      if (failure==="expired history") {
        for (let id=2;id<=258;id++) await a.query("UPDATE gr_test.cold SET id=?",[id]);
      }
      if (failure==="unlogged row") await a.query("INSERT INTO gr_test.cold VALUES(11)");
      await withServer(async b=>{
        assert.deepEqual(await b.query("SELECT MEMBER_STATE FROM performance_schema.replication_group_members"),[{MEMBER_STATE:"OFFLINE"}]);
        await assert.rejects(b.query("START GROUP_REPLICATION"),{errno:3092});
        await assert.rejects(b.query("INSERT INTO gr_test.cold VALUES(99)"),{errno:1290});
        assert.deepEqual(await b.query("SELECT * FROM gr_test.cold ORDER BY id"),failure==="unlogged row"?[{id:1},{id:10}]:[{id:1}]);
        assert.deepEqual(await a.query("SELECT MEMBER_ROLE FROM performance_schema.replication_group_members"),[{MEMBER_ROLE:"PRIMARY"}]);
      },second);
    },failure);
  });
}


test("cold group replay retains the complete 256-transaction window",async t=>{
  await reopenGroup(t,"8.4",false,async (a,second)=>{
    for (let id=2;id<=257;id++) await a.query("UPDATE gr_test.cold SET id=?",[id]);
    await withServer(async b=>{
      assert.deepEqual(await b.query("SELECT * FROM gr_test.cold"),[{id:257}]);
      const history="SELECT @@gtid_executed AS ids";
      assert.deepEqual(await b.query(history),await a.query(history));
      await a.query("INSERT INTO gr_test.cold VALUES(258)");
      assert.deepEqual(await b.query("SELECT * FROM gr_test.cold ORDER BY id"),[{id:257},{id:258}]);
    },second);
  });
});

for (const scenario of ["archive disabled","archive purged","archive divergent"]) {
  test("cold group restart refuses "+scenario,async t=>{
    await reopenGroup(t,"8.4",scenario!=="archive disabled",async (a,second)=>{
      await withServer(async b=>{
        const history="SELECT @@gtid_executed AS ids";
        const before=await b.query(history);
        assert.deepEqual(await b.query("SELECT MEMBER_STATE FROM performance_schema.replication_group_members"),[{MEMBER_STATE:"OFFLINE"}]);
        await assert.rejects(b.query("START GROUP_REPLICATION"),{errno:3092});
        assert.deepEqual(await b.query(history),before);
        assert.deepEqual(await b.query("SELECT * FROM gr_test.cold ORDER BY id"),scenario==="archive divergent"?[{id:1},{id:10}]:[{id:1}]);
        assert.deepEqual(await a.query("SELECT id FROM gr_test.cold ORDER BY id"),[{id:1},{id:3}]);
      },second);
    },scenario);
  });
}

for (const version of ["8.4","9.7","26.7","26.10"]) {
  test(version+" group account recovery preserves local roles and replays grants",async t=>{
    await reopenGroup(t,version,true,async (a,second,run,login,first)=>{
      const {readFile}=await import("node:fs/promises");
      const {join}=await import("node:path");
      await withServer(async b=>{
        const members=await b.query("SELECT MEMBER_STATE FROM performance_schema.replication_group_members");
        assert.equal(members.length,2);
        login.connect=()=>b.connect({user:login.user,password:login.password,database:login.database});
        await run(2,a,b);
        assert.ok((await b.query("SHOW GRANTS FOR 'member_only'")).length);
        const events=await b.query("SHOW BINLOG EVENTS IN 'binlog.000002'");
        assert.ok(events.some(e=>e.Info==="Account authentication change (redacted)"));
        assert.ok(!JSON.stringify(events).includes(login.password));
      },second);
      await withServer(async b=>{
        const client=await b.connect({user:login.user,password:login.password,database:login.database});
        try {
          assert.deepEqual((await client.query("SELECT id FROM cold ORDER BY id"))[0],[{id:1},{id:2}]);
          await assert.rejects(client.query("INSERT INTO cold VALUES(9,1)"),{errno:1142});
        } finally { await client.end(); }
      },{...second,persistedGlobalsDir:undefined});
      for (const {dataDir} of [first,second]) {
        const file=await readFile(join(dataDir,"mylitedb-tables-v1.json"));
        assert.ok(!file.includes(login.password));
      }
    },"accounts");
  });
}

for (const scenario of ["accounts conflict","accounts disabled"]) {
  test("group recovery refuses "+scenario+" before applying any grant",async t=>{
    await reopenGroup(t,"8.4",true,async (a,second)=>{
      await withServer(async b=>{
        const history="SELECT @@gtid_executed AS ids";
        const before=await b.query(history);
        assert.deepEqual(await b.query("SELECT MEMBER_STATE FROM performance_schema.replication_group_members"),[{MEMBER_STATE:"OFFLINE"}]);
        await assert.rejects(b.query("START GROUP_REPLICATION"),{errno:3092});
        assert.deepEqual(await b.query(history),before);
        await assert.rejects(b.query("SHOW GRANTS FOR 'cold_readers'"),{errno:1141});
        assert.deepEqual(await b.query("SELECT id FROM gr_test.cold"),[{id:1}]);
        assert.ok((await b.query("SHOW GRANTS FOR 'member_only'")).length);
        if (scenario==="accounts conflict") {
          assert.deepEqual(await b.query("SELECT account_locked FROM mysql.user WHERE User='cold_reader'"),[{account_locked:"Y"}]);
        }
      },second);
    },scenario);
  });
}

for (const mode of ["file","gtid"]) {
  test("archived group recovery preserves the secondary's "+mode+" import checkpoint",async t=>{
    if (!(await import("node:zlib")).crc32) return t.skip("Node lacks crc32");
    const sourceOpts={executable,binlog:true,dataDir:await clusterDirectory(t),
      initSql:"CREATE DATABASE gr_test; CREATE TABLE gr_test.cold(id INT PRIMARY KEY, qty INT DEFAULT 7)"};
    const checkpoint="independent_feed";
    const start=mode==="file"?{file:"binlog.000001"}:{gtidSet:""};
    const read=b=>b.getBinlogCheckpoint(checkpoint);
    const pull=async (b,source,cursor=start)=>b.pullBinlog(await source.connect(),cursor,{checkpoint});
    let saved;
    await reopenGroup(t,"8.4",true,async (a,second,run)=>{
      assert.equal(await read(a),null);
      await withServer(async b=>{
        assert.equal((await b.query("SELECT MEMBER_STATE FROM performance_schema.replication_group_members")).length,2);
        assert.deepEqual(await read(b),saved);
        await run(2,a,b);
        assert.deepEqual(await read(b),saved);
      },second);
      const offline={...second,persistedGlobalsDir:undefined};
      await withServer(async source=>{
        await withServer(async b=>{
          assert.deepEqual(await read(b),saved);
          const batch=await pull(b,source);
          assert.equal(batch.changes,1);
          saved=batch.cursor;
          assert.deepEqual(await b.query("SELECT * FROM gr_test.cold ORDER BY id"),[{id:1,qty:7},{id:2,qty:7},{id:4,qty:12}]);
        },offline);
        await withServer(async b=>{
          assert.deepEqual(await read(b),saved);
          assert.equal((await pull(b,source)).changes,0);
        },offline);
      },sourceOpts);
    },"archive",async (a,b)=>{
      await withServer(async source=>{
        // The group already owns row 1. Mark that source transaction as
        // consumed so losing the checkpoint would attempt a duplicate insert.
        await source.query("INSERT INTO gr_test.cold VALUES(1,7)");
        const [{File,Position,Executed_Gtid_Set}]=await source.query("SHOW BINARY LOG STATUS");
        const cursor=mode==="file"?{file:File,position:Position}:{gtidSet:Executed_Gtid_Set};
        await b.query("SET GLOBAL read_only=OFF");
        const initial=await pull(b,source,cursor);
        assert.equal(initial.changes,0);
        saved=initial.cursor;
        assert.deepEqual(await read(b),saved);
        await source.query("INSERT INTO gr_test.cold VALUES(4,12)");
      },sourceOpts);
    });
  });
}

test("a fresh group seed clears the secondary's previous import checkpoint",async t=>{
  if (!(await import("node:zlib")).crc32) return t.skip("Node lacks crc32");
  const {coldGroup}=await import("./differential/group-replication.mjs");
  const dataDir=await clusterDirectory(t);
  const opts={executable,version:"8.4",binlog:true,dataDir,persistedGlobalsDir:dataDir};
  const read=b=>b.getBinlogCheckpoint("prior_feed");
  await withServer(a=>withServer(async b=>{
    const initial=await b.pullBinlog(await a.connect(),{file:"binlog.000001"},{checkpoint:"prior_feed"});
    assert.equal(initial.changes,0);
    assert.deepEqual(await read(b),initial.cursor);
    let port=33060;
    await coldGroup([a,b].map(n=>({port:n.port,query:n.query.bind(n)})),"8.4",()=>++port,0);
    assert.equal(await read(b),null);
  },opts),{...opts,dataDir:await clusterDirectory(t),persistedGlobalsDir:await clusterDirectory(t)});
  await withServer(async b=>assert.equal(await read(b),null),{...opts,persistedGlobalsDir:undefined});
});

test("group write checks follow prepared statements, trigger targets and plugin state",async ()=>{
  const {configureGroup}=await import("./differential/group-replication.mjs");
  await withServer(async server=>{
    await configureGroup([{port:server.port,query:server.query.bind(server)}],"8.4",()=>33061);
    await server.query("CREATE TABLE audit_rows(id INT NOT NULL)");
    await server.query("CREATE TABLE items(id INT PRIMARY KEY)");
    await server.query("CREATE TRIGGER audit_insert AFTER INSERT ON items FOR EACH ROW INSERT INTO audit_rows VALUES(NEW.id)");
    const conn=await server.connect();
    try {
      const insert=id=>conn.execute("INSERT INTO audit_rows VALUES(?)",[id]);
      await insert(1);
      await server.query("SET GLOBAL group_replication_bootstrap_group=ON");
      try { await server.query("START GROUP_REPLICATION"); }
      finally { await server.query("SET GLOBAL group_replication_bootstrap_group=OFF"); }
      const invalid={errno:3098,sqlState:"HY000"};
      await assert.rejects(insert(2),invalid);
      await assert.rejects(server.query("INSERT INTO items VALUES(3)"),invalid);
      assert.deepEqual(await server.query("SELECT id FROM items"),[]);
      assert.deepEqual(await server.query("SELECT id FROM audit_rows"),[{id:1}]);
      await server.query("ALTER TABLE audit_rows ADD UNIQUE KEY uq(id)");
      await insert(4);
      await server.query("INSERT INTO items VALUES(5)");
      await server.query("STOP GROUP_REPLICATION");
      await server.query("SET GLOBAL read_only=OFF");
      await server.query("CREATE TABLE after_stop(id INT)");
      await server.query("INSERT INTO after_stop SELECT id FROM audit_rows");
      assert.deepEqual(await server.query("SELECT id FROM after_stop ORDER BY id"),[{id:1},{id:4},{id:5}]);
    } finally { await conn.end(); }
  },{version:"8.4",executable});
});

test("group size rejection releases locks and preserves the durable log",async t=>{
  const {configureGroup}=await import("./differential/group-replication.mjs");
  const dataDir=await clusterDirectory(t);
  const options={version:"8.4",executable,dataDir,persistedGlobalsDir:dataDir,binlog:true};
  let ids;
  await withServer(async server=>{
    await configureGroup([{port:server.port,query:server.query.bind(server)}],"8.4",()=>33061);
    const q=server.query.bind(server);
    await q("SET PERSIST group_replication_transaction_size_limit=1024");
    await q("SET GLOBAL group_replication_bootstrap_group=ON");
    try { await q("START GROUP_REPLICATION"); }
    finally { await q("SET GLOBAL group_replication_bootstrap_group=OFF"); }
    await q("CREATE TABLE sized(id INT PRIMARY KEY, v TEXT)");
    await q("INSERT INTO sized VALUES(1,'initial')");
    const log=()=>q("SHOW BINARY LOG STATUS");
    const before=await log();
    await q("START TRANSACTION");
    await q("UPDATE sized SET v=REPEAT('a',2048) WHERE id=1");
    await assert.rejects(q("CREATE TABLE unreachable(id INT PRIMARY KEY)"),{errno:3100,sqlState:"HY000"});
    assert.deepEqual(await log(),before);
    assert.deepEqual(await q("SHOW TABLES LIKE 'unreachable'"),[]);
    const conn=await server.connect();
    try {
      await conn.query("SET SESSION innodb_lock_wait_timeout=1");
      await conn.execute("UPDATE sized SET v=? WHERE id=1",["released"]);
      await assert.rejects(conn.execute("UPDATE sized SET v=? WHERE id=1",["b".repeat(2048)]),{errno:3100});
    } finally {await conn.end();}
    await q("START TRANSACTION");
    await q("INSERT INTO sized VALUES(2,'small')");
    await q("SAVEPOINT small");
    await q("INSERT INTO sized VALUES(3,REPEAT('x',2048))");
    await q("ROLLBACK TO SAVEPOINT small");
    await q("COMMIT");
    ids=(await log())[0].Executed_Gtid_Set;
    assert.equal(ids,"b4551d96-03a7-11f1-a56b-0242ac120002:1-4");
    await q("STOP GROUP_REPLICATION");
  },options);
  await withServer(async server=>{
    assert.deepEqual(await server.query("SELECT @@global.group_replication_transaction_size_limit AS v"),[{v:1024}]);
    assert.equal((await server.query("SHOW BINARY LOG STATUS"))[0].Executed_Gtid_Set,ids);
    assert.deepEqual(await server.query("SELECT * FROM sized ORDER BY id"),[{id:1,v:"released"},{id:2,v:"small"}]);
  },options);
});

test("a durable secondary publishes to the primary and earlier peers without losing quorum protection",async t=>{
  const {configureGroup}=await import("./differential/group-replication.mjs");
  const options=await Promise.all([0,1,2].map(async()=>({
    version:"8.4",executable,dataDir:await clusterDirectory(t),binlog:true,
  })));
  const read="SELECT id FROM writer_rows ORDER BY id";
  const history="SELECT @@gtid_executed AS ids";
  const expected=[1,2,3,5,6].map(id=>({id}));
  const group="b4551d96-03a7-11f1-a56b-0242ac120002";
  const ids=group+":1-2:1000002-1000003:2000002-2000003";
  await withServer(a=>withServer(b=>withServer(async c=>{
    const members=[a,b,c];
    let port=33060;
    await configureGroup(members.map(n=>({port:n.port,query:n.query.bind(n)})),"8.4",()=>++port);
    await a.query("SET GLOBAL group_replication_bootstrap_group=ON");
    try {await a.query("START GROUP_REPLICATION");}
    finally {await a.query("SET GLOBAL group_replication_bootstrap_group=OFF");}
    await a.query("CREATE TABLE writer_rows(id INT PRIMARY KEY)");
    for (const s of [b,c]) await s.query("START GROUP_REPLICATION");
    for (const s of [b,c]) await s.query("SET GLOBAL read_only=OFF");
    await c.query("START TRANSACTION");
    await c.query("INSERT INTO writer_rows VALUES(1)");
    assert.deepEqual(await a.query(read),[]);
    await c.query("COMMIT");
    assert.deepEqual(await b.query(read),[{id:1}]);
    await a.query("INSERT INTO writer_rows VALUES(2)");
    await b.query("INSERT INTO writer_rows VALUES(3)");
    // Commit on the secondary first. Rebase the primary's savepoint too.
    await a.query("START TRANSACTION");
    await a.query("INSERT INTO writer_rows VALUES(5)");
    await a.query("SAVEPOINT keep");
    await a.query("INSERT INTO writer_rows VALUES(7)");
    await b.query("INSERT INTO writer_rows VALUES(6)");
    await a.query("INSERT INTO writer_rows VALUES(8)");
    await a.query("ROLLBACK TO SAVEPOINT keep");
    await a.query("COMMIT");
    for (const s of members) {
      assert.deepEqual(await s.query(read),expected);
      assert.deepEqual(await s.query(history),[{ids}]);
      assert.equal((await s.query("SHOW BINARY LOG STATUS"))[0].Executed_Gtid_Set,ids);
    }
    await c.partition();
    await c.query("SET GLOBAL read_only=OFF");
    await assert.rejects(c.query("INSERT INTO writer_rows VALUES(4)"),{errno:1290});
    await c.heal();
    for (const s of [c,b,a]) await s.query("STOP GROUP_REPLICATION");
  },options[2]),options[1]),options[0]);
  for (const opts of options) await withServer(async s=>{
    assert.deepEqual(await s.query(read),expected);
    assert.deepEqual(await s.query(history),[{ids}]);
  },opts);
});

test("standalone replicas with independent setup use source offsets without losing local history", async t => {
  const [source, first, second, different] = await Promise.all(
    [51, 52, 53, 54].map(serverId => start(undefined, { serverId, version: "8.4" })));
  t.after(() => Promise.all([source, first, second, different].map(n => n.stop())));
  const status = async n => (await n.query("SHOW REPLICA STATUS"))[0];
  const history = async n => (await n.query("SELECT @@global.gtid_executed AS ids"))[0].ids;
  for (const node of [source, first, second, different]) {
    await node.query("CREATE TABLE items(id INT PRIMARY KEY)");
    await node.query("INSERT INTO items VALUES(?)", [node === different ? 9 : 1]);
  }
  await first.query("CREATE DATABASE scratch");
  await first.query("DROP DATABASE scratch");
  const before = await history(first);
  for (const node of [first, second, different]) {
    await node.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST='127.0.0.1', SOURCE_PORT=?, SOURCE_USER=?, SOURCE_PASSWORD=?, SOURCE_AUTO_POSITION=1",
      [source.port, source.connectionOptions.user, source.getPassword()]);
    await node.query("START REPLICA");
  }
  assert.equal(await history(first), before);
  assert.equal((await status(first)).Seconds_Behind_Source, 0);
  assert.match((await status(different)).Last_SQL_Error, /diverged/);
  assert.deepEqual(await different.query("SELECT * FROM items"), [{ id: 9 }]);
  await first.query("STOP REPLICA");
  await first.query("CHANGE REPLICATION SOURCE TO SOURCE_DELAY=1");
  await first.query("START REPLICA");
  assert.deepEqual((await source.query("SHOW REPLICAS")).map(r => r.Server_Id).sort(), [52, 53]);
  await source.query("INSERT INTO items VALUES(2)");
  assert.ok((await status(first)).Seconds_Behind_Source >= 1);
  assert.equal((await status(second)).Last_SQL_Error, "");
  assert.deepEqual(await second.query("SELECT * FROM items ORDER BY id"), [{ id: 1 }, { id: 2 }]);
  await first.query("STOP REPLICA");
  await first.query("CHANGE REPLICATION SOURCE TO SOURCE_DELAY=0");
  await first.query("START REPLICA");
  assert.equal((await status(first)).Seconds_Behind_Source, 0);
  assert.deepEqual(await first.query("SELECT * FROM items ORDER BY id"), [{ id: 1 }, { id: 2 }]);
  await source.query("ALTER TABLE items ADD COLUMN amount INT");
  await source.query("UPDATE items SET amount=7 WHERE id=2");
  assert.deepEqual(await first.query("SELECT amount FROM items WHERE id=2"), [{ amount: 7 }]);
});

test("read-only co-primary receives writes and reports reciprocal links alongside a reader", () =>
  withCluster(async cluster => {
    const {primary, replicas:[peer, reader]} = cluster;
    assert.equal(await isReadOnlyCoPrimary(primary), false);
    assert.equal(await isReadOnlyCoPrimary(peer), true);
    assert.equal(await isReadOnlyCoPrimary(reader), false);
    const status = async node => (await node.query("SHOW REPLICA STATUS"))[0];
    const children = async node => (await node.query("SHOW REPLICAS")).map(r => r.Server_Id).sort();
    for (const [node, source] of [[primary, 82], [peer, 81], [reader, 81]]) {
      const row = await status(node);
      assert.equal(row.Source_Server_Id, source);
      assert.equal(row.Replica_IO_Running, "Yes");
      assert.equal(row.Replica_SQL_Running, "Yes");
    }
    assert.deepEqual(await children(primary), [82, 83]);
    assert.deepEqual(await children(peer), [81]);
    assert.deepEqual(await children(reader), []);
    await primary.query("CREATE TABLE t821(c821 INT PRIMARY KEY)");
    await primary.query("INSERT INTO t821 VALUES (1)");
    await cluster.waitForReplication();
    for (const node of [peer, reader]) {
      assert.deepEqual(await node.query("SELECT c821 FROM t821"), [{c821:1}]);
      assert.deepEqual(await node.query("SELECT @@read_only AS ro, @@super_read_only AS sro"), [{ro:1,sro:1}]);
      await assert.rejects(node.query("INSERT INTO t821 VALUES (2)"), {errno:1290});
    }
    await peer.restart();
    await assert.rejects(peer.query("INSERT INTO t821 VALUES (2)"), {errno:1290});
    await cluster.promote(0);
    assert.equal(cluster.primary, peer);
    await peer.query("INSERT INTO t821 VALUES (2)");
    await cluster.waitForReplication();
    await assert.rejects(primary.query("INSERT INTO t821 VALUES (3)"), {errno:1290});
  }, {executable, coPrimary:"readOnly", nodes:[{serverId:81},{serverId:82},{serverId:83}]}));

test("read-only co-primary pair survives clusterDir recovery and rejects mode changes", async t => {
  const opts = {executable, clusterDir:await clusterDirectory(t), coPrimary:"readOnly"};
  await withCluster(async cluster => {
    await cluster.primary.query("CREATE TABLE t831(c831 INT)");
    await cluster.waitForReplication();
  }, opts);
  for (const coPrimary of [true,false]) {
    await assert.rejects(withCluster(async () => {}, {...opts, coPrimary}), /Incompatible cluster topology/);
  }
  await withCluster(async cluster => {
    const {primary, replicas:[peer]} = cluster;
    assert.equal(cluster.nodes.length, 2);
    assert.equal((await primary.query("SHOW REPLICA STATUS"))[0].Source_Server_Id, 2);
    await primary.query("INSERT INTO t831 VALUES (7)");
    await cluster.waitForReplication();
    assert.deepEqual(await peer.query("SELECT c831 FROM t831"), [{c831:7}]);
    await assert.rejects(peer.query("INSERT INTO t831 VALUES (8)"), {errno:1290});
  }, opts);
});

test("co-primary rejects unrecognized startup modes", async () => {
  await assert.rejects(withCluster(async () => {}, {executable, coPrimary:"invalid"}), /Expected coPrimary/);
});

test("independent setup histories allow a read-only reciprocal peer with identical data", async t => {
  const a = await start(undefined, {serverId:91, version:"8.4"});
  t.after(() => a.stop());
  const b = await start(undefined, {serverId:92, version:"8.4"});
  t.after(() => b.stop());
  for (const node of [a,b]) {
    await node.query("CREATE TABLE t921(c921 INT PRIMARY KEY)");
    await node.query("INSERT INTO t921 VALUES (1)");
  }
  for (const [node, upstream] of [[b,a],[a,b]]) {
    await node.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST=?, SOURCE_PORT=?, SOURCE_USER=?, SOURCE_PASSWORD=?, SOURCE_AUTO_POSITION=1",
      [upstream.getHost(), upstream.port, upstream.connectionOptions.user, upstream.getPassword()]);
    await node.startReplication();
  }
  await b.query("SET GLOBAL super_read_only=ON");
  await a.query("INSERT INTO t921 VALUES (2)");
  await assert.rejects(b.query("INSERT INTO t921 VALUES (3)"), {errno:1290});
  for (const [node, peer, ro] of [[a,92,0],[b,91,1]]) {
    const [status] = await node.query("SHOW REPLICA STATUS");
    assert.equal(status.Source_Server_Id, peer);
    assert.equal(status.Last_Errno, 0);
    assert.equal(status.Replica_IO_Running, "Yes");
    assert.equal(status.Replica_SQL_Running, "Yes");
    assert.deepEqual((await node.query("SHOW REPLICAS")).map(r => r.Server_Id), [peer]);
    assert.deepEqual(await node.query("SELECT @@global.read_only AS ro"), [{ro}]);
    assert.deepEqual(await node.query("SELECT c921 FROM t921 ORDER BY c921"), [{c921:1},{c921:2}]);
  }
});

test("manual read-only peer advertises its upstream as a downstream only after reciprocal setup", async t => {
  const a = await start(undefined, {version:"8.4", serverId:961});
  t.after(() => a.stop());
  const b = await start(undefined, {version:"8.4", serverId:962});
  t.after(() => b.stop());
  const link = async (node, peer) => {
    await node.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST=?, SOURCE_PORT=?, SOURCE_USER=?, SOURCE_PASSWORD=?",
      [peer.getHost(), peer.port, peer.getUsername(), peer.getPassword()]);
    await node.query("START REPLICA");
  };
  await link(a,b);
  assert.deepEqual(await a.query("SHOW REPLICAS"), []);
  await a.query("SET GLOBAL read_only=ON");
  assert.equal(await isReadOnlyCoPrimary(a), false);
  await a.query("SET GLOBAL read_only=OFF");
  await link(b,a);
  await b.query("SET GLOBAL read_only=ON");
  for (const [node, peer, local, remote, readOnly] of [[a,b,961,962,0],[b,a,962,961,1]]) {
    assert.equal(await isReadOnlyCoPrimary(node), Boolean(readOnly));
    const [up] = await node.query("SHOW REPLICA STATUS");
    const peers = await node.query("SHOW REPLICAS");
    assert.equal(peers.length, 1);
    const [down] = peers;
    assert.deepEqual(await node.query("SELECT @@server_id AS sid, @@global.read_only AS ro"),
      [{sid:local,ro:readOnly}]);
    assert.deepEqual([up.Source_Host,up.Source_Port,up.Source_Server_Id], [peer.getHost(),peer.port,remote]);
    assert.deepEqual([down.Host,down.Port,down.Server_Id,down.Source_Id], [peer.getHost(),peer.port,remote,local]);
    assert.equal(down.Replica_UUID, up.Source_UUID);
  }
});

test("aliased manual peers and native co-primaries report the same replication endpoints", async () => {
  const options = {executable, version:"8.4"};
  const nodes = [{alias:"n971",serverId:971}, {alias:"n972",serverId:972,advertisedPort:3312}];
  const inspect = async (a, b) => {
    const endpoints = [];
    for (const [node, peer] of [[a,b], [b,a]]) {
      const [identity] = await node.query(
        "SELECT @@hostname AS h, @@global.report_host AS rh, @@report_port AS rp, @@port AS p, @@server_id AS sid");
      assert.equal(identity.p, node.advertisedPort);
      assert.equal(node.getMappedPort(3306), node.connectionOptions.port);
      assert.equal(identity.h, node.getHost());
      const [status] = await peer.query("SHOW REPLICA STATUS");
      const [child] = await peer.query("SHOW REPLICAS");
      const endpoint = [identity.h, identity.p, identity.sid];
      assert.deepEqual(endpoint, [identity.rh, identity.rp, identity.sid]);
      assert.deepEqual(endpoint, [status.Source_Host,status.Source_Port,status.Source_Server_Id]);
      assert.deepEqual(endpoint, [child.Host,child.Port,child.Server_Id]);
      endpoints.push(endpoint);
    }
    assert.equal(await isReadOnlyCoPrimary(a), false);
    assert.equal(await isReadOnlyCoPrimary(b), true);
    return endpoints;
  };
  const native = await withCluster(({nodes:[a,b]}) => inspect(a,b),
    {...options, nodes, replicas:1, coPrimary:"readOnly"});
  await withServer(a => withServer(async b => {
    for (const [node,peer] of [[a,b], [b,a]]) {
      await node.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST=?, SOURCE_PORT=?, SOURCE_USER=?, SOURCE_PASSWORD=?",
        [peer.getHost(),peer.advertisedPort,peer.getUsername(),peer.getPassword()]);
      await node.query("START REPLICA");
    }
    await a.query("SET GLOBAL read_only=OFF");
    await b.query("SET GLOBAL read_only=ON");
    assert.deepEqual(await inspect(a,b), native);
    await b.query("SET GLOBAL super_read_only=ON");
    assert.deepEqual(await inspect(a,b), native);
  }, {...options,...nodes[1]}), {...options,...nodes[0]});
});

test("mysql2 role detection checks both UUIDs across aliases and shared TCP hosts", async t => {
  const { detectRole } = await import("./examples/detect-role.mjs");
  for (const aliases of [true, false]) {
    await t.test(aliases ? "logical aliases" : "shared loopback", async t => {
      const nodes = [];
      const clients = [];
      t.after(async () => {
        await Promise.all(clients.map(c => c.end()));
        await Promise.all(nodes.map(n => n.stop()));
      });
      for (const serverId of [981, 982, 983]) {
        const node = await start(aliases ? "n" + serverId : undefined,
          { version: "8.4", serverId, mysqlNativePassword: true });
        nodes.push(node);
        clients.push(await node.connect());
      }
      const [a, b, c] = clients;
      const link = async (client, peer) => {
        await client.query("CHANGE REPLICATION SOURCE TO SOURCE_HOST=?, SOURCE_PORT=?, " +
          "SOURCE_USER=?, SOURCE_PASSWORD=?, SOURCE_AUTO_POSITION=1",
          [peer.getHost(), peer.advertisedPort, peer.getUsername(), peer.getPassword()]);
        await client.query("START REPLICA");
      };
      const host = nodes[1].connectionOptions.host;
      await b.query("SET GLOBAL read_only=ON");
      assert.equal(await detectRole(b, a, host), "UNKNOWN");
      await link(b, nodes[0]);
      assert.equal(await detectRole(b, a, host), "SLAVE");
      await link(a, nodes[1]);
      assert.equal(await detectRole(a, b, host), "RW_MASTER");
      assert.equal(await detectRole(b, a, host), "RO_MASTER");
      await link(c, nodes[1]);
      await c.query("SET GLOBAL read_only=ON");
      // C follows B, but B follows A. All three clients use the same host.
      assert.equal(await detectRole(c, b, host), "SLAVE");
      assert.equal(await detectRole(b, c, host), "SLAVE");
      await a.query("STOP REPLICA");
      assert.equal(await detectRole(b, a, host), "SLAVE");
    });
  }
});
