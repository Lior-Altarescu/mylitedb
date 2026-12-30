// Run with Node 22+ and mysql2 installed. Import the fixtures to exercise
// your own detector and monitor inside their callbacks.
import assert from 'node:assert/strict';
import { setTimeout as sleep } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { normalizeCharset, withCluster, withServer } from 'mylitedb/testing';

const options = { version: '8.4', database: 'demo' };

export async function withReciprocalServers(check) {
  // Leave alias unset. Clients following Source_Host and Source_Port need
  // the local TCP listeners, including when both nodes share a hostname.
  return withServer(a => withServer(async b => {
    for (const [node, peer] of [[a, b], [b, a]]) {
      const { host, port, user, password } = peer.connectionOptions;
      await node.query(`CHANGE REPLICATION SOURCE TO
        SOURCE_HOST=?, SOURCE_PORT=?, SOURCE_USER=?, SOURCE_PASSWORD=?,
        SOURCE_AUTO_POSITION=1`, [host, port, user, password]);
      await node.query('START REPLICA');
    }
    await b.query('SET GLOBAL read_only=ON');
    return check(a, b);
  }, { ...options, serverId: 2 }), { ...options, serverId: 1 });
}

export async function withDelayedReplica(check) {
  return withCluster(async cluster => {
    const { primary, replicas: [replica] } = cluster;
    await replica.query('STOP REPLICA');
    // Keep the one-second sampling interval inside the pending window.
    await replica.query('CHANGE REPLICATION SOURCE TO SOURCE_DELAY=3');
    await replica.query('START REPLICA');
    await primary.query('CREATE TABLE pending_write (id INT)');
    await sleep(1000);
    const result = await check(replica, cluster);
    await cluster.waitForReplication({ timeout: 10000 });
    const [status] = await replica.query('SHOW REPLICA STATUS');
    assert.equal(status.Seconds_Behind_Source, 0);
    assert.equal((await replica.query("SHOW TABLES LIKE 'pending_write'")).length, 1);
    return result;
  }, { ...options, replicas: 1 });
}

// Apply before building a validation identifier. Keep raw SQL rows intact.
export function validationRow(row) {
  return { ...row, CHARSET_NAME: normalizeCharset(row.CHARSET_NAME, { utf8Alias: 'utf8' }) };
}

async function verify() {
  await withReciprocalServers(async (a, b) => {
    for (const [node, peer, id, readOnly] of [[a, b, 2, 1], [b, a, 1, 0]]) {
      const [status] = await node.query('SHOW REPLICA STATUS');
      assert.equal(status.Source_Host, peer.connectionOptions.host);
      assert.equal(status.Source_Port, peer.connectionOptions.port);
      assert.equal(status.Source_Server_Id, id);
      assert.equal(status.Replica_IO_Running, 'Yes');
      assert.equal(status.Replica_SQL_Running, 'Yes');
      const connection = await peer.connect();
      try {
        const [[identity]] = await connection.query('SELECT @@server_id AS sid, @@global.read_only AS ro');
        assert.deepEqual([identity.sid, identity.ro], [id, readOnly]);
        const [[back]] = await connection.query('SHOW REPLICA STATUS');
        assert.equal(back.Source_Host, node.connectionOptions.host);
        assert.equal(back.Source_Port, node.connectionOptions.port);
      } finally {
        await connection.end();
      }
    }
  });
  console.log('Verified reciprocal TCP endpoints and read-only state');

  await withDelayedReplica(async (replica, cluster) => {
    const connection = await replica.connect();
    try {
      const [[direct]] = await connection.query('SHOW REPLICA STATUS');
      const [viaCluster] = await cluster.replicas[0].query('SHOW REPLICA STATUS');
      for (const status of [direct, viaCluster]) {
        assert.equal(status.SQL_Delay, 3);
        assert.ok(status.Seconds_Behind_Source >= 1);
      }
      assert.equal((await replica.query("SHOW TABLES LIKE 'pending_write'")).length, 0);
    } finally {
      await connection.end();
    }
  });
  console.log('Verified pending lag and eventual catch-up');

  await withServer(async server => {
    await server.query('CREATE TABLE labels (name VARCHAR(8) PRIMARY KEY) DEFAULT CHARSET=utf8');
    const [row] = await server.query(`SELECT c.CHARACTER_SET_NAME AS CHARSET_NAME, t.TABLE_NAME
      FROM information_schema.COLLATION_CHARACTER_SET_APPLICABILITY c
      JOIN information_schema.TABLES t ON c.COLLATION_NAME=t.TABLE_COLLATION
      WHERE t.TABLE_SCHEMA=DATABASE() AND t.TABLE_NAME='labels'`);
    assert.deepEqual(validationRow(row), { CHARSET_NAME: 'utf8', TABLE_NAME: 'labels' });
    assert.equal(row.CHARSET_NAME, 'utf8mb3');
    assert.equal(validationRow({ CHARSET_NAME: 'utf8mb4' }).CHARSET_NAME, 'utf8mb4');
  }, options);
  console.log('Verified charset normalization for validation');
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await verify();
