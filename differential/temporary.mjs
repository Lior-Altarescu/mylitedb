// All sessions share the same schema. The private tables deliberately use the
// same name and primary keys as each other and an existing permanent table.
export async function temporaryTables(connect) {
  const clients = [];
  try {
    for (let i = 0; i < 3; i++) clients.push(await connect());
    const [a, b, observer] = clients;
    const rows = async c => (await c.query("SELECT id FROM temp_scope ORDER BY id"))[0].map(r => r.id);
    await observer.query("CREATE TABLE temp_scope(id INT PRIMARY KEY)");
    await observer.query("INSERT INTO temp_scope VALUES(10)");
    await observer.query("SET SESSION TRANSACTION ISOLATION LEVEL READ UNCOMMITTED");
    await a.query("BEGIN");
    await a.query("SAVEPOINT earlier");
    await a.query("CREATE TEMPORARY TABLE temp_scope(id INT PRIMARY KEY)");
    await a.query("INSERT INTO temp_scope VALUES(1)");
    const before = await rows(a);
    await a.query("ROLLBACK TO earlier");
    const rolled = await rows(a);
    await a.query("INSERT INTO temp_scope VALUES(2)");
    await b.query("CREATE TEMPORARY TABLE temp_scope(id INT PRIMARY KEY)");
    await b.query("INSERT INTO temp_scope VALUES(2),(3)");
    await observer.query("INSERT INTO temp_scope VALUES(11)");
    await a.query("SELECT * FROM temp_scope FOR UPDATE");
    const during = await Promise.all(clients.map(rows));
    await a.query("COMMIT");
    await b.query("BEGIN");
    await b.query("DROP TEMPORARY TABLE temp_scope");
    await b.query("ROLLBACK");
    const after = await Promise.all(clients.map(rows));
    await a.query("DROP TEMPORARY TABLE temp_scope");
    const visible = await rows(a);
    await observer.query("DROP TABLE temp_scope");
    return {before, rolled, during, after, visible};
  } finally {
    await Promise.allSettled(clients.map(c => c.end()));
  }
}
