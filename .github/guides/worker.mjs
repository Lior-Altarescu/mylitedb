import { initMyLiteDB } from "./engine/browser.mjs";
import { seed } from "./labs.mjs";
const ready = initMyLiteDB();
let handles;
self.onmessage = async ({ data: { mode, index, sql } }) => {
  try {
    const DB = await ready;
    if (!handles || mode === "compatibility") {
      handles?.forEach((db) => db.close());
      const db = new DB();
      db.exec(seed);
      handles = [db];
      if (mode === "forks") handles.push(db.fork(), db.fork());
      if (mode === "transactions") handles.push(db.session());
    }
    const db = handles[index];
    const results = sql.trim() ? db.exec(sql) : [];
    const stock = handles.map((h) => {
      try {
        return (
          h.query("SELECT stock FROM books WHERE id=1").rows[0]?.stock ?? "—"
        );
      } catch {
        return "—";
      }
    });
    self.postMessage({
      stock,
      results: results
        .slice(-10)
        .map((r) =>
          r.rows ? { rows: r.rows.slice(0, 100), count: r.rows.length } : r,
        ),
    });
  } catch (error) {
    self.postMessage({ error: error.message ?? String(error) });
  }
};
