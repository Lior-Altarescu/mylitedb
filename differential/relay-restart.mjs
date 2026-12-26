import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";

async function waitFor(replica, ready) {
  for (let i = 0; i < 200; i++) {
    const [state] = await replica("SHOW REPLICA STATUS");
    assert.equal(state.Last_IO_Errno, 0, state.Last_IO_Error);
    assert.equal(state.Last_SQL_Errno, 0, state.Last_SQL_Error);
    if (ready(state)) return state;
    await sleep(50);
  }
  throw Error("Timed out waiting for relay position");
}

export async function queueRows(primary, replica, password) {
  await primary("CREATE DATABASE relay_test");
  await primary("CREATE TABLE relay_test.t(id INT PRIMARY KEY)");
  const position = async () => (await primary("SHOW BINARY LOG STATUS"))[0];
  const initial = await position();
  await waitFor(replica, s => s.Relay_Source_Log_File === initial.File &&
    s.Exec_Source_Log_Pos === initial.Position);
  await replica("STOP REPLICA SQL_THREAD");
  await primary("INSERT INTO relay_test.t VALUES(1)");
  const first = await position();
  await primary("FLUSH BINARY LOGS");
  await primary("INSERT INTO relay_test.t VALUES(2)");
  const second = await position();
  assert.notEqual(first.File, second.File);
  await primary("INSERT INTO relay_test.t VALUES(3)");
  const last = await position();
  const stops = [first, second, last];
  if (password) {
    await primary("CREATE DATABASE pending_app");
    await primary("CREATE TABLE pending_app.items(id INT PRIMARY KEY)");
    await primary("INSERT INTO pending_app.items VALUES(1)");
    await primary("ALTER TABLE pending_app.items ADD COLUMN label VARCHAR(20) DEFAULT 'old'");
    await primary("INSERT INTO pending_app.items VALUES(2,'new')");
    await primary("CREATE USER 'relay_reader'@'%' IDENTIFIED BY ?", [password]);
    await primary("GRANT SELECT ON pending_app.* TO 'relay_reader'@'%'");
    await primary("CREATE DATABASE mirror");
    stops.push(await position());
    await primary("USE pending_app");
    await primary("CREATE TABLE orders(id INT PRIMARY KEY)");
    await primary("INSERT INTO orders VALUES(1)");
    await primary("ALTER TABLE orders ADD COLUMN qty INT DEFAULT 7");
    await primary("INSERT INTO orders VALUES(2,9)");
    await primary("CREATE TABLE pending_app.explicit_name(id INT)");
    stops.push(await position());
  }
  const end = stops.at(-1);
  await waitFor(replica, s => s.Source_Log_File === end.File &&
    s.Read_Source_Log_Pos === end.Position);
  await replica("STOP REPLICA IO_THREAD");
  return stops;
}

export async function replayRows(replica, stops, connect) {
  const data = () => replica("SELECT id FROM relay_test.t ORDER BY id");
  assert.deepEqual(await data(), []);
  for (const [i, {File, Position}] of stops.entries()) {
    if (i === 4) {
      await replica("CHANGE REPLICATION FILTER REPLICATE_REWRITE_DB=((pending_app,mirror))");
    }
    await replica(`START REPLICA SQL_THREAD UNTIL SOURCE_LOG_FILE='${File}', SOURCE_LOG_POS=${Position}`);
    const state = await waitFor(replica, s => s.Replica_SQL_Running === "No");
    assert.equal(state.Replica_IO_Running, "No");
    assert.equal(state.Relay_Source_Log_File, File);
    assert.equal(state.Exec_Source_Log_Pos, Position);
    assert.equal(state.Until_Condition, "Source");
    assert.deepEqual(await data(), Array.from({length:Math.min(3,i+1)}, (_, j) => ({id:j+1})));
  }
  if (connect) {
    assert.deepEqual(await replica("SELECT * FROM mirror.orders ORDER BY id"),[{id:1,qty:7},{id:2,qty:9}]);
    assert.deepEqual(await replica("SHOW TABLES FROM pending_app LIKE 'orders'"),[]);
    assert.deepEqual(await replica("SELECT * FROM pending_app.explicit_name"),[]);
    // The native cluster defaults to read_only, unlike the reference pair.
    // Test the grant on writable replicas so the engine checks DELETE.
    await replica("SET GLOBAL read_only=0");
    const client = await connect();
    try {
      const [rows] = await client.query("SELECT id,label FROM pending_app.items ORDER BY id");
      assert.deepEqual(rows,[{id:1,label:"old"},{id:2,label:"new"}]);
      await assert.rejects(client.query("DELETE FROM pending_app.items"), {errno:1142});
    } finally {
      await client.end();
    }
  }
}
