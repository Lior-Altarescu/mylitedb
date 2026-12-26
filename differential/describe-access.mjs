import assert from "node:assert/strict";

export async function describeAccess(admin, connect) {
  await admin.query(
    "CREATE TABLE meta_base(id INT PRIMARY KEY, price INT, hidden INT)",
  );
  await admin.query(
    "CREATE VIEW meta_view AS SELECT id,price,hidden FROM meta_base",
  );
  await admin.query("CREATE USER meta_reader");
  const reader = await connect("meta_reader");
  const results = [];
  try {
    for (const name of ["meta_base", "meta_view"]) {
      const target = "ddl_test." + name;
      const full = "SHOW FULL COLUMNS FROM " + target;
      const describe = "DESCRIBE " + target;
      const fields = async () => {
        const [rows] = await reader.query(full);
        const [brief] = await reader.query(describe);
        assert.deepEqual(
          rows.map((r) => r.Field),
          brief.map((r) => r.Field),
        );
        return rows.map(({ Field, Privileges }) => [Field, Privileges]);
      };
      for (const sql of [full, describe]) {
        await assert.rejects(reader.query(sql), {
          errno: 1142,
          sqlState: "42000",
        });
      }
      for (const rights of [
        "SELECT(id), UPDATE(price)",
        "DELETE",
        "SHOW VIEW",
        "SELECT",
      ]) {
        await admin.query(
          "GRANT " + rights + " ON " + target + " TO meta_reader",
        );
        results.push(await fields());
        await admin.query(
          "REVOKE " + rights + " ON " + target + " FROM meta_reader",
        );
      }
      await assert.rejects(reader.query(full), {
        errno: 1142,
        sqlState: "42000",
      });
    }
    return results;
  } finally {
    await reader.end();
    await admin.query("DROP USER meta_reader");
    await admin.query("DROP VIEW meta_view");
    await admin.query("DROP TABLE meta_base");
  }
}
