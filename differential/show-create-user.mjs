import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";

export async function showCreateUser(query,connect) {
  const password=randomBytes(16).toString("hex");
  await query("CREATE ROLE 'scu_role'");
  await query("CREATE USER 'scu_reader'@'%' IDENTIFIED BY ?",[password]);
  await query("CREATE USER 'scu_default'@'%'");
  await query("GRANT 'scu_role' TO 'scu_default'");
  await query("SET DEFAULT ROLE 'scu_role' TO 'scu_default'");
  await query("CREATE USER 'scu_policy' REQUIRE SSL WITH MAX_QUERIES_PER_HOUR 3 MAX_UPDATES_PER_HOUR 2 MAX_CONNECTIONS_PER_HOUR 5 MAX_USER_CONNECTIONS 7 PASSWORD EXPIRE INTERVAL 7 DAY ACCOUNT LOCK PASSWORD HISTORY 3 PASSWORD REUSE INTERVAL 5 DAY PASSWORD REQUIRE CURRENT FAILED_LOGIN_ATTEMPTS 2 PASSWORD_LOCK_TIME UNBOUNDED COMMENT 'hello'");
  await query("CREATE USER 'scu_tls' REQUIRE SUBJECT 'a' AND ISSUER 'b' AND CIPHER 'c' PASSWORD EXPIRE NEVER PASSWORD REQUIRE CURRENT OPTIONAL ATTRIBUTE '{\"k\":1}'");
  await query("CREATE USER 'scu_zero' PASSWORD HISTORY 0 PASSWORD REUSE INTERVAL 0 DAY FAILED_LOGIN_ATTEMPTS 5");
  const result=[];
  for(const name of ["scu_role","scu_default","scu_policy","scu_tls","scu_zero"]) {
    result.push(await query("SHOW CREATE USER '"+name+"'"));
  }
  await assert.rejects(query("SHOW CREATE USER 'scu_missing'"),{errno:1396,sqlState:"HY000"});
  await assert.rejects(query("SHOW CREATE USER"),{errno:1064});
  const client=await connect({user:"scu_reader",password});
  try {
    for (const account of ["CURRENT_USER","CURRENT_USER()","'scu_reader'@'%'"]) {
      const [rows]=await client.query("SHOW CREATE USER "+account);
      const statement=rows[0]["CREATE USER for scu_reader@%"];
      assert.ok(statement?.includes(" AS <secret> REQUIRE ") && !statement.includes(password));
      result.push(rows);
    }
    assert.deepEqual((await client.execute("SHOW CREATE USER CURRENT_USER()"))[0],result.at(-1));
    for (const account of ["scu_default","scu_missing"]) {
      await assert.rejects(client.query("SHOW CREATE USER '"+account+"'"),{errno:1044,sqlState:"42000"});
    }
    await query("GRANT SELECT ON mysql.user TO 'scu_reader'");
    await assert.rejects(client.query("SHOW CREATE USER 'scu_default'"),{errno:1044});
    await query("GRANT SELECT ON mysql.* TO 'scu_reader'");
    const other="SHOW CREATE USER 'scu_default'";
    result.push((await client.query(other))[0]);
    assert.deepEqual((await client.execute(other))[0],result.at(-1));
    await query("REVOKE SELECT ON mysql.* FROM 'scu_reader'");
    await assert.rejects(client.execute(other),{errno:1044,sqlState:"42000"});
  } finally {await client.end();}
  return result;
}
