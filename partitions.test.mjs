import { MyLiteDB } from "./index.mjs";
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
const references = JSON.parse(
  readFileSync(new URL("./migration-reference.json", import.meta.url)),
);
for (const version of ["8.4", "9.7", "26.7", "26.10"]) {
  const db = new MyLiteDB({ version });
  const ref = references[version];
  db.exec(ref.generated);
  db.exec(
    "INSERT INTO sales VALUES (1,4),(100,2),(150,3);INSERT INTO labels VALUES ('a',1),('c',3);INSERT INTO windows_test VALUES ('2026-01-01');INSERT INTO audit_test VALUES ('2026-01-01')",
  );
  for (const [table, part, n] of [
    ["sales", "low", 1],
    ["sales", "high", 2],
    ["sales", "high0", 1],
    ["labels", "p2", 1],
    ["windows_test", "p1", 1],
    ["audit_test", "p1", 1],
  ]) {
    assert.equal(
      db.query(
        "SELECT COUNT(*) AS n FROM " + table + " PARTITION (" + part + ")",
      ).rows[0].n,
      n,
    );
  }
  const catalog =
    "SELECT table_name,partition_name,subpartition_name,partition_method,subpartition_method,partition_description FROM information_schema.partitions WHERE table_schema=database() ORDER BY table_name,partition_ordinal_position,subpartition_ordinal_position";
  const check = (client) =>
    assert.equal(
      client
        .query(catalog, [], { rowMode: "array" })
        .rows.map((r) => r.map((x) => x ?? "NULL").join("\t"))
        .join("\n"),
      ref.catalog,
    );
  check(db);
  const copy = new MyLiteDB({ version });
  for (const { Tables_in_ddl_test: t } of db.query("SHOW TABLES").rows)
    copy.query(db.query("SHOW CREATE TABLE " + t).rows[0]["Create Table"]);
  check(copy);
  copy.close();
  assert.throws(
    () => db.query("UPDATE labels SET tenant=9"),
    (e) => e.errno === 1526,
  );
  assert.equal(db.query("SELECT COUNT(*) AS n FROM labels").rows[0].n, 2);
  for (const { sql, errno, state } of ref.errors) {
    assert.throws(
      () => db.exec(sql),
      (e) => e.errno === errno && e.sqlState === state,
      sql,
    );
  }
  db.close();
  console.log(
    version,
    "partition routing, metadata, DDL replay and",
    ref.errors.length,
    "negative probes passed",
  );
}

{
  const db = new MyLiteDB();
  db.query(`CREATE TABLE \`q7-v3\` (
    \`h4-2\` INT, \`a3-z\` JSON,
    \`d8-k\` VARCHAR(36) GENERATED ALWAYS AS (\`a3-z\` ->> '$.v') STORED
  ) PARTITION BY RANGE (\`h4-2\`)
    SUBPARTITION BY KEY (\`d8-k\`) SUBPARTITIONS 2 (
      PARTITION \`p2-r\` VALUES LESS THAN (10),
      PARTITION \`p5-r\` VALUES LESS THAN MAXVALUE
    )`);
  const ddl = db.query("SHOW CREATE TABLE `q7-v3`").rows[0]["Create Table"];
  assert.match(ddl, /SUBPARTITION BY KEY\s*\(\s*`d8-k`\s*\) SUBPARTITIONS 2/i);
  db.query("DROP TABLE `q7-v3`");
  db.query(ddl);
  const leaves = ["p2-rsp0", "p2-rsp1", "p5-rsp0", "p5-rsp1"];
  assert.deepEqual(
    db.query(
      `SELECT subpartition_name, subpartition_method, subpartition_expression
       FROM information_schema.partitions WHERE table_name = 'q7-v3'
       ORDER BY partition_ordinal_position, subpartition_ordinal_position`,
      [],
      { rowMode: "array" },
    ).rows,
    leaves.map((name) => [name, "KEY", "`d8-k`"]),
  );
  db.query(`INSERT INTO \`q7-v3\` (\`h4-2\`, \`a3-z\`) VALUES
    (1, '{"v":"a"}'), (2, '{"v":"A"}'), (3, '{"v":"b"}'), (11, '{}')`);
  const contents = () =>
    leaves.map((leaf) =>
      db.query(
        `SELECT \`d8-k\` FROM \`q7-v3\` PARTITION (\`${leaf}\`) ORDER BY \`h4-2\``,
        [],
        { rowMode: "array" },
      ).rows.flat(),
    );
  const before = contents();
  const a = before.findIndex((values) => values.includes("a"));
  assert.ok(a === 0 || a === 1);
  assert.deepEqual(before[a], ["a", "A"]);
  assert.deepEqual(before[1 - a], ["b"]);
  assert.deepEqual(before.slice(2).flat(), [null]);
  db.query(`UPDATE \`q7-v3\` SET \`a3-z\` = '{"v":"b"}' WHERE \`h4-2\` = 11`);
  const after = contents();
  assert.deepEqual(after.slice(0, 2), before.slice(0, 2));
  assert.deepEqual(after[2 + a], []);
  assert.deepEqual(after[3 - a], ["b"]);

  db.query("DROP TABLE `q7-v3`");
  const composite = ddl.replace(
    /SUBPARTITION BY KEY\s*\(\s*`d8-k`\s*\)/i,
    "SUBPARTITION BY KEY ALGORITHM=2 (`d8-k`, `h4-2`)",
  );
  db.query(composite);
  assert.deepEqual(
    db.query(
      "SELECT DISTINCT subpartition_expression FROM information_schema.partitions WHERE table_name='q7-v3'",
      [],
      { rowMode: "array" },
    ).rows,
    [["`d8-k`,`h4-2`"]],
  );
  db.query(`INSERT INTO \`q7-v3\` (\`h4-2\`, \`a3-z\`) VALUES
    (1, '{"v":"a"}'), (2, '{"v":"a"}')`);
  assert.deepEqual(contents(), [["a"], ["a"], [], []]);
  db.close();
}
