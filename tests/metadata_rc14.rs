mod support;
use mylite::Database;
use serde_json::json;

#[test]
fn columns_report_text_charsets_and_normalized_generation_expressions() {
    let mut db = Database::new();
    db.execute("CREATE TABLE t (id INT PRIMARY KEY, v LONGTEXT, foo VARCHAR(12) CHARACTER SET latin1, j JSON, x VARCHAR(5) AS (j->>'$.x'), a INT AS (MOD(FLOOR(id/100),4)) STORED, b INT AS (id+1), val BINARY(2))", &[]).unwrap();
    let cols = db.execute("SELECT COLUMN_NAME n, CHARACTER_SET_NAME cs, COLLATION_NAME co, GENERATION_EXPRESSION g FROM information_schema.COLUMNS WHERE TABLE_NAME='t' ORDER BY ORDINAL_POSITION", &[]).unwrap();
    assert_eq!(
        cols["rows"],
        json!([
            {"n":"id","cs":null,"co":null,"g":""},
            {"n":"v","cs":"utf8mb4","co":"utf8mb4_0900_ai_ci","g":""},
            {"n":"foo","cs":"latin1","co":"latin1_swedish_ci","g":""},
            {"n":"j","cs":null,"co":null,"g":""},
            {"n":"x","cs":"utf8mb4","co":"utf8mb4_0900_ai_ci","g":r"json_unquote(json_extract(`j`,_utf8mb4\'$.x\'))"},
            {"n":"a","cs":null,"co":null,"g":"(floor((`id` / 100)) % 4)"},
            {"n":"b","cs":null,"co":null,"g":"(`id` + 1)"},
            {"n":"val","cs":null,"co":null,"g":""}
        ])
    );
}

#[test]
fn innodb_trx_reports_distinct_locked_tables() {
    let mut db = Database::for_version("8.4").unwrap();
    db.configure_server("root", &support::server_password(), 3306, 1);
    db.exec("CREATE TABLE a(id INT PRIMARY KEY); CREATE TABLE b(id INT PRIMARY KEY); INSERT INTO a VALUES (1), (2); CREATE USER monitor; GRANT PROCESS ON *.* TO monitor", false).unwrap();
    let mut monitor = db.session().unwrap();
    monitor.login("monitor", &[], &[]).unwrap();
    let query = "SELECT * FROM information_schema.innodb_trx";
    db.exec(
        "SET foreign_key_checks=0; BEGIN; SELECT * FROM a FOR UPDATE; INSERT INTO b VALUES(1),(2)",
        false,
    )
    .unwrap();
    let tx = monitor.execute(query, &[]).unwrap();
    let row = &tx["rows"][0];
    assert_eq!(row.as_object().unwrap().len(), 25);
    assert_eq!(row["trx_tables_locked"], 2);
    assert_eq!(row["trx_mysql_thread_id"], db.session_identifier());
    assert_eq!(row["trx_rows_modified"], 2);
    assert_eq!(row["trx_rows_locked"], 2);
    assert_eq!(row["trx_foreign_key_checks"], 0);
    assert_eq!(row["trx_unique_checks"], 1);
    assert_eq!(row["trx_started"].as_str().unwrap().len(), 19);
    assert!(row["trx_wait_started"].is_null());
    db.execute("ROLLBACK", &[]).unwrap();
    assert_eq!(monitor.execute(query, &[]).unwrap()["rows"], json!([]));
}
