use mylite::Database;
use serde_json::json;

#[test]
fn partition_expressions_match_mysql_catalog() {
    let mut db = Database::new();
    for ddl in [
        "CREATE TABLE plain (id INT)",
        "CREATE TABLE inferred (id INT PRIMARY KEY) PARTITION BY LINEAR KEY () PARTITIONS 1",
        "CREATE TABLE labels (zone CHAR(1), tenant INT) PARTITION BY LIST COLUMNS (zone,tenant)
         (PARTITION p VALUES IN (('a',1),('b',2)))",
        "CREATE TABLE dates (created DATE) PARTITION BY RANGE (YEAR(created))
         (PARTITION p VALUES LESS THAN (2026))",
    ] {
        db.execute(ddl, &[]).unwrap();
    }
    let rows = db.execute(
        "SELECT TABLE_NAME AS t, PARTITION_EXPRESSION AS expr, SUBPARTITION_EXPRESSION AS subexpr,
         PARTITION_DESCRIPTION AS descr FROM information_schema.PARTITIONS
         WHERE TABLE_SCHEMA=DATABASE() ORDER BY TABLE_NAME", &[]
    ).unwrap();
    assert_eq!(
        rows["rows"],
        json!([
            {"t":"dates","expr":"year(`created`)","subexpr":null,"descr":"2026"},
            {"t":"inferred","expr":null,"subexpr":null,"descr":null},
            {"t":"labels","expr":"`zone`,`tenant`","subexpr":null,"descr":"('a',1),('b',2)"},
            {"t":"plain","expr":null,"subexpr":null,"descr":null}
        ])
    );
}

#[test]
fn partition_diff_query_includes_subpartition_key() {
    let mut db = Database::new();
    db.execute(
        "CREATE TABLE sales (id INT, region INT) PARTITION BY RANGE (id)
         SUBPARTITION BY HASH (region) SUBPARTITIONS 1
         (PARTITION high VALUES LESS THAN MAXVALUE (SUBPARTITION high0))",
        &[],
    )
    .unwrap();
    let schema = db.execute("SELECT DATABASE() AS db", &[]).unwrap()["rows"][0]["db"].clone();
    let rows = db
        .execute(
            "SELECT PARTITION_NAME, SUBPARTITION_NAME, PARTITION_ORDINAL_POSITION,
         SUBPARTITION_ORDINAL_POSITION, PARTITION_METHOD, SUBPARTITION_METHOD,
         PARTITION_EXPRESSION, SUBPARTITION_EXPRESSION, PARTITION_DESCRIPTION
         FROM INFORMATION_SCHEMA.PARTITIONS WHERE TABLE_SCHEMA=?
         AND TABLE_NAME=? AND PARTITION_NAME IS NOT NULL",
            &[schema, json!("sales")],
        )
        .unwrap();
    assert_eq!(
        rows["rows"],
        json!([{
            "PARTITION_NAME":"high", "SUBPARTITION_NAME":"high0", "PARTITION_ORDINAL_POSITION":1,
            "SUBPARTITION_ORDINAL_POSITION":1, "PARTITION_METHOD":"RANGE", "SUBPARTITION_METHOD":"HASH",
            "PARTITION_EXPRESSION":"`id`", "SUBPARTITION_EXPRESSION":"`region`", "PARTITION_DESCRIPTION":"MAXVALUE"
        }])
    );
}
