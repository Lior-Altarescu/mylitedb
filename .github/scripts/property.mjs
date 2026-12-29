import assert from "node:assert/strict";
import { MyLiteDB } from "../../index.mjs";

const db = new MyLiteDB();
let seed = Number(process.env.GITHUB_RUN_ID || 42) >>> 0;
console.log("Integer query seed", seed);
const next = () => {
  seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
  return (seed % 20001) - 10000;
};
try {
  for (let i = 0; i < 1000; i++) {
    const a = next(),
      b = next();
    const [row] = db.query("SELECT ? + ? AS total, ? * ? AS product", [
      a,
      b,
      a,
      b,
    ]).rows;
    assert.equal(Number(row.total), a + b);
    assert.equal(Number(row.product), a * b || 0);
  }
} finally {
  db.close();
}
