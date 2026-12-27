import assert from "node:assert/strict";

export async function jsonAggregates(query) {
  await query("CREATE TABLE agg(id INT PRIMARY KEY, k VARCHAR(20), v INT, KEY pair_idx(k,v))");
  const both = "SELECT JSON_ARRAYAGG(v) a, JSON_OBJECTAGG(id,v) o FROM agg";
  assert.deepEqual(await query(both), [{a:null,o:null}]);
  await query("INSERT INTO agg VALUES (1,'a',2),(2,'a',NULL),(3,'b',7)");
  const [row] = await query(both);
  // An unordered aggregate may read a covering index or scan the table.
  assert.deepEqual(row.a.sort(), [2,7,null]);
  assert.deepEqual(row.o, {"1":2,"2":null,"3":7});
  const groups = await query("SELECT k, JSON_ARRAYAGG(JSON_OBJECT('id',id,'v',v)) items FROM agg GROUP BY k ORDER BY k");
  for (const g of groups) g.items.sort((a,b) => a.id-b.id);
  assert.deepEqual(groups, [
    {k:"a",items:[{id:1,v:2},{id:2,v:null}]},
    {k:"b",items:[{id:3,v:7}]},
  ]);
  assert.deepEqual(await query("SELECT JSON_ARRAYAGG(v) a FROM agg WHERE id=2"), [{a:[null]}]);
  assert.deepEqual(await query("SELECT JSON_OBJECTAGG(k,id) o FROM (SELECT k,id FROM agg ORDER BY id LIMIT 2) src"), [{o:{a:2}}]);
  await assert.rejects(async () => query("SELECT JSON_OBJECTAGG(v,id) FROM agg"), {errno:3158,sqlState:"22032"});
  const indexes = await query(`SELECT INDEX_NAME, JSON_ARRAYAGG(COLUMN_NAME) cols,
      JSON_OBJECTAGG(SEQ_IN_INDEX,COLUMN_NAME) positions
    FROM information_schema.statistics WHERE TABLE_SCHEMA=? AND TABLE_NAME='agg'
    GROUP BY INDEX_NAME ORDER BY INDEX_NAME`, ["ddl_test"]);
  for (const index of indexes) index.cols.sort();
  assert.deepEqual(indexes, [
    {INDEX_NAME:"pair_idx",cols:["k","v"],positions:{1:"k",2:"v"}},
    {INDEX_NAME:"PRIMARY",cols:["id"],positions:{1:"id"}},
  ]);
}
