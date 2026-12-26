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

export async function queueRows(primary, replica) {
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
  await waitFor(replica, s => s.Source_Log_File === last.File &&
    s.Read_Source_Log_Pos === last.Position);
  await replica("STOP REPLICA IO_THREAD");
  return [first, second, last];
}

export async function replayRows(replica, stops) {
  const data = () => replica("SELECT id FROM relay_test.t ORDER BY id");
  assert.deepEqual(await data(), []);
  for (const [i, {File, Position}] of stops.entries()) {
    await replica(`START REPLICA SQL_THREAD UNTIL SOURCE_LOG_FILE='${File}', SOURCE_LOG_POS=${Position}`);
    const state = await waitFor(replica, s => s.Replica_SQL_Running === "No");
    assert.equal(state.Replica_IO_Running, "No");
    assert.equal(state.Relay_Source_Log_File, File);
    assert.equal(state.Exec_Source_Log_Pos, Position);
    assert.equal(state.Until_Condition, "Source");
    assert.deepEqual(await data(), Array.from({length:i+1}, (_, j) => ({id:j+1})));
  }
}
