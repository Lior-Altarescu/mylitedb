// Warm embedded startup only. Run with Node 24+ after npm ci --prefix .github/guides.
import { DatabaseSync } from "node:sqlite";
import { MyLiteDB } from "mylitedb";
import assert from "node:assert/strict";
import { seed } from "./labs.mjs";

const sql = "SELECT stock FROM books WHERE id = 1";
const engines = {
  MyLiteDB() {
    const db = new MyLiteDB();
    try {
      db.exec(seed);
      return db.query(sql).rows[0].stock;
    } finally {
      db.close();
    }
  },
  SQLite() {
    const db = new DatabaseSync(":memory:");
    try {
      db.exec(seed);
      return db.prepare(sql).get().stock;
    } finally {
      db.close();
    }
  },
};
const samples = { MyLiteDB: [], SQLite: [] };
for (let i = 0; i < 220; i++) {
  const order = Object.keys(engines);
  if (i % 2) order.reverse();
  for (const engine of order) {
    const start = performance.now();
    const value = engines[engine]();
    const elapsed = performance.now() - start;
    assert.equal(value, 100);
    if (i >= 20) samples[engine].push(elapsed);
  }
}
console.log(
  process.version,
  process.platform,
  process.arch,
  process.versions.sqlite,
);
for (const [engine, times] of Object.entries(samples)) {
  times.sort((a, b) => a - b);
  console.log(
    engine,
    "median ms",
    ((times[99] + times[100]) / 2).toFixed(3),
    "p95 ms",
    times[189].toFixed(3),
  );
}
