const fixture =
  "CREATE TABLE books (id INT PRIMARY KEY, stock INT); INSERT INTO books VALUES (1, 100);";
const embedded = (code) => `import { MyLiteDB } from "mylitedb";
const db = new MyLiteDB();
try {
  db.exec("${fixture}");
  ${code}
} finally {
  db.close();
}`;
const server = (code) => `import { withServer } from "mylitedb/testing";

await withServer(async server => {
  await server.query("CREATE TABLE books (id INT PRIMARY KEY, stock INT)");
  await server.query("INSERT INTO books VALUES (1, 100)");
  ${code}
});`;
const cluster = (code) => `import { withCluster } from "mylitedb/testing";

await withCluster(async cluster => {
  const writer = cluster.primary;
  const [replica] = cluster.replicas;
  await writer.query("CREATE TABLE books (id INT PRIMARY KEY, stock INT)");
  await writer.query("INSERT INTO books VALUES (1, 100)");
  await cluster.waitForReplication();
  ${code}
});`;
const test = `import { MyLiteDB } from "mylitedb";

test("selling one book leaves the seed intact", () => {
  const seed = new MyLiteDB();
  seed.exec("${fixture}");
  const sale = seed.fork();
  try {
    sale.query("UPDATE books SET stock = stock - 1 WHERE id = 1");
    expect(sale.query("SELECT stock FROM books").rows[0].stock).toBe(99);
    expect(seed.query("SELECT stock FROM books").rows[0].stock).toBe(100);
  } finally {
    sale.close();
    seed.close();
  }
});`;
const browser = `import { initMyLiteDB } from "mylitedb/browser";
const DB = await initMyLiteDB();
const db = new DB();`;
const stock =
  'console.log(db.query("SELECT stock FROM books WHERE id = ?", [1]).rows[0].stock);';
const kit =
  'import { buildSchema } from "sql-ddl-kit";\nimport { MyLiteDB } from "mylitedb";';
const ddl =
  "CREATE TABLE books (id INT PRIMARY KEY); ALTER TABLE books ADD COLUMN stock INT;";
