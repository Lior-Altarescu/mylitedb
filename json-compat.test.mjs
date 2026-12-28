import { test } from "node:test";
import assert from "node:assert/strict";
import { withServer } from "mylitedb/testing";

const options = { executable: process.env.MYLITEDB_TEST_BINARY };
const docs = (name, check) => test(name, () => withServer(async server => {
  const q = sql => server.query(sql);
  await q("CREATE TABLE docs (id INT PRIMARY KEY, entity JSON)");
  await q(`INSERT INTO docs VALUES (1,'{"int":3,"arr":[7,8],"_revision":2}'),
    (2,'{"int":5,"arr":["7",[7]]}'), (3,'{}')`);
  await check(q);
}, options));

test("SET NAMES is available to readers without granting administrative rights", () =>
  withServer(async server => {
    await server.query("CREATE USER reader");
    await server.query("GRANT SELECT ON ddl_test.* TO reader");
    const c = await server.connect({ user: "reader", password: "" });
    try {
      await c.query("SET NAMES utf8mb4");
      await c.query("SET NAMES DEFAULT");
      await assert.rejects(c.query("SET NAMES nonexistent"), { errno: 1115 });
      await assert.rejects(c.query("SET GLOBAL read_only=1"), { errno: 1227 });
    } finally { await c.end(); }
  }, options));

docs("MEMBER OF distinguishes JSON strings, numbers and nested arrays", async q => {
  assert.deepEqual(await q("SELECT id FROM docs WHERE 7 MEMBER OF(JSON_EXTRACT(entity,'$.arr[*]'))"), [{id:1}]);
  assert.deepEqual(await q("SELECT id FROM docs WHERE '7' MEMBER OF(JSON_EXTRACT(entity,'$.arr')) AND id>1"), [{id:2}]);
  assert.deepEqual(await q("SELECT 3+4 MEMBER OF('[7]') AS found, NULL MEMBER OF('[]') AS absent"), [{found:1, absent:null}]);
});

docs("aggregate arguments accept JSON expressions and skip missing paths", async q => {
  const n = "CAST(JSON_EXTRACT(entity,'$.int') AS SIGNED)";
  const [row] = await q(`SELECT SUM(${n}) AS total, AVG(${n}) AS mean, COUNT(DISTINCT ${n}) AS n FROM docs`);
  assert.deepEqual([Number(row.total), Number(row.mean), row.n], [8,4,2]);
  assert.deepEqual(await q(`SELECT SUM(${n}) AS total FROM docs WHERE id=3`), [{total:null}]);
});

docs("JSON arithmetic stores a numeric revision", async q => {
  await q("UPDATE docs SET entity=JSON_SET(entity,'$._revision',CAST((JSON_EXTRACT(entity,'$._revision')+1) AS UNSIGNED)) WHERE id=1");
  assert.equal((await q("SELECT entity FROM docs WHERE id=1"))[0].entity._revision, 3);
});

docs("UPDATE IGNORE recognizes the modifier and skips duplicate keys", async q => {
  await q("UPDATE IGNORE docs SET entity=entity WHERE id=1");
  await q("UPDATE IGNORE docs SET id=2 WHERE id=1");
  assert.deepEqual(await q("SELECT id FROM docs ORDER BY id"), [{id:1},{id:2},{id:3}]);
  await assert.rejects(q("UPDATE docs SET id=2 WHERE id=1"), {errno:1062});
});

docs("DELETE IGNORE respects the predicate", async q => {
  await q("DELETE IGNORE FROM docs WHERE id=1");
  assert.deepEqual(await q("SELECT id FROM docs ORDER BY id"), [{id:2},{id:3}]);
});

docs("parenthesized SELECT retains WHERE and LIMIT", async q => {
  const rows = await q("(SELECT entity FROM docs WHERE id=1 AND JSON_UNQUOTE(JSON_EXTRACT(entity,'$.int'))='3' LIMIT 1);");
  assert.equal(rows.length,1);
  assert.equal(rows[0].entity.int,3);
});

docs("IGNORE skips only rows that violate foreign keys", async q => {
  await q("CREATE TABLE refs (doc_id INT, FOREIGN KEY (doc_id) REFERENCES docs(id))");
  await q("INSERT INTO refs VALUES (1)");
  await q("UPDATE IGNORE refs SET doc_id=4");
  assert.deepEqual(await q("SELECT doc_id FROM refs"), [{doc_id:1}]);
  await q("DELETE IGNORE FROM docs WHERE id<=2");
  assert.deepEqual(await q("SELECT id FROM docs ORDER BY id"), [{id:1},{id:3}]);
  await assert.rejects(q("DELETE FROM docs WHERE id=1"), {errno:1451});
});

