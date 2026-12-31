# Testing patterns in MyLiteDB

## When should I use a fork?

| Test goal | API | What happens to a committed sale? |
| --- | --- | --- |
| Reuse a fixture across independent tests | `seed.fork()` | The sale stays in that copy. The next fork still starts with five pens. |
| Test two clients using the same inventory | `writer.session()` | The second client can read the sale after commit in a fresh transaction. |
| Undo a step within one transaction | `SAVEPOINT` and `ROLLBACK TO` | Only changes retained at commit reach other clients. |

A fork shares unchanged data with the seed. You can create a fork for each test, then open two sessions inside that fork to test concurrency without changing the next test’s starting inventory.

## What can another session see?

Append this test to [the reusable fixture test](https://github.com/Lior-Altarescu/mylitedb#test-with-a-reusable-fixture). Both connections share committed state. With autocommit disabled, the writer sees its own update while the reader still sees five pens.

```js
test('a rolled-back sale never becomes visible to another session', t => {
  const writer = seed.fork();
  const reader = writer.session();
  t.after(() => { reader.close(); writer.close(); });

  writer.query('SET autocommit = 0');
  writer.query("UPDATE stock SET qty = qty - 2 WHERE sku = 'pen'");
  assert.deepEqual([quantity(writer), quantity(reader)], [3, 5]);

  writer.query('ROLLBACK');
  assert.deepEqual([quantity(writer), quantity(reader)], [5, 5]);
});
```

## Connect an application with MyLiteDBContainer

For a test suite that expects a MySQL host and port, use the Node test helper. It starts a native process on loopback. The following example loads a UTF-8 SQL file before any client can query the database.

```sql
-- fixture.sql
CREATE TABLE items (id INT PRIMARY KEY, units INT);
INSERT INTO items VALUES (7, 12);
```

```js
import { MyLiteDBContainer } from "mylitedb/testing";

const server = await new MyLiteDBContainer("8.4")
  .withDatabase("shop")
  .withInitScript(new URL("./fixture.sql", import.meta.url))
  .start();
try {
  const pool = await server.createPool({ connectionLimit: 4 });
  const [rows] = await pool.execute("SELECT units FROM items WHERE id = ?", [7]);
  console.log(rows[0].units); // 12
} finally {
  await server.stop(); // closes managed pools too
}
```

Pass `server.getConnectionUri()` to a client that accepts a MySQL URI, or use `server.getHost()` and `server.getMappedPort(3306)`. Keep the URI private because it includes the generated password. The helper implements selected MySQL container methods. Suites that create Docker networks or coordinate other services still need an adapter.

## Test a primary failure

Keep a replica behind, verify that promotion fails, then recover and switch writers.

```js
import assert from "node:assert/strict";
import { withCluster } from "mylitedb/testing";

await withCluster(async (cluster) => {
  const oldPrimary = cluster.primary;
  const [standby] = cluster.replicas;
  await standby.partition();
  await oldPrimary.query("CREATE TABLE inventory (id INT PRIMARY KEY)");
  await assert.rejects(cluster.promote(0));
  await standby.heal();
  await cluster.waitForReplication();

  await oldPrimary.crash();
  await cluster.promote(0);
  await cluster.primary.query("INSERT INTO inventory VALUES (1)");
  await oldPrimary.restart();
  await cluster.waitForReplication();
  assert.deepEqual(await oldPrimary.query("SELECT * FROM inventory"), [{ id: 1 }]);
});
```

`partition()` interrupts replication traffic while leaving SQL connections available for assertions. `crash()` closes the node's client connections and discards open transactions. Both nodes live in one process, which retains committed data for restart.

## How it works

| Engineering decision | What it buys | Trade-off |
| --- | --- | --- |
| [Persistent row and index trees](../src/table.rs) | A fork shares existing nodes. A write copies the paths it changes. | Long-lived forks retain older nodes. |
| [Statement execution on a draft](../src/lib.rs) | A failed multi-row insert leaves the previous rows and indexes intact. | Cross-table constraint checks can add work to a write. |
| [Transaction snapshots and savepoints](../src/transaction.rs) | Rollback restores earlier tree roots. Disjoint writes can merge at commit. | Snapshot timing and conflict handling differ from InnoDB. |
| [Compiled procedure steps](../src/program/procedure.rs) | Each call gets fresh local values. Conditional branches and loops reuse parsed expressions. | Parameters support integers, decimals, text and temporal types. Each call has a 100,000-step limit. |
| [One engine owner for socket clients](../wire/src/main.rs) | Separate client connections can contend for row locks. The server detects two-writer deadlocks. | SQL execution is serialized. This design targets deterministic tests. |

### A bug the comparison tests caught

A procedure selected a row into a local variable, then assigned its value to an output parameter. The first implementation returned the correct output but reported zero affected rows. All three reference servers reported one. Local assignments now preserve the preceding statement’s row count. The [phase 41 regression](../changes-live.mjs) checks both the count and the output. [Try a procedure with an output parameter](../GUIDE.md#calling-an-integer-procedure).

## How do I identify a read-only co-primary?

Two servers can listen on different ports at `127.0.0.1`. Replication can also use an alias that differs from the host used by a client. Comparing hostnames alone can therefore misclassify either server.

For MyLiteDB server objects, use `isReadOnlyCoPrimary(server)` from `mylitedb/testing`. For two existing `mysql2/promise` connections, copy `node_modules/mylitedb/examples/detect-role.mjs` beside your test. Pass the server being classified first and its upstream second.

```js
import { detectRole } from './detect-role.mjs';

const role = await detectRole(standbyConnection, primaryConnection);
```

The example matches each server’s `@@global.server_uuid` against the other server’s `Source_UUID` in `SHOW REPLICA STATUS`. It checks every channel for a match with both replication threads running. Use connections with permission to read replication status.

| Result | Meaning in this example |
| --- | --- |
| `RW_MASTER` | The local server is writable. The example assumes writable nodes are primaries. |
| `UNKNOWN` | The read-only server has no replication channel. |
| `RO_MASTER` | The read-only server and its peer actively replicate from each other. |
| `SLAVE` | The read-only server has a channel, but the pair fails the active reciprocal check. |

A stopped thread can change the result. Check lag and data consistency separately before promotion.

## How do I test lag and catch-up?

Run `node node_modules/mylitedb/examples/monitoring.mjs` after installing MyLiteDB and `mysql2`. The example sets `SOURCE_DELAY=3`, creates a table and checks the replica after one second. While the table is pending, the monitor expects positive `Seconds_Behind_Source`. After `waitForReplication()`, it checks that the table exists and lag is zero. Sampling exactly at the delay boundary can miss the pending write.

## What should a charset check compare?

For a MySQL 8.4 table created with `DEFAULT CHARSET=utf8`, check the two metadata fields independently.

| Field | Expected value for this table |
| --- | --- |
| `COLLATION_CHARACTER_SET_APPLICABILITY.CHARACTER_SET_NAME` | `utf8mb3` |
| `TABLES.TABLE_COLLATION` | `utf8mb3_general_ci` |

Join the two views on `COLLATION_NAME = TABLE_COLLATION`. An explicit collation can change the second value while the character set stays the same. Keep `utf8mb4` distinct. If your application builds validation IDs from these values, review any stored IDs that use the older `utf8` spelling.

## Which checkout test should I use?

- **Node.js** — Run `node --test examples/stock.test.mjs` from a built checkout. Each test calls `fork()` and registers cleanup with the test runner.
- **Vitest** — Install `mylitedb` and `vitest@^5.1.2`. Import `createMyLiteTest` from `mylitedb/vitest` and pass a SQL string or async setup function as `seed`. The first request for `db` initializes the seed once per file. Each test receives a fresh fork. Only use that fork during the test.
- **ORM clients** — Follow the [integration setup](https://github.com/Lior-Altarescu/mylitedb/tree/main/integration) to run `npm run test:stock` from the integration directory. Drizzle, Kysely, Prisma and TypeORM each connect over TCP to a separate server. The tests check successful reservations, insufficient inventory, exact-stock orders and an untouched second row.
