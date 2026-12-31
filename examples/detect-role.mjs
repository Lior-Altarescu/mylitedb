// Accept mysql2/promise connections. Existing callers can keep passing a
// third host argument. A TCP hostname alone cannot identify a MySQL node.
const identity = 'SELECT @@global.server_uuid AS uuid, @@global.read_only AS ro';

function follows(channels, uuid) {
  return channels.some(channel =>
    channel.Source_UUID?.toLowerCase() === uuid.toLowerCase() &&
    channel.Replica_IO_Running === 'Yes' && channel.Replica_SQL_Running === 'Yes');
}

export async function detectRole(connection, sourceConnection) {
  const [[local]] = await connection.query(identity);
  if (Number(local.ro) === 0) return 'RW_MASTER';

  const [upstream] = await connection.query('SHOW REPLICA STATUS');
  if (!upstream.length) return 'UNKNOWN';

  const [[peer]] = await sourceConnection.query(identity);
  if (!local.uuid || !peer.uuid || local.uuid.toLowerCase() === peer.uuid.toLowerCase() ||
      !follows(upstream, peer.uuid)) return 'SLAVE';

  const [reverse] = await sourceConnection.query('SHOW REPLICA STATUS');
  return follows(reverse, local.uuid) ? 'RO_MASTER' : 'SLAVE';
}
