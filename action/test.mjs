import mysql from "mysql2/promise";
import { strict as assert } from "node:assert";
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { join } from "node:path";

const db = await mysql.createConnection(process.env.DATABASE_URL);
try {
  assert.equal(db.config.port, Number(process.env.EXPECTED_PORT));
  assert.equal(db.config.database, "library");
  const [rows] = await db.query("SELECT title FROM books WHERE id = 1");
  assert.deepEqual(rows, [{ title: "Night Sky" }]);
} finally {
  await db.end();
}

// A second instance checks isolation, defaults and the post-job hook.
const dir = mkdtempSync(join(process.env.RUNNER_TEMP, "check-"));
const env = {
  ...process.env,
  RUNNER_TEMP: dir,
  GITHUB_OUTPUT: join(dir, "out"),
  GITHUB_STATE: join(dir, "state"),
};
delete env.DATABASE_URL;
const run = (file, extra) =>
  execFileSync(process.execPath, ["action/" + file + ".mjs"], {
    env: { ...env, ...extra },
    stdio: ["ignore", "pipe", "ignore"],
    encoding: "utf8",
  });
try {
  assert.throws(() => run("main", { INPUT_DATABASE: "bad\nvalue" }));
  assert.throws(() => run("main", { INPUT_PORT: "65536" }));
  const log = run("main", {
    "INPUT_MYSQL-VERSION": "9.7",
    GITHUB_ACTIONS: "false",
  });
  const instance = readFileSync(env.GITHUB_STATE, "utf8").trim().slice(4);
  try {
    const url = readFileSync(env.GITHUB_OUTPUT, "utf8")
      .match(/^url=(.+)$/m)[1]
      .trim();
    assert(
      !log.includes(new URL(url).password),
      "Local logs must omit the password",
    );
    const other = await mysql.createConnection(url);
    try {
      assert.equal(other.config.database, "test_db");
      assert.notEqual(other.config.port, Number(process.env.EXPECTED_PORT));
      assert.deepEqual((await other.query("SHOW TABLES"))[0], []);
    } finally {
      await other.end();
    }
  } finally {
    run("post", { STATE_dir: instance });
    assert(!existsSync(instance));
  }
} finally {
  rmSync(dir, { recursive: true, force: true });
}
console.log("Seed, connection, isolation, input validation and cleanup passed");
