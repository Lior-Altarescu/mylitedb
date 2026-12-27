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