export const lessons = [
  [
    "mysql-without-docker",
    "Test MySQL applications in Node.js without Docker",
    "Start a temporary MySQL-compatible server on a free local port and query inventory through its managed client.",
    "A test that opens sockets needs a listening server. The native helper includes one in the npm package and closes it when the callback finishes, including when an assertion fails.",
    server(
      'const rows = await server.query("SELECT stock FROM books WHERE id = 1");\n  console.log(rows[0].stock);',
    ),
    "100",
    "Use the temporary connection settings for the application under test. Keep its configuration separate from production. Check storage engine and optimizer behavior on the target MySQL release.",
    "server",
  ],
  [
    "in-memory-node",
    "Create an in-memory MySQL-compatible database in JavaScript",
    "Load two statements into an embedded database and retrieve one stock level with a bound parameter.",
    "Use exec for the setup script. Use query for a single statement and pass values separately. Each new database starts empty.",
    embedded(stock),
    "100",
    "Change the lookup key to 2 and inspect the rows array before reading its first element. A missing book produces an empty result, which differs from zero stock.",
    "sql",
  ],
  [
    "browser-wasm",
    "Run MySQL-compatible SQL in a browser with WebAssembly",
    "Initialize MyLiteDB once, load a small catalog and display a query result without sending SQL to a server.",
    "Use a bundler that supports module imports and Wasm URLs. Put the code in the browser entry module. Serve the application over HTTP with the Wasm file available alongside its JavaScript binding.",
    `${browser}
try {
  db.exec("${fixture}");
  document.body.textContent = String(db.query("SELECT stock FROM books").rows[0].stock);
} finally { db.close(); }`,
    "100",
    "The first visit downloads the engine. Inspect the network panel for a successful Wasm request if initialization fails. Reloading discards the in-memory table.",
    "browser",
  ],
  [
    "vitest",
    "Test MySQL-style inventory updates with Vitest",
    "Assert a sale against a fork and check that its starting inventory remains unchanged.",
    "Save the test as stock.test.mjs. The two assertions check both the change and isolation. A test checking only the sale would also pass if the two handles shared a table.",
    'import { test, expect } from "vitest";\n' + test,
    "1 passing test",
    "For many cases in one worker, load the fixture in beforeAll and close it in afterAll. Create and close a fork inside every test.",
    "vitest",
  ],
  [
    "jest",
    "Run database tests in Jest with MyLiteDB",
    "Use a Jest test to catch an accidental write to a shared database fixture.",
    "Use Node 24 and save this as inventory.test.mjs. Run Jest with ESM support. The seed assertion will fail if a shared session replaces the fork.",
    'import { test, expect } from "@jest/globals";\n' + test,
    "1 passing test",
    "In a suite with multiple workers, each worker needs its own fixture. Close child databases before disposing of the shared seed.",
    "jest",
  ],
  [
    "mysql2",
    "Test mysql2 queries without installing MySQL",
    "Point a mysql2 connection at a temporary server and check a parameterized query.",
    "Pass the generated connection options straight to the driver. Keep the credentials out of test output. Close the client before the server callback returns.",
    'import mysql from "mysql2/promise";\n' +
      server(`const client = await mysql.createConnection(server.connectionOptions);
  try {
    const [rows] = await client.execute("SELECT stock FROM books WHERE id = ?", [1]);
    console.log(rows[0].stock);
  } finally { await client.end(); }`),
    "100",
    "Point the same repository function at a real MySQL test server for a second check of driver behavior, SQL modes and data conversions.",
    "server",
  ],
  [
    "github-actions",
    "Run database tests in GitHub Actions without Docker",
    "Run an embedded inventory check in CI with a lockfile and no database service.",
    "Save this file as stock.mjs. Commit the package manifest and lockfile alongside it. A failed assertion makes Node exit unsuccessfully.",
    'import assert from "node:assert/strict";\n' +
      embedded(`assert.equal(db.query("SELECT COUNT(*) AS n FROM books").rows[0].n, 1);
  console.log("Inventory check passed");`),
    "Inventory check passed",
    "Use this fast check on pull requests. Keep a separate job for engine-specific behavior against the MySQL release you deploy.",
    "sql",
    `name: Inventory
on: pull_request
permissions:
  contents: read
jobs:
  inventory:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7
        with:
          persist-credentials: false
      - uses: actions/setup-node@v7
        with:
          node-version: 24
      - run: npm ci --ignore-scripts
      - run: node stock.mjs`,
  ],
  [
    "parallel-tests",
    "Isolate parallel database tests with fork()",
    "Give two test cases different sales while keeping the original stock unchanged.",
    "Create independent handles before either case mutates the fixture. Each case can commit its own changes. This example alternates writes to expose accidental state sharing.",
    embedded(`const a = db.fork(), b = db.fork();
  try {
    a.query("UPDATE books SET stock = stock - 10");
    b.query("UPDATE books SET stock = stock - 30");
    console.log([db,a,b].map(x => x.query("SELECT stock FROM books").rows[0].stock).join(", "));
  } finally { a.close(); b.close(); }`),
    "100, 90, 70",
    "Forks isolate data within one runtime. For parallel worker processes load a seed in each process. This example checks isolation, not throughput.",
    "fork",
  ],
  [
    "fixtures",
    "Reuse one SQL fixture across a thousand test cases",
    "Load the catalog once and dispose of each test copy immediately after its assertion.",
    "Repeated fixture setup can dominate a small test. Count successful reads before mutating each copy so a write leaking back to the seed becomes visible.",
    embedded(`let clean = 0;
  for (let i = 0; i < 1000; i++) {
    const copy = db.fork();
    try {
      if (copy.query("SELECT stock FROM books").rows[0].stock === 100) clean++;
      copy.query("DELETE FROM books");
    } finally { copy.close(); }
  }
  console.log(clean);`),
    "1000",
    "Each copy initially shares storage with its seed. Holding on to every copy can retain old versions. Measure memory with your actual fixture size.",
    "fork",
  ],
  [
    "transactions",
    "Test transactions, savepoints and rollback",
    "Keep a sale while undoing an extra adjustment using a savepoint.",
    "The first statement reserves five books. The second adjustment accidentally removes the remaining inventory. Roll back only the adjustment and commit the reservation.",
    embedded(`db.exec("BEGIN; UPDATE books SET stock = stock - 5; SAVEPOINT reserved;");
  db.exec("UPDATE books SET stock = 0; ROLLBACK TO reserved; COMMIT;");
  ${stock}`),
    "95",
    "Try a full ROLLBACK in place of ROLLBACK TO and COMMIT. Stock should return to 100. Verify isolation and lock timing on InnoDB separately.",
    "transactions",
  ],
  [
    "replication",
    "Test MySQL-style replication locally in Node.js",
    "Write a fixture to a primary and read the committed row from a replica.",
    "Use the cluster wait helper after the write. A fixed delay can pass on one machine and fail on another. Read from the replica explicitly.",
    cluster(
      'console.log((await replica.query("SELECT stock FROM books"))[0].stock);',
    ),
    "100",
    "The helper coordinates nodes in one process. This proves the local replica received a row. It cannot measure production replication lag.",
    "cluster",
  ],
  [
    "failover",
    "Simulate database failover in Node.js",
    "Stop a local writer, promote a synchronized replica and verify a sale after recovery.",
    "The fixture must reach the standby before promotion. Direct the next write to the new primary. Restart the previous writer and read it after synchronization.",
    cluster(`await writer.crash();
  await cluster.promote(0);
  await cluster.primary.query("UPDATE books SET stock = 98");
  await writer.restart();
  await cluster.waitForReplication();
  console.log((await writer.query("SELECT stock FROM books"))[0].stock);`),
    "98",
    "A simulated node crash leaves the cluster process alive. Test client reconnection, network failures and disk recovery in a separate environment.",
    "cluster",
  ],
  [
    "migrations",
    "Test SQL migration files without Docker",
    "Inspect the table produced by a migration and run a write against it using SQL DDL Kit and MyLiteDB.",
    "Use the exact same SQL for both checks. For a file, replace the inline SQL with readFileSync from node:fs using UTF-8. Apply files in deployment order.",
    `${kit}
const sql = "${ddl}";
const table = buildSchema(sql, {dialect:"mysql", version:"8.4"}).getTable("books");
console.log(table.columns.map(c => c.name).join(", "));
const db = new MyLiteDB({version:"8.4"});
try {
  db.exec(sql);
  db.query("INSERT INTO books VALUES (1, 100)");
  ${stock}
} finally { db.close(); }`,
    "id, stock\n100",
    "A successful replay checks one supported path. Test upgrades on populated fixtures as well as an empty database. Version selection does not imply full MySQL compatibility.",
    "kit",
  ],
  [
    "offline-playground",
    "Build a local SQL playground with WebAssembly",
    "Connect a text editor to an embedded database and render results using textContent.",
    "Create a page with a textarea containing SELECT 42 AS stock, a button and a pre element. Load the module after those elements. Bundle all assets locally to run without an external SQL service.",
    `${browser}
const output = document.querySelector("pre");
document.querySelector("button").onclick = () => {
  try {
    const result = db.exec(document.querySelector("textarea").value);
    output.textContent = JSON.stringify(result);
  } catch (error) { output.textContent = error.message; }
};`,
    '[{"rows":[{"stock":42}]}]',
    "This small demo keeps tables between clicks. For large input use a worker with a time limit, as in the public playground. For repeat visits offline cache the application assets separately.",
    "browser",
  ],
  [
    "startup",
    "Benchmark database startup and fixture cost",
    "Measure a warm embedded database creation, one query and cleanup separately from module import.",
    "Use the same Node version, machine and workload for each run. The first ten iterations warm up the runtime. Each timed iteration creates a new database.",
    `import { MyLiteDB } from "mylitedb";
const times = [];
for (let i = 0; i < 110; i++) {
  const start = performance.now();
  const db = new MyLiteDB();
  db.query("SELECT 1");
  db.close();
  if (i >= 10) times.push(performance.now() - start);
}
times.sort((a,b) => a-b);
console.log("Median ms", (times[49]+times[50])/2);`,
    "Median ms followed by a machine-dependent number",
    "This excludes module loading and TCP startup. Measure a native server from start through a successful query and record shutdown separately. Do not compare one number with a cold image download.",
    "sql",
  ],
  [
    "schema-fixture",
    "Turn MySQL DDL into a tested inventory fixture",
    "Use SQL DDL Kit to check a column contract before loading inventory into MyLiteDB.",
    "A fixture loader expecting stock should fail early if a migration has removed it. Validate the expected columns first, then bind the seed values.",
    `${kit}
const sql = "CREATE TABLE books (id INT PRIMARY KEY, stock INT);";
const table = buildSchema(sql, {dialect:"mysql",version:"8.4"}).getTable("books");
if (!table.columns.some(c => c.name === "stock")) throw Error("Missing stock");
const db = new MyLiteDB({version:"8.4"});
try {
  db.exec(sql);
  db.query("INSERT INTO books (id, stock) VALUES (?, ?)", [1, 100]);
  ${stock}
} finally { db.close(); }`,
    "100",
    "Add checks for types and nullability to match the reader contract. A column name alone cannot guarantee the expected units.",
    "kit",
  ],
  [
    "breaking-changes",
    "Catch a dropped inventory column before deployment",
    "Detect a reader breaking change with a schema diff and an executable query check.",
    "The proposed migration drops stock. Inspect the planned removal first. Then run an old reader against a disposable copy of the proposed schema.",
    `import { diffSchemas } from "sql-ddl-kit-diff";
import { MyLiteDB } from "mylitedb";
const before = "CREATE TABLE books (id INT PRIMARY KEY, stock INT);";
const after = "CREATE TABLE books (id INT PRIMARY KEY);";
const plan = diffSchemas(before, after, {dialect:"mysql",version:"8.4"});
console.log(plan.risk.level);
const db = new MyLiteDB({version:"8.4"});
try {
  db.exec(after);
  try { db.query("SELECT stock FROM books"); }
  catch (error) { if (!error.isSqlError) throw error; console.log("Reader failed"); }
} finally { db.close(); }`,
    "critical\nReader failed",
    "In CI fail on unexpected errors. Retire the old reader before removing its column. This demonstration deliberately catches the expected SQL failure.",
    "diff",
  ],
  [
    "schema-pipeline",
    "Build a Node.js schema test pipeline",
    "Run a static schema check, replay the proposed DDL and test an isolated write in sequence.",
    "The pipeline stops on the first failed assertion. This separates a missing column from a failure in the application query.",
    `${kit}
import assert from "node:assert/strict";
const sql = "${ddl}";
const table = buildSchema(sql,{dialect:"mysql",version:"8.4"}).getTable("books");
assert.deepEqual(table.columns.map(c => c.name), ["id", "stock"]);
const seed = new MyLiteDB({version:"8.4"});
try {
  seed.exec(sql);
  const copy = seed.fork();
  try {
    copy.query("INSERT INTO books VALUES (1, 100)");
    assert.equal(copy.query("SELECT stock FROM books").rows[0].stock, 100);
    assert.equal(seed.query("SELECT * FROM books").rows.length, 0);
    console.log("Schema and fixture passed");
  } finally { copy.close(); }
} finally { seed.close(); }`,
    "Schema and fixture passed",
    "Run the script before a staging migration. Include a final test with your production database engine for dialect differences.",
    "kit",
  ],
];
