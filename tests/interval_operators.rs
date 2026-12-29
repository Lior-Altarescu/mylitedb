mod support;
use mylite::Database;
use serde_json::json;

#[test]
fn interval_operators_share_date_arithmetic_and_bind_in_sql_order() {
    let mut db = Database::new();
    let result = db
        .execute(
            "SELECT NOW() - INTERVAL 5 SECOND = DATE_SUB(NOW(), INTERVAL 5 SECOND) AS same_time,
            '2024-01-31' + INTERVAL 1 MONTH AS leap,
            INTERVAL ? DAY + ? AS reversed,
            '2024-01-01' - INTERVAL 2 SECOND AS prev_stamp,
            NULL + INTERVAL 1 DAY AS missing",
            &[json!(2), json!("2024-01-01")],
        )
        .unwrap();
    assert_eq!(
        result["rows"],
        json!([{"same_time":1,"leap":"2024-02-29","reversed":"2024-01-03","prev_stamp":"2023-12-31 23:59:58","missing":null}])
    );
}

#[test]
fn lock_monitor_can_compare_transaction_start_with_interval() {
    let mut db = Database::for_version("8.4").unwrap();
    db.configure_server("root", &support::server_password(), 3306, 1);
    db.exec("CREATE TABLE t(id INT PRIMARY KEY); INSERT INTO t VALUES(1); CREATE USER monitor; GRANT PROCESS ON *.* TO monitor", false).unwrap();
    let mut monitor = db.session().unwrap();
    monitor.login("monitor", &[], &[]).unwrap();
    db.exec("BEGIN; SELECT * FROM t FOR UPDATE", false).unwrap();
    let sql = "SELECT *, NOW() AS now FROM information_schema.innodb_trx
        JOIN information_schema.processlist ON id = trx_mysql_thread_id
        WHERE COMMAND = 'Sleep' AND (trx_tables_locked > 0 OR trx_rows_locked > 0)
        AND trx_started <= (NOW() - INTERVAL 5 SECOND) ORDER BY time ASC";
    assert_eq!(monitor.execute(sql, &[]).unwrap()["rows"], json!([]));
    let result = monitor
        .execute(&sql.replace("- INTERVAL 5 SECOND", "+ INTERVAL 1 DAY"), &[])
        .unwrap();
    assert_eq!(
        result["rows"][0]["trx_mysql_thread_id"],
        db.session_identifier()
    );
}

#[test]
fn processlist_hides_other_sessions_without_process_privilege() {
    let mut db = Database::for_version("8.4").unwrap();
    db.configure_server("root", &support::server_password(), 3306, 1);
    db.execute("CREATE USER observer", &[]).unwrap();
    let mut observer = db.session().unwrap();
    observer.login("observer", &[], &[]).unwrap();
    let result = observer
        .execute("SELECT ID FROM information_schema.processlist", &[])
        .unwrap();
    assert_eq!(
        result["rows"],
        json!([{"ID":observer.session_identifier()}])
    );
    assert!(observer
        .execute("SELECT * FROM information_schema.innodb_trx", &[])
        .is_err());
}
