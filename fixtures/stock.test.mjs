import { expect, afterAll } from "vitest";
import { createMyLiteTest } from "mylitedb/vitest";

const sql =
  "CREATE TABLE books (id INT PRIMARY KEY, stock INT NOT NULL); INSERT INTO books VALUES (1, 5);";
let setups = 0;
const copies = new Set();
const test = createMyLiteTest({
  async seed(db) {
    setups++;
    await Promise.resolve();
    db.exec(sql);
  },
});

for (const quantity of [2, 5, 7]) {
  test.concurrent("reserve " + quantity, async ({ db }) => {
    copies.add(db);
    const read = () =>
      db.query("SELECT stock FROM books WHERE id = 1").rows[0].stock;
    expect(read()).toBe(5);
    db.query("UPDATE books SET stock = stock - ? WHERE id = 1 AND stock >= ?", [
      quantity,
      quantity,
    ]);
    await new Promise((resolve) => setImmediate(resolve));
    expect(read()).toBe(quantity > 5 ? 5 : 5 - quantity);
  });
}

afterAll(() => {
  expect(setups).toBe(1);
  expect(copies.size).toBe(3);
  for (const db of copies) expect(() => db.query("SELECT 1")).toThrow();
});

const other = createMyLiteTest({ seed: sql.replace("(1, 5)", "(1, 9)") });
other("a second fixture has a separate seed", ({ db }) => {
  expect(db.query("SELECT stock FROM books").rows[0].stock).toBe(9);
});