test("prepared membership preserves parameter order and quoted identifiers", () =>
  withServer(async server => {
    const c = await server.connect();
    try {
      const sql = "SELECT ? MEMBER OF(JSON_ARRAY(?, 8)) AS matched, 'MEMBER OF' AS `member`";
      assert.deepEqual((await c.execute(sql, [7,7]))[0], [{matched:1, member:"MEMBER OF"}]);
      assert.deepEqual((await c.execute(sql, [9,7]))[0], [{matched:0, member:"MEMBER OF"}]);
      await assert.rejects(c.query("SELECT 7 MEMBER OF '[7]'"), {errno:1064});
    } finally { await c.end(); }
  }, options));

docs("JSON_OVERLAPS compares complete elements and shared key-value pairs", async q => {
  const cases = [
    ["[7,8]", "[8,9]", 1], ["[7,8]", '["7"]', 0],
    ["[7,8]", "7", 1], ["7.0", "[7]", 1],
    ["[[1,2]]", "[1,2]", 0], ["[[1,2]]", "[[1,2]]", 1],
    ['{"a":1,"b":2}', '{"a":1,"c":3}', 1],
    ['{"a":{"b":1}}', '{"a":{"b":1,"c":2}}', 0],
    ['[{"a":1}]', '{"a":1}', 1], ["null", "[null]", 1],
    ["[]", "[]", 0], ["{}", "{}", 0], ["true", "1", 0],
  ];
  for (const [a,b,want] of cases) {
    const [row] = await q(`SELECT JSON_OVERLAPS('${a}','${b}') AS x, JSON_OVERLAPS('${b}','${a}') AS y`);
    assert.deepEqual(row, {x:want, y:want});
  }
  assert.deepEqual(await q("SELECT id FROM docs WHERE JSON_OVERLAPS(JSON_EXTRACT(entity,'$.arr'), JSON_ARRAY(8,9))"), [{id:1}]);
  assert.deepEqual(await q("SELECT JSON_OVERLAPS('[]',NULL) AS x"), [{x:null}]);
  await assert.rejects(q("SELECT JSON_OVERLAPS('bad','[]')"), {errno:3141});
});

docs("SHOW KEYS filters index metadata before returning rows", async q => {
  assert.deepEqual(await q("SHOW KEYS FROM docs WHERE Key_name='PRIMARY' AND Column_name IS NULL"), []);
  const [primary] = await q("SHOW INDEX FROM docs WHERE Key_name='PRIMARY' AND column_name IS NOT NULL");
  assert.equal(primary.Column_name, "id");
  await q("CREATE INDEX by_id ON docs (id)");
  const keys = await q("SHOW INDEXES IN docs WHERE Non_unique=1 AND Seq_in_index=1");
  assert.deepEqual(keys.map(k => k.Key_name), ["by_id"]);
  await assert.rejects(q("SHOW KEYS FROM docs WHERE missing=1"), {errno:1054});
});

test("UPDATE IGNORE reports matched or changed rows according to FOUND_ROWS", () =>
  withServer(async server => {
    await server.query("CREATE TABLE docs (id INT PRIMARY KEY)");
    await server.query("INSERT INTO docs VALUES (1),(2)");
    for (const [flags, expected] of [["FOUND_ROWS",1],["-FOUND_ROWS",0]]) {
      const c = await server.connect({ flags });
      try {
        const [result] = await c.query("UPDATE IGNORE docs SET id=1 WHERE id=2");
        assert.equal(result.affectedRows, expected);
        assert.equal((await c.query("SHOW WARNINGS"))[0][0].Code, 1062);
        assert.deepEqual((await c.query("SELECT id FROM docs ORDER BY id"))[0], [{id:1},{id:2}]);
      } finally { await c.end(); }
    }
  }, options));

test("prepared SHOW KEYS filters functional indexes with NULL column names", () =>
  withServer(async server => {
    await server.query("CREATE TABLE docs (id INT PRIMARY KEY, INDEX by_expr ((id+1)))");
    const c = await server.connect();
    try {
      const sql = "SHOW KEYS FROM docs WHERE Key_name=? AND Column_name IS NULL";
      assert.deepEqual((await c.execute(sql, ["PRIMARY"]))[0], []);
      const [rows] = await c.execute(sql, ["by_expr"]);
      assert.equal(rows.length, 1);
      assert.equal(rows[0].Key_name, "by_expr");
      assert.equal(rows[0].Column_name, null);
      assert.ok(rows[0].Expression);
      const [result] = await c.execute("SELECT JSON_OVERLAPS(?, ?) AS matched", ["[7,8]", "[8,9]"]);
      assert.deepEqual(result, [{matched:1}]);
    } finally { await c.end(); }
  }, options));
