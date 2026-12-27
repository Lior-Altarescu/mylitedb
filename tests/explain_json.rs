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

#[test]
fn plain_explain_estimates_visible_key_access() {
    let mut db = Database::new();
    db.execute("CREATE TABLE reference_table(id INT PRIMARY KEY, category INT, n INT, INDEX reference_key(category, n))", &[]).unwrap();
    for (predicate, access, key) in [
        ("id = ?", "const", json!("PRIMARY")),
        ("category = ?", "ref", json!("reference_key")),
        ("id > ?", "range", json!("PRIMARY")),
        (
            "category = 2 AND n BETWEEN 1 AND ?",
            "range",
            json!("reference_key"),
        ),
        ("n = ?", "ALL", Value::Null),
    ] {
        let sql = format!("EXPLAIN SELECT * FROM reference_table WHERE {predicate}");
        let result = db.execute(&sql, &[json!(3)]).unwrap();
        let row = &result["rows"][0];
        assert_eq!(row["type"], access);
        assert_eq!(row["key"], key);
        assert_eq!(row["table"], "reference_table");
    }
    let result = db.execute("EXPLAIN SELECT 1", &[]).unwrap();
    assert_eq!(result["rows"][0]["Extra"], "No tables used");
}

#[test]
fn explain_grouping_binds_having_and_wraps_ordering() {
    let mut db = Database::new();
    db.execute("CREATE TABLE reference_table(id INT, category INT)", &[])
        .unwrap();
    for having in ["COUNT(*) > ?", "total > ?"] {
        let sql = format!("EXPLAIN FORMAT=JSON SELECT category, COUNT(*) AS total FROM reference_table WHERE id > ? GROUP BY 1 HAVING {having} ORDER BY total");
        let result = db.execute(&sql, &[json!(0), json!(1)]).unwrap();
        let plan: Value =
            serde_json::from_str(result["rows"][0]["EXPLAIN"].as_str().unwrap()).unwrap();
        let block = &plan["query_block"];
        assert!(block["having_condition"].is_string());
        assert_eq!(
            block["ordering_operation"]["grouping_operation"]["table"]["table_name"],
            "reference_table"
        );
    }
    for clause in ["GROUP BY missing", "GROUP BY category HAVING missing > 1"] {
        let sql = format!("EXPLAIN FORMAT=JSON SELECT category FROM reference_table {clause}");
        assert!(db.execute(&sql, &[]).is_err());
    }
}
