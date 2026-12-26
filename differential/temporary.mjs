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

// ALTER and TRUNCATE commit pending writes, including permanent rows. The
// temporary DDL itself must not modify the observer's permanent namesake.
export async function temporaryChanges(connect) {
  const owner = await connect();
  let peer;
  try {
    peer = await connect();
    const query = async sql => (await owner.query(sql))[0];
    const rejected = async sql => {
      try {
        await query(sql);
      } catch (error) {
        if (!error.errno) throw error;
        return [error.errno, error.sqlState];
      }
      throw Error("Expected rejection of " + sql);
    };
    const committed = async () => (await peer.query("SELECT id FROM ddl_marker ORDER BY id"))[0];
    await peer.query("CREATE TABLE ddl_marker(id INT PRIMARY KEY)");
    await query("CREATE TEMPORARY TABLE ddl_private(id INT AUTO_INCREMENT PRIMARY KEY, n INT)");
    await query("BEGIN");
    await query("INSERT INTO ddl_marker VALUES(1)");
    await query("INSERT INTO ddl_private(n) VALUES(2),(3)");
    const copied = (await query("ALTER TABLE ddl_private ADD flag INT DEFAULT 7")).affectedRows;
    await query("ROLLBACK");
    const afterAlter = await committed();
    const rows = await query("SELECT * FROM ddl_private ORDER BY id");
    const errors = [];
    for (const algorithm of ["INPLACE", "INSTANT"]) {
      errors.push(await rejected("ALTER TABLE ddl_private ADD extra INT, ALGORITHM=" + algorithm));
    }
    errors.push(await rejected("CREATE INDEX by_n ON ddl_private(n) ALGORITHM=INPLACE"));
    const indexed = (await query("CREATE INDEX by_n ON ddl_private(n)")).affectedRows;
    errors.push(await rejected("DROP INDEX by_n ON ddl_private ALGORITHM=INPLACE"));
    const dropped = (await query("DROP INDEX by_n ON ddl_private")).affectedRows;
    errors.push(await rejected("RENAME TABLE ddl_private TO invalid_target"));
    await query("START TRANSACTION READ ONLY");
    await query("UPDATE ddl_private SET n=9 WHERE id=1");
    await query("DELETE FROM ddl_private WHERE id=2");
    await query("INSERT INTO ddl_private(n) VALUES(4)");
    const locked = await query("SELECT * FROM ddl_private ORDER BY id FOR UPDATE");
    errors.push(await rejected("CREATE TEMPORARY TABLE forbidden(id INT)"));
    errors.push(await rejected("DROP TEMPORARY TABLE ddl_private"));
    errors.push(await rejected("INSERT INTO ddl_marker VALUES(99)"));
    await query("ROLLBACK");
    const restored = await query("SELECT * FROM ddl_private ORDER BY id");
    await query("BEGIN");
    await query("INSERT INTO ddl_marker VALUES(2)");
    await query("TRUNCATE TABLE ddl_private");
    await query("ROLLBACK");
    const afterTruncate = await committed();
    const first = (await query("INSERT INTO ddl_private(n) VALUES(5)")).insertId;
    const renamed = (await query("ALTER TABLE ddl_private RENAME TO ddl_marker")).affectedRows;
    const hidden = await query("SELECT * FROM ddl_marker");
    await query("DROP TEMPORARY TABLE ddl_marker");
    const visible = await query("SELECT * FROM ddl_marker ORDER BY id");
    await peer.query("DROP TABLE ddl_marker");
    return {copied, afterAlter, rows, errors, indexed, dropped, locked, restored,
      afterTruncate, first, renamed, hidden, visible};
  } finally {
    await Promise.allSettled([owner.end(), peer?.end()]);
  }
}
