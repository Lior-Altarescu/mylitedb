# MyLiteDB — In-memory MySQL-compatible database for Node.js and browser tests

[SQL playground](https://lior-altarescu.github.io/mylitedb/tools/playground/) · [Try isolated forks](https://lior-altarescu.github.io/mylitedb/tools/forks/) · [SQL compatibility](https://lior-altarescu.github.io/mylitedb/tools/compatibility/) · [Tutorials](https://lior-altarescu.github.io/mylitedb/#tutorials) · [Comparisons](https://lior-altarescu.github.io/mylitedb/#compare)

MyLiteDB implements a subset of MySQL for application tests.

[![npm latest](https://img.shields.io/npm/v/mylitedb/latest?label=npm%20latest)](https://www.npmjs.com/package/mylitedb?activeTab=versions)
[![npm downloads](https://img.shields.io/npm/dm/mylitedb)](https://www.npmjs.com/package/mylitedb)
[![TypeScript](https://img.shields.io/badge/TypeScript-types_included-3178c6)](https://github.com/Lior-Altarescu/mylitedb/blob/main/index.d.mts)
[![License](https://img.shields.io/badge/license-MIT-168565)](https://github.com/Lior-Altarescu/mylitedb/blob/main/LICENSE)
[![Build and test MyLiteDB](https://github.com/Lior-Altarescu/mylitedb/actions/workflows/build.yml/badge.svg?branch=main)](https://github.com/Lior-Altarescu/mylitedb/actions/workflows/build.yml)
[![MySQL differential tests](https://github.com/Lior-Altarescu/mylitedb/actions/workflows/differential.yml/badge.svg?branch=main)](https://github.com/Lior-Altarescu/mylitedb/actions/workflows/differential.yml)
[![Vitest fixture](https://img.shields.io/badge/Vitest-isolated_fixtures-168565)](#isolate-vitest-tests)

**[Documentation →](https://lior-altarescu.github.io/mylitedb/)** · [Quick start](https://lior-altarescu.github.io/mylitedb/GUIDE.html#quick-start) · [Contributing](https://lior-altarescu.github.io/mylitedb/CONTRIBUTING.html) · [Release policy](https://lior-altarescu.github.io/mylitedb/RELEASE.html) · [Security](https://lior-altarescu.github.io/mylitedb/SECURITY.html)

Start a temporary database from Node.js, connect your application with `mysql2`, and stop the server when the test ends. MyLiteDB picks a free local port and includes the server binary in the npm package. You don't need Docker or a MySQL installation.

If you only need SQL, run the same Rust engine inside Node.js or a browser with WebAssembly. Load your fixtures once and call `fork()` to give each test an independent copy.

## GitHub Action

Start a MySQL-compatible database for a test job without Docker. The Action downloads
[MyLiteDB 1.11.0](https://github.com/Lior-Altarescu/mylitedb/releases/tag/v1.11.0)
from npm, verifies the archive against a pinned SHA-512 digest, and waits for SQL
initialization. It stops the server and removes its temporary files after the job.

```yaml
name: Database tests
on: [push, pull_request]
permissions:
  contents: read
jobs:
  test:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7
      - run: npm ci
      - uses: Lior-Altarescu/mylitedb@action-v1
        id: db
        with:
          mysql-version: '26.10'
          database: test_db
      - run: npm test
        env:
          DATABASE_URL: ${{ steps.db.outputs.url }}
```

Use a Linux, Windows or macOS hosted runner with `tar` and access to
`registry.npmjs.org`. Tests must connect from the runner itself. The Action
binds to `127.0.0.1` and generates a masked password for each instance.

| Input | Default | Use |
| --- | --- | --- |
| `mysql-version` | `'8.4'` | Choose a compatibility profile from `'8.4'`, `'9.7'`, `'26.7'` or `'26.10'`. |
| `database` | `test_db` | Use up to 64 ASCII letters, digits and underscores, starting with a letter or underscore. |
| `port` | `0` | Let the runner pick a free port or request a specific one. |
| `init-file` | omitted | Load a trusted UTF-8 `.sql` file relative to the checkout, for example `test/seed.sql`. |

The step exposes `url`, `host`, `port`, `database`, `user` and `password`.
Pass outputs through step environment variables within the same job.
Avoid logging credentials or using production data. For a reproducible workflow,
pin the Action to the full commit SHA from its release. Action tags are independent
of the npm package version.

## Try two checkout tests

A bookstore has five copies in stock. Each test forks the same seed database and tries one conditional update. The second test can run first and get the same result.

| Requested | Stock in test copy | Stock in seed |
| ---: | ---: | ---: |
| 2 | 3 | 5 |
| 7 | 5 · insufficient stock | 5 |

Run `node --test examples/stock.test.mjs` from a checkout with Node 24. [Read the test](https://github.com/Lior-Altarescu/mylitedb/blob/main/examples/stock.test.mjs) · [Try forks in the browser](https://lior-altarescu.github.io/mylitedb/tools/forks/) · [Review schema changes with SQL DDL Kit](https://lior-altarescu.github.io/sql-ddl-kit/)

## See it in action

MyLiteDB is an embedded, MySQL-compatible database for Node.js and browsers. See how to run SQL in memory, connect with `mysql2`, isolate parallel tests, and promote a local replica.

[![MyLiteDB in 40 seconds. Animated code shows an embedded database, a TCP connection, independent test copies, and replica promotion.](https://raw.githubusercontent.com/Lior-Altarescu/mylitedb/main/docs/assets/mylitedb.gif)](https://raw.githubusercontent.com/Lior-Altarescu/mylitedb/main/examples/mylitedb.mp4)

[Download the 40-second video with sound (1080p MP4)](https://raw.githubusercontent.com/Lior-Altarescu/mylitedb/main/examples/mylitedb.mp4) · [Try the examples](#usage) · [View the isolation test](https://github.com/Lior-Altarescu/mylitedb/blob/main/examples/fork.mjs)

## Table of contents

- [Installation](#installation)
  - [Requirements](#requirements)
  - [Choose an entry point](#choose-an-entry-point)
- [Usage](#usage)
  - [Start a server](#start-a-server)
  - [Server options](#server-options)
  - [Load a fixture and connect an application](#load-a-fixture-and-connect-an-application)
  - [Isolate Vitest tests](#isolate-vitest-tests)
  - [TCP and replication](#tcp-and-replication)
  - [Check replication and schema metadata](#check-replication-and-schema-metadata)
  - [Test with a reusable fixture](#test-with-a-reusable-fixture)
  - [Run a SQL file](#run-a-sql-file)
  - [Load SQL in a browser](#load-sql-in-a-browser)
- [Security](#security) · [Performance](#performance)
- [Documentation](#documentation) · [Contributing](#contributing) · [License](#license)

## Installation

For a local MySQL-compatible server, install MyLiteDB and its optional Node.js driver together.

```sh
npm install --save-dev mylitedb@latest mysql2
```

For embedded tests or browser projects, install just MyLiteDB.

```sh
npm install --save-dev --save-exact mylitedb@latest
```

Use `mylitedb@next` to follow prereleases. The examples below use ES modules and top-level `await`. Save each example in its own `.mjs` file.

### Requirements

- **Node.js** — The release workflow tests Node.js 24. TypeScript declarations are included.
- **Native server** — Linux or macOS on x64 or ARM64, or Windows on x64. The server helpers use `mysql2`.
- **Embedded engine** — A WebAssembly-capable runtime. The embedded API has no runtime npm dependencies.

### Choose an entry point

| I want to… | Import | Start with |
| --- | --- | --- |
| Use my existing MySQL client or ORM | `mylitedb/server` | `await MyLiteDBServer.start()` |
| Start and clean up a server for one test | `mylitedb/testing` | `withServer()` |
| Give each Vitest test an isolated database | `mylitedb/vitest` | `createMyLiteTest({ seed })` |
| Test replication or failover | `mylitedb/testing` | `withCluster()` |
| Run SQL in Node.js without a socket | `mylitedb` | `new MyLiteDB()` |
| Run SQL in a browser | `mylitedb/browser` | `await initMyLiteDB()` |

## Usage

### Start a server

Pass `server.connectionOptions` to your existing client. For a library that accepts a MySQL URI, use `server.getConnectionUri()`. Keep the URI private because it contains the generated password.

```js
import mysql from 'mysql2/promise';
import { MyLiteDBServer } from 'mylitedb/server';

const server = await MyLiteDBServer.start({ database: 'shop' });
try {
  const client = await mysql.createConnection(server.connectionOptions);
  try {
    await client.query('CREATE TABLE items (id INT PRIMARY KEY, qty INT)');
    await client.execute('INSERT INTO items VALUES (?, ?)', [7, 12]);
    const [rows] = await client.execute('SELECT qty FROM items WHERE id = ?', [7]);
    console.log(rows); // [{ qty: 12 }]
  } finally {
    await client.end();
  }
} finally {
  await server.stop();
}
```

### Security defaults

Unix socket launches now require [a password on standard input](https://lior-altarescu.github.io/mylitedb/GUIDE.html#connect-a-mysql-driver). TCP binds to loopback. Supply `tls` to require encryption and set `MYLITEDB_REQUIRE_TLS=1` to reject missing certificates. General logs hide statement text unless explicitly enabled. See the [storage and backup guide](https://lior-altarescu.github.io/mylitedb/GUIDE.html#private-storage-and-backups).

### Server options

| Option | What it controls |
| --- | --- |
| `version` | MySQL profile. Choose `8.4`, `9.7`, `26.7` or `26.10`. Servers default to `8.4` and embedded databases to `26.10`. |
| `database` | Database available when the first client connects. |
| `port` | TCP port. Omit it to let the OS choose an available port. |
| `initSql` or `initFile` | SQL text or a fixture file to load before the server is ready. |
| `dataDir` | Private directory for [standalone snapshots](https://lior-altarescu.github.io/mylitedb/GUIDE.html#base-tables-across-processes). |
| `tls` | Certificate and key paths for [encrypted connections](https://lior-altarescu.github.io/mylitedb/GUIDE.html#tls-for-local-tests). |
| `binlog` | Capture supported changes for [binary log replay](https://lior-altarescu.github.io/mylitedb/GUIDE.html#exporting-committed-row-events). |

See [ServerOptions](https://github.com/Lior-Altarescu/mylitedb/blob/main/server.d.mts) and [ClusterOptions](https://github.com/Lior-Altarescu/mylitedb/blob/main/cluster.d.mts) for the complete option lists.

### Load a fixture and connect an application

Use `withServer` for automatic cleanup, including when an assertion fails. This example loads [stock.sql](https://github.com/Lior-Altarescu/mylitedb/blob/main/examples/stock.sql) from the same directory as the test and uses a managed pool.

```js
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { withServer } from 'mylitedb/testing';

test('the fixture contains five pens', async () => {
  await withServer(async server => {
    const pool = await server.createPool({ connectionLimit: 4 });
    const [rows] = await pool.execute('SELECT qty FROM stock WHERE sku = ?', ['pen']);
    assert.equal(rows[0].qty, 5);
  }, { initFile: new URL('./stock.sql', import.meta.url) });
});
```

For Jest or Vitest, use the test runner's own `test` import. If your setup already uses a container builder, see [MyLiteDBContainer](https://lior-altarescu.github.io/mylitedb/docs/testing-patterns.html#connect-an-application-with-mylitedbcontainer).

### Isolate Vitest tests

Install the optional peer with `npm install --save-dev vitest@^5.1.2`. Save the example as `checkout.test.mjs` and run `npx vitest run checkout.test.mjs`.

With Vitest 5.1.2 or a later 5.x release, import the optional fixture from `mylitedb/vitest`. Run this file in a Node environment. The first test that requests `db` initializes the seed. Every test gets its own embedded database fork, including concurrent tests. Vitest closes each fork after its test and the seed after the file.

```js
import { expect } from 'vitest';
import { createMyLiteTest } from 'mylitedb/vitest';

const test = createMyLiteTest({
  seed: 'CREATE TABLE books (id INT PRIMARY KEY, stock INT); INSERT INTO books VALUES (1, 5);',
});

test.concurrent('reserve two copies', ({ db }) => {
  db.query('UPDATE books SET stock = stock - 2 WHERE id = 1');
  expect(db.query('SELECT stock FROM books').rows[0].stock).toBe(3);
});

test.concurrent('start with the original inventory', ({ db }) => {
  expect(db.query('SELECT stock FROM books').rows[0].stock).toBe(5);
});
```

The optional `seed` also accepts an async function that receives the seed database. Finish all setup before it returns. Omit it to start empty. For MySQL wire protocol clients, use `withServer` instead. The fixture uses the embedded engine and defaults to MySQL 8.4.

### TCP and replication

Start a primary and two replicas. Pause one replica, insert a row on the primary, and check the replica before and after catch-up. Promote it only after replication finishes.

```js
import assert from "node:assert/strict";
import { withCluster } from "mylitedb/testing";

await withCluster(async (cluster) => {
  const { primary, replicas: [replica] } = cluster;
  await primary.query("CREATE TABLE items (id INT PRIMARY KEY)");
  await replica.stopReplication();
  await primary.query("INSERT INTO items VALUES (7)");
  assert.deepEqual(await replica.query("SELECT * FROM items"), []);
  await replica.startReplication();
  await cluster.waitForReplication();
  assert.deepEqual(await replica.query("SELECT * FROM items"), [{ id: 7 }]);
  await cluster.promote(0);
  assert.equal(cluster.primary, replica);
}, { version: "8.4", replicas: 2 });
```

For one writer, a read-only co-primary and a separate reader, pass `{ replicas: 2, coPrimary: "readOnly" }` to `withCluster` or `MyLiteDBCluster.start`. The primary and first replica follow each other. The second replica follows only the primary. Set `coPrimary: true` for two writers, or omit it for ordinary one-way replication. See **Cluster topologies** in the guide for examples.

For a cluster or a pair configured with SQL, import `isReadOnlyCoPrimary` from `mylitedb/testing` and call `await isReadOnlyCoPrimary(server)`. It checks whether a read-only node receives events from a peer that also replicates from it. An ordinary reader returns `false`. To match a server to its replication records, use `@@report_host`, `@@report_port` and `@@server_id`. For aliased nodes, `@@hostname` and `@@port` match the advertised endpoint. Connect locally with `server.connectionOptions`.

If a monitor samples after one second, configure a longer delay such as `SOURCE_DELAY=3` and check `Seconds_Behind_Source` while the write is pending. Once the replica catches up, lag returns to zero even if `SQL_Delay` is still configured.

The local cluster runs in one process. You can [configure independent servers with SQL](https://lior-altarescu.github.io/mylitedb/GUIDE.html#replication-between-test-servers), [follow a running MySQL source](https://lior-altarescu.github.io/mylitedb/GUIDE.html#following-a-running-mysql-source) or [replay additive migrations](https://lior-altarescu.github.io/mylitedb/GUIDE.html#replaying-additive-migrations).

### Check replication and schema metadata

MyLiteDB 1.10.0 includes a runnable monitoring example. After installing MyLiteDB and `mysql2`, run it from your project root with Node.js 22 or later.

```sh
node node_modules/mylitedb/examples/monitoring.mjs
```

The example starts disposable MySQL 8.4 test servers, checks both replication directions, observes lag and catch-up, and verifies the character set separately from the collation. It stops the servers when it finishes.

If your application compares hostnames to detect co-primaries, see [how to check both server UUIDs](https://lior-altarescu.github.io/mylitedb/docs/testing-patterns.html#how-do-i-identify-a-read-only-co-primary). The detector is an example you can adopt in your application. Installing MyLiteDB leaves your existing detector in place.

### Test with a reusable fixture

Save the following as `stock.test.mjs` and run `node --test stock.test.mjs`.

```js
import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { MyLiteDB } from 'mylitedb';

const seed = new MyLiteDB({ version: '26.10' });
seed.exec(`
  CREATE TABLE stock (sku VARCHAR(16) PRIMARY KEY, qty INT NOT NULL);
  INSERT INTO stock VALUES ('pen', 5);
`);
after(() => seed.close());

const quantity = db =>
  db.query('SELECT qty FROM stock WHERE sku = ?', ['pen']).rows[0].qty;

test('selling two pens changes only the first fork', t => {
  const a = seed.fork();
  const b = seed.fork();
  t.after(() => { a.close(); b.close(); });

  a.query('UPDATE stock SET qty = qty - ? WHERE sku = ?', [2, 'pen']);
  assert.deepEqual([quantity(a), quantity(b), quantity(seed)], [3, 5, 5]);
});
```

Use `fork()` for independent tests. Use `session()` when two clients should share committed rows. See [transaction and session behavior](https://lior-altarescu.github.io/mylitedb/GUIDE.html#transactions-and-scripts).

### Run a SQL file

Save [stock.sql](https://github.com/Lior-Altarescu/mylitedb/blob/main/examples/stock.sql) and [run-file.mjs](https://github.com/Lior-Altarescu/mylitedb/blob/main/examples/run-file.mjs) together. Run `node run-file.mjs` to load the fixture and sell two pens.

```json
[{"qty":8,"sku":"pad"},{"qty":3,"sku":"pen"}]
```

Use `db.exec(sql)` for a script and `db.query(sql, args)` for one statement with bound values.

### Load SQL in a browser

Serve `stock.sql` alongside your page. In a browser project that resolves npm imports, fetch the script from the same origin and check the response before executing it.

```js
import { initMyLiteDB } from 'mylitedb/browser';

const MyLiteDB = await initMyLiteDB();
const response = await fetch('./stock.sql');
if (!response.ok) throw new Error(`HTTP ${response.status}`);
const db = new MyLiteDB();
try {
  db.exec(await response.text());
  console.log(db.query('SELECT qty FROM stock WHERE sku = ?', ['pen']).rows);
  // [{ qty: 5 }]
} finally {
  db.close();
}
```

For a local file selected through an `<input type="file">`, skip the fetch and use `db.exec(await file.text())` with the selected `File` object. The embedded API accepts SQL text, so your application controls file and network access.

## Security

Use trusted SQL and disposable credentials. The TCP server binds to loopback with a generated password by default. [TLS](https://lior-altarescu.github.io/mylitedb/GUIDE.html#tls-for-local-tests) is optional. A private Unix socket relies on directory permissions. Enabling `binlogAccounts` exports password verifiers, so protect those logs as credentials.

## Performance

A fork shares unchanged data with its seed. Writes copy the affected tree paths. Long-lived forks can keep older data in memory. Run `node bench.mjs` to measure your workload, or see the [fork benchmarks](https://lior-altarescu.github.io/mylitedb/docs/benchmarks.html) and [server measurements](https://lior-altarescu.github.io/mylitedb/docs/server-performance.html).

## Documentation

- [Shared sessions, container setup and failover tests](https://lior-altarescu.github.io/mylitedb/docs/testing-patterns.html)
- [User guide](https://lior-altarescu.github.io/mylitedb/GUIDE.html) and [supported SQL](https://lior-altarescu.github.io/mylitedb/GUIDE.html#supported-sql)
- [Replication and recovery](https://lior-altarescu.github.io/mylitedb/GUIDE.html#replication-and-recovery)
- [SQL fixture and migration tooling](https://lior-altarescu.github.io/mylitedb/KIT.html)
- [Release history](https://github.com/Lior-Altarescu/mylitedb/releases)

## Contributing

Start with the [bookstore test exercise](https://lior-altarescu.github.io/mylitedb/CONTRIBUTING.html#first-contribution). If you want to come back to the examples, [star MyLiteDB on GitHub](https://github.com/Lior-Altarescu/mylitedb).

To test the latest `main` build without Rust, open a successful [build on GitHub Actions](https://github.com/Lior-Altarescu/mylitedb/actions/workflows/build.yml?query=branch%3Amain), download the **npm-package** artifact and unzip it. In the extracted directory, run `npm install --save-dev ./mylitedb-*.tgz mysql2`. GitHub requires sign-in for artifact downloads. The Apple Silicon preview is cross-compiled on Intel macOS. Preview builds do not change the npm release.

Include the smallest SQL example that reproduces the issue, the MySQL version, and the expected and actual results. Remove credentials and customer data before sharing.

The npm package includes native servers. For a Git checkout, build the server locally with Rust before running the server suite. Rebuild after changing the engine or switching revisions.

```sh
npm install --no-save --package-lock=false
npm test
npm run build:server
npm run test:server
cargo test --release --locked
```

See [build instructions](https://lior-altarescu.github.io/mylitedb/GUIDE.html#verification-and-builds).

## License

[MIT](https://github.com/Lior-Altarescu/mylitedb/blob/main/LICENSE) · [Third-party notices](https://github.com/Lior-Altarescu/mylitedb/blob/main/THIRD-PARTY-NOTICES.txt) · [sql-ddl-kit license](https://github.com/Lior-Altarescu/mylitedb/blob/main/SQL-DDL-KIT-LICENSE.txt)
