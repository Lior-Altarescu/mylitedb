// Keep the probes on indexed keys at READ COMMITTED so that the test
// measures record locks independently of optimizer-dependent gap locks.
export async function joinLocks(connect) {
  const a = await connect();
  let b;
  const results = [];
  const read = async (client, sql, params) => {
    try {
      const [rows] = params ? await client.execute(sql, params) : await client.query(sql);
      results.push(rows);
    } catch (error) {
      if (![3568, 3569, 3572].includes(error.errno)) throw error;
      results.push([error.errno, error.sqlState]);
    }
  };
  try {
    b = await connect();
    for (const client of [a, b]) {
      await client.query("SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED");
    }
    await a.query("CREATE TABLE jl_jobs(id INT PRIMARY KEY, owner_id INT)");
    await a.query("CREATE TABLE jl_users(id INT PRIMARY KEY, priority INT)");
    await a.query("INSERT INTO jl_jobs VALUES(1,2),(2,1),(3,3)");
    await a.query("INSERT INTO jl_users VALUES(1,11),(2,22),(4,44)");
    const join = "SELECT j.id, u.priority FROM jl_jobs j JOIN jl_users u ON u.id=j.owner_id ";
    const job = "SELECT id FROM jl_jobs WHERE id=1";
    const user = "SELECT id FROM jl_users WHERE id=2";
    for (const mode of ["FOR UPDATE", "FOR UPDATE OF j", "FOR SHARE OF u"]) {
      await a.beginTransaction();
      await read(a, join + "WHERE j.id=? " + mode, [1]);
      await read(b, job + " FOR UPDATE NOWAIT");
      await read(b, user + " FOR UPDATE NOWAIT");
      await read(b, user + " FOR SHARE NOWAIT");
      await a.rollback();
    }
    await read(a, join + "FOR UPDATE OF missing_alias");
    await a.beginTransaction();
    await a.query(user + " FOR UPDATE");
    for (const sql of [join, join.replace(" JOIN ", " LEFT JOIN ")]) {
      for (const mode of ["FOR UPDATE SKIP LOCKED", "FOR UPDATE OF j SKIP LOCKED",
        "FOR UPDATE OF u SKIP LOCKED", "FOR SHARE NOWAIT"]) {
        await read(b, sql + "ORDER BY j.id " + mode);
      }
    }
    await a.commit();
    await read(b, join + "ORDER BY j.id FOR UPDATE NOWAIT");
    for (const mode of [
      "FOR UPDATE OF j, u",
      "FOR SHARE OF j FOR UPDATE OF u",
      "FOR UPDATE OF u FOR SHARE OF j",
    ]) {
      await a.beginTransaction();
      await read(a, join + "WHERE j.id=? " + mode, [1]);
      await read(b, job + " FOR SHARE NOWAIT");
      await read(b, user + " FOR SHARE NOWAIT");
      await read(b, job + " FOR UPDATE NOWAIT");
      await read(b, user + " FOR UPDATE NOWAIT");
      await a.rollback();
    }
    for (const mode of [
      "FOR UPDATE OF j,j", "FOR SHARE OF u FOR UPDATE OF u", "FOR UPDATE FOR SHARE OF j",
      "FOR SHARE OF j FOR UPDATE", "FOR UPDATE OF j,missing_alias", "FOR UPDATE OF jl_jobs",
    ]) {
      await read(a, join + mode);
    }
    await a.beginTransaction();
    await a.query(user + " FOR UPDATE");
    for (const mode of [
      "FOR UPDATE OF j NOWAIT FOR SHARE OF u SKIP LOCKED",
      "FOR SHARE OF j SKIP LOCKED FOR UPDATE OF u NOWAIT",
      "FOR UPDATE OF `j`, `u` NOWAIT",
      "FOR SHARE OF j, u SKIP LOCKED",
    ]) {
      await read(b, join + "ORDER BY j.id " + mode);
    }
    await a.rollback();
    await a.query("DROP TABLE jl_jobs");
    await a.query("DROP TABLE jl_users");
    return results;
  } finally {
    await Promise.allSettled([a.end(), b?.end()]);
  }
}
