use mylite::Database;
use serde_json::{json, Value};

#[test]
fn explain_counts_and_conditions_without_committing() {
    let mut db = Database::new();
    db.exec("CREATE TABLE t(id INT PRIMARY KEY); INSERT INTO t VALUES(1); BEGIN; INSERT INTO t VALUES(2)", false).unwrap();
    let result = db
        .execute("EXPLAIN FORMAT=JSON SELECT COUNT(*) FROM t", &[])
        .unwrap();
    let plan: Value = serde_json::from_str(result["rows"][0]["EXPLAIN"].as_str().unwrap()).unwrap();
    let block = &plan["query_block"];
    assert_eq!(block["select_id"], 1);
    assert_eq!(block["table"]["table_name"], "t");
    assert_eq!(block["table"]["rows_examined_per_scan"], 2);
    assert!(block["cost_info"]["query_cost"]
        .as_str()
        .unwrap()
        .parse::<f64>()
        .is_ok());
    db.execute("ROLLBACK", &[]).unwrap();
    assert_eq!(
        db.execute("SELECT COUNT(*) n FROM t", &[]).unwrap()["rows"],
        json!([{"n":1}])
    );
    let result = db
        .execute(
            "explain format = json select count(1) from t a where a.id > ?",
            &[json!(0)],
        )
        .unwrap();
    let plan: Value = serde_json::from_str(result["rows"][0]["EXPLAIN"].as_str().unwrap()).unwrap();
    assert_eq!(plan["query_block"]["table"]["table_name"], "a");
    assert_eq!(plan["query_block"]["table"]["rows_examined_per_scan"], 1);
    assert!(db
        .execute("EXPLAIN FORMAT=JSON SELECT missing FROM t", &[])
        .is_err());
    assert!(db
        .execute("EXPLAIN FORMAT=JSON SELECT 1 FROM missing", &[])
        .is_err());
}

#[test]
fn explain_ordering_binds_columns_aliases_and_positions() {
    let mut db = Database::new();
    db.execute("CREATE TABLE e(id INT PRIMARY KEY, value INT)", &[])
        .unwrap();
    for sql in [
        "EXPLAIN FORMAT=JSON SELECT * FROM e ORDER BY id",
        "EXPLAIN FORMAT=JSON SELECT value v FROM e ORDER BY v DESC, id ASC",
        "EXPLAIN FORMAT=JSON SELECT * FROM e ORDER BY 2",
    ] {
        let result = db.execute(sql, &[]).unwrap();
        let plan: Value =
            serde_json::from_str(result["rows"][0]["EXPLAIN"].as_str().unwrap()).unwrap();
        let sort = &plan["query_block"]["ordering_operation"];
        assert_eq!(sort["table"]["table_name"], "e");
        assert_eq!(sort["using_filesort"], true);
    }
    for sql in [
        "EXPLAIN FORMAT=JSON SELECT * FROM e ORDER BY 3",
        "EXPLAIN FORMAT=JSON SELECT * FROM e ORDER BY missing",
    ] {
        assert!(db.execute(sql, &[]).is_err());
    }
}
