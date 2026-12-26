import assert from "node:assert/strict";

export async function grantReports(admin, connect) {
  await admin.query("CREATE TABLE grant_items(id INT, price INT)");
  await admin.query("CREATE ROLE gr_base, gr_editor, gr_writer");
  await admin.query("CREATE USER gr_member");
  await admin.query("GRANT SELECT(id) ON ddl_test.grant_items TO gr_base");
  await admin.query("GRANT UPDATE(price) ON ddl_test.grant_items TO gr_editor");
  await admin.query("GRANT INSERT ON ddl_test.* TO gr_writer");
  await admin.query("GRANT gr_base TO gr_editor");
  await admin.query("GRANT gr_editor,gr_writer TO gr_member");
  await admin.query("SET DEFAULT ROLE gr_writer TO gr_member");
  const reader = await connect("gr_member");
  try {
    const report = async (db, suffix = "") =>
      (await db.query("SHOW GRANTS" + suffix))[0].map(
        (row) => Object.values(row)[0],
      );
    const direct = await report(admin, " FOR gr_member");
    const editor = await report(admin, " FOR gr_member USING gr_editor");
    const writer = await report(reader);
    assert.equal(direct.length, 2);
    assert.ok(
      editor.some((line) => line.includes("SELECT (`id`), UPDATE (`price`)")),
    );
    assert.ok(writer.some((line) => line.startsWith("GRANT INSERT ")));
    await reader.query("SET ROLE ALL");
    const all = await report(reader);
    assert.deepEqual(await report(reader, " FOR CURRENT_USER()"), all);
    assert.deepEqual(await report(reader, " FOR gr_member"), direct);
    assert.deepEqual(
      await report(reader, " FOR CURRENT_USER USING gr_editor"),
      editor,
    );
    assert.deepEqual(
      await report(admin, " FOR gr_member USING gr_editor, gr_writer"),
      all,
    );
    for (const role of ["gr_base", "gr_missing"]) {
      await assert.rejects(report(reader, " FOR gr_member USING " + role), {
        errno: 3530,
        sqlState: "HY000",
      });
    }
    await reader.query("SET ROLE NONE");
    assert.deepEqual(await report(reader), direct);
    return { direct, editor, writer, all };
  } finally {
    await reader.end();
    await admin.query("DROP USER gr_member");
    await admin.query("DROP ROLE gr_editor,gr_writer,gr_base");
    await admin.query("DROP TABLE grant_items");
  }
}
