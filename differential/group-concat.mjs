import assert from "node:assert/strict";

export async function groupConcat(query) {
  assert.deepEqual(await query("SELECT 1 FROM dual"), [{"1":1}]);
  assert.deepEqual(await query("SELECT 1 AS ok FROM DuAl WHERE 0"), []);
  assert.deepEqual(await query("SELECT ? AS n FROM DUAL UNION ALL SELECT 2 FROM dual", [1]), [{n:1},{n:2}]);
  await query("CREATE TABLE `dual` (n INT)");
  assert.deepEqual(await query("SELECT n FROM `dual`"), []);
  await query("CREATE TABLE g(id INT PRIMARY KEY, v VARCHAR(32), KEY ix(v,id))");
  await query("INSERT INTO g VALUES(1,'b'),(2,'a'),(3,'a'),(4,NULL)");
  const values = expr => query("SELECT GROUP_CONCAT(" + expr + ") AS c FROM g");
  // MySQL can choose a covering index when no order is requested.
  assert.deepEqual((await values("v"))[0].c.split(",").sort(), ["a","a","b"]);
  assert.deepEqual(await values("v ORDER BY id DESC"), [{c:"a,a,b"}]);
  assert.deepEqual((await values("v SEPARATOR '::'"))[0].c.split("::").sort(), ["a","a","b"]);
  assert.deepEqual(await values("DISTINCT v"), [{c:"a,b"}]);
  assert.deepEqual(await values("DISTINCT v ORDER BY v DESC SEPARATOR '|'"), [{c:"b|a"}]);
  assert.deepEqual(await values("v,id ORDER BY v ASC,id DESC SEPARATOR ''"), [{c:"a3a2b1"}]);
  assert.deepEqual(await query("SELECT GROUP_CONCAT(v) AS c FROM g WHERE id>4"), [{c:null}]);
  assert.deepEqual(await query("SELECT GROUP_CONCAT(v) AS c FROM g WHERE id=4"), [{c:null}]);
  assert.deepEqual(await query(`SELECT S.TABLE_NAME, S.INDEX_NAME,
      GROUP_CONCAT(C.COLUMN_NAME ORDER BY C.ORDINAL_POSITION) AS cols
    FROM information_schema.STATISTICS S JOIN information_schema.COLUMNS C
      ON C.TABLE_SCHEMA=S.TABLE_SCHEMA AND C.TABLE_NAME=S.TABLE_NAME AND C.COLUMN_NAME=S.COLUMN_NAME
    WHERE S.TABLE_SCHEMA=? AND S.TABLE_NAME='g'
    GROUP BY S.TABLE_NAME, S.INDEX_NAME ORDER BY S.INDEX_NAME`, ["ddl_test"]), [
    {TABLE_NAME:"g",INDEX_NAME:"ix",cols:"id,v"},
    {TABLE_NAME:"g",INDEX_NAME:"PRIMARY",cols:"id"},
  ]);
  assert.deepEqual(await query("SELECT @@group_concat_max_len AS n"), [{n:1024}]);
  await query("SET SESSION group_concat_max_len=4");
  assert.deepEqual(await values("v ORDER BY id"), [{c:"b,a,"}]);
  assert.equal((await query("SHOW WARNINGS"))[0].Code,1260);
  assert.deepEqual(await query("SELECT GROUP_CONCAT('abcé') AS c FROM DUAL"), [{c:"abc"}]);
  await query("SET group_concat_max_len=DEFAULT");
  assert.deepEqual(await values("v ORDER BY 1"), [{c:"a,a,b"}]);
}
