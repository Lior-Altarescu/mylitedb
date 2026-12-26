import assert from 'node:assert/strict';
import { MyLiteDB } from './index.mjs';

const db = new MyLiteDB();
const query = sql => db.query(sql);
const read = 'SELECT * FROM ledger ORDER BY id';
const ref = process.argv.includes('--compare') ? await (await import('mysql-wasm')).MySQL.create() : null;
const ddl = 'CREATE TABLE ledger (id INT AUTO_INCREMENT PRIMARY KEY, amount INT UNIQUE)';
const script = [
  ddl, 'INSERT INTO ledger (amount) VALUES (10)', 'START TRANSACTION',
  'UPDATE ledger SET amount = 15 WHERE id = 1', 'SAVEPOINT a',
  'INSERT INTO ledger (amount) VALUES (20)', 'SAVEPOINT b',
  'DELETE FROM ledger WHERE amount = 15', read, 'ROLLBACK TO SAVEPOINT b', read,
  'ROLLBACK TO a', read, 'INSERT INTO ledger (amount) VALUES (30)',
  'RELEASE SAVEPOINT a', 'COMMIT', read, 'BEGIN', 'DELETE FROM ledger', 'ROLLBACK', read,
  'BEGIN', 'SAVEPOINT original', 'UPDATE ledger SET amount = 25 WHERE id = 1',
  'SAVEPOINT original', 'DELETE FROM ledger', 'ROLLBACK TO original', read,
  'ROLLBACK TO original', 'ROLLBACK', read
];
try {
  const snapshots = [];
  for (const sql of script) {
    const actual = query(sql);
    if (ref) {
      const expected = await ref.query(sql);
      for (const key of Object.keys(actual)) assert.deepEqual(actual[key],expected[key],sql);
    }
    if (sql === read) snapshots.push(actual.rows.map(r=>[r.id,r.amount]));
  }
  const committed = [[1,15],[3,30]];
  assert.deepEqual(snapshots,[
    [[2,20]], [[1,15],[2,20]], [[1,15]], committed, committed, [[1,25],[3,30]], committed
  ]);
  query('BEGIN');
  query('SAVEPOINT early');
  query('UPDATE ledger SET amount = 50 WHERE amount = 15');
  query('SAVEPOINT late');
  assert.throws(()=>query('UPDATE ledger SET amount = 30 WHERE id = 1'));
  assert.throws(()=>db.query('COMMIT',[1]));
  const fork=db.fork();
  query('ROLLBACK TO EARLY');
  assert.throws(()=>query('ROLLBACK TO late'));
  assert.throws(()=>query('ROLLBACK TO missing'));
  assert.deepEqual(query('SELECT id FROM ledger WHERE amount = 15').rows,[{id:1}]);
  query('RELEASE SAVEPOINT early');
  assert.throws(()=>query('ROLLBACK TO early'));
  query('COMMIT');
  assert.throws(()=>fork.query('ROLLBACK TO early'));
  fork.query('ROLLBACK');
  assert.deepEqual(fork.query('SELECT id FROM ledger WHERE amount = 50').rows,[{id:1}]);
  fork.close();
  query('BEGIN');
  query('DELETE FROM ledger');
  assert.throws(()=>query(ddl));
  query('ROLLBACK');
  assert.deepEqual(query(read).rows,[]);
  query('BEGIN');
  query('INSERT INTO ledger (amount) VALUES (1)');
  query('COMMIT AND CHAIN');
  query('DELETE FROM ledger');
  query('ROLLBACK');
  assert.equal(query(read).rows.length,1);
  console.log(script.length,ref?'transaction statements matched mysql-wasm':'transaction statements passed');
} finally {
  db.close();
  await ref?.close();
}

const owner = new MyLiteDB();
const peer = owner.session();
try {
  owner.exec('CREATE TABLE shared_items(id INT); INSERT INTO shared_items VALUES(7)');
  peer.exec('CREATE TEMPORARY TABLE shared_items(id INT); INSERT INTO shared_items VALUES(8)');
  owner.query('INSERT INTO shared_items VALUES(9)');
  assert.deepEqual(peer.query('SELECT * FROM shared_items').rows, [{id:8}]);
  peer.reset();
  assert.deepEqual(peer.query('SELECT * FROM shared_items ORDER BY id').rows, [{id:7},{id:9}]);
} finally {
  peer.close();
  owner.close();
}

const tempOwner = new MyLiteDB();
const observer = tempOwner.session();
try {
  observer.exec('CREATE TABLE inventory(id INT); INSERT INTO inventory VALUES(8)');
  tempOwner.exec('CREATE TEMPORARY TABLE staging(id INT PRIMARY KEY AUTO_INCREMENT, qty INT); BEGIN; INSERT INTO inventory VALUES(9); INSERT INTO staging(qty) VALUES(2)');
  assert.equal(tempOwner.query('ALTER TABLE staging ADD price INT DEFAULT 4').affectedRows, 1);
  tempOwner.query('ROLLBACK');
  assert.deepEqual(observer.query('SELECT * FROM inventory ORDER BY id').rows, [{id:8},{id:9}]);
  tempOwner.query('ALTER TABLE staging RENAME TO inventory');
  assert.deepEqual(tempOwner.query('SELECT * FROM inventory').rows, [{id:1,qty:2,price:4}]);
  tempOwner.query('TRUNCATE TABLE inventory');
  tempOwner.query('INSERT INTO inventory(qty) VALUES(3)');
  assert.deepEqual(tempOwner.query('SELECT * FROM inventory').rows, [{id:1,qty:3,price:4}]);
  tempOwner.query('DROP TEMPORARY TABLE inventory');
  assert.deepEqual(tempOwner.query('SELECT * FROM inventory ORDER BY id').rows, [{id:8},{id:9}]);
} finally {
  observer.close();
  tempOwner.close();
}

const locker = new MyLiteDB();
const worker = locker.session();
try {
  locker.exec('CREATE TABLE jobs(id INT PRIMARY KEY, owner_id INT); CREATE TABLE owners(id INT PRIMARY KEY); INSERT INTO jobs VALUES(1,8),(2,9); INSERT INTO owners VALUES(8),(9)');
  locker.exec('BEGIN; SELECT j.id FROM jobs j JOIN owners o ON j.owner_id=o.id WHERE j.id=1 FOR UPDATE OF o');
  worker.exec('BEGIN; SELECT id FROM jobs WHERE id=1 FOR UPDATE NOWAIT');
  const query = 'SELECT j.id FROM jobs j JOIN owners o ON j.owner_id=o.id ORDER BY j.id FOR UPDATE SKIP LOCKED';
  assert.deepEqual(worker.query(query).rows, [{id:2}]);
  const joined = 'SELECT j.id FROM jobs j JOIN owners o ON j.owner_id=o.id ORDER BY j.id';
  assert.deepEqual(worker.query(joined + ' FOR SHARE OF j,o SKIP LOCKED').rows, [{id:2}]);
  assert.deepEqual(worker.query(joined + ' FOR UPDATE OF j NOWAIT FOR SHARE OF o SKIP LOCKED').rows, [{id:2}]);
  locker.query('ROLLBACK');
  assert.deepEqual(worker.query(query).rows, [{id:1},{id:2}]);
  worker.query('COMMIT');
} finally {
  worker.close();
  locker.close();
}
