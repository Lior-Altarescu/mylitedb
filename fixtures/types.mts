import { createMyLiteTest } from "mylitedb/vitest";
import type { MyLiteDB } from "mylitedb";
const test = createMyLiteTest({
  version: "8.4",
  seed(db) {
    db.exec("CREATE TABLE books (id INT)");
  },
});
test("typed fixture", ({ db }) => {
  const connection: MyLiteDB = db;
  connection.query("SELECT * FROM books");
});
// @ts-expect-error unsupported target
createMyLiteTest({ version: "unknown" });
