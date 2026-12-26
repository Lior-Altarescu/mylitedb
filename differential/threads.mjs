import assert from "node:assert/strict";

export async function threadCases(admin, worker, monitor) {
  const variables = "SELECT VARIABLE_NAME, VARIABLE_VALUE FROM performance_schema.variables_by_thread " +
    "WHERE THREAD_ID=PS_THREAD_ID(?) AND VARIABLE_NAME IN ('autocommit','collation_connection'," +
    "'innodb_lock_wait_timeout','max_execution_time','sql_log_bin','time_zone','transaction_isolation'," +
    "'gtid_next','read_only','version') ORDER BY VARIABLE_NAME";
  const status = "SELECT VARIABLE_NAME, VARIABLE_VALUE FROM performance_schema.status_by_thread " +
    "WHERE THREAD_ID=PS_THREAD_ID(?) AND VARIABLE_NAME IN ('Ssl_cipher','Ssl_version','Questions','Threads_running','Com_select') ORDER BY VARIABLE_NAME";
  const read = async sql => Object.fromEntries((await monitor.execute(sql,[worker.threadId]))[0]
    .map(r => [r.VARIABLE_NAME,r.VARIABLE_VALUE]));
  for (const table of ["threads","variables_by_thread","status_by_thread"]) {
    await assert.rejects(monitor.query("SELECT * FROM performance_schema."+table), {errno:1142});
    await admin.query("GRANT SELECT ON performance_schema."+table+" TO 'kill_ops'@'localhost'");
  }
  const byThread = "events_statements_summary_by_thread_by_event_name";
  const global = "events_statements_summary_global_by_event_name";
  for (const table of [byThread,global]) {
    await assert.rejects(monitor.query("SELECT COUNT_STAR FROM performance_schema."+table), {errno:1142});
    await admin.query("GRANT SELECT ON performance_schema."+table+" TO 'kill_ops'@'localhost'");
  }
  const selectStats = async () => {
    const [[row]] = await monitor.execute(
      "SELECT COUNT_STAR, SUM_ROWS_SENT, SUM_ERRORS FROM performance_schema."+byThread+
      " WHERE THREAD_ID=PS_THREAD_ID(?) AND EVENT_NAME='statement/sql/select'",[worker.threadId]);
    return row;
  };
  const base = await selectStats();
  await worker.query("SELECT 1 UNION ALL SELECT 2");
  await assert.rejects(worker.query("SELECT * FROM ddl_test.missing_summary_table"), {errno:1146});
  const current = await selectStats();
  assert.equal(current.COUNT_STAR - base.COUNT_STAR, 2);
  assert.equal(current.SUM_ROWS_SENT - base.SUM_ROWS_SENT, 2);
  assert.equal(current.SUM_ERRORS - base.SUM_ERRORS, 1);
  const inserts = async () => {
    const [[row]] = await monitor.query("SELECT COUNT_STAR, SUM_ROWS_AFFECTED FROM performance_schema."+
      global+" WHERE EVENT_NAME='statement/sql/insert'");
    return row;
  };
  await admin.query("CREATE TABLE ddl_test.summary_rows (id INT PRIMARY KEY)");
  try {
    const initial = await inserts();
    await admin.query("INSERT INTO ddl_test.summary_rows VALUES (1),(2)");
    const final = await inserts();
    assert.equal(final.COUNT_STAR - initial.COUNT_STAR, 1);
    assert.equal(final.SUM_ROWS_AFFECTED - initial.SUM_ROWS_AFFECTED, 2);
  } finally {
    await admin.query("DROP TABLE ddl_test.summary_rows");
  }
  const [[{currentId,lookup,missing}]] = await worker.query(
    "SELECT PS_CURRENT_THREAD_ID() AS currentId, PS_THREAD_ID(CONNECTION_ID()) AS lookup, PS_THREAD_ID(9999999) AS missing");
  assert.equal(lookup,currentId);
  assert.equal(missing,null);
  const [threads] = await monitor.execute(
    "SELECT THREAD_ID, PS_THREAD_ID(PROCESSLIST_ID) AS lookup FROM performance_schema.threads WHERE PROCESSLIST_ID=?", [worker.threadId]);
  assert.deepEqual(threads,[{THREAD_ID:currentId,lookup:currentId}]);
  const [[self]] = await worker.query("SELECT CONNECTION_ID() AS id");
  assert.equal(self.id,worker.threadId);
  const initial = await read(variables);
  assert.equal(initial.autocommit,"ON");
  assert.equal(initial.max_execution_time,"0");
  assert.ok(!("read_only" in initial || "version" in initial));
  const before = await read(status);
  assert.deepEqual(Object.keys(before),["Questions","Ssl_cipher","Ssl_version"]);
  await worker.query("SET SESSION max_execution_time=150");
  await worker.query("SET SESSION innodb_lock_wait_timeout=8");
  await worker.query("SET SESSION time_zone='+03:00'");
  await worker.query("SET autocommit=0");
  const changed = await read(variables);
  assert.deepEqual(changed,{...initial,max_execution_time:"150",innodb_lock_wait_timeout:"8",time_zone:"+03:00",autocommit:"OFF"});
  const after = await read(status);
  assert.equal(Number(after.Questions)-Number(before.Questions),4);
  await worker.reset();
  const reset = await read(variables);
  assert.equal(reset.autocommit,"ON");
  assert.equal(reset.max_execution_time,"0");
  await admin.query("REVOKE SELECT ON performance_schema.variables_by_thread FROM 'kill_ops'@'localhost'");
  await assert.rejects(monitor.execute(variables,[worker.threadId]),{errno:1142});
  return {initial,changed,reset,cipher:after.Ssl_cipher,version:after.Ssl_version};
}
