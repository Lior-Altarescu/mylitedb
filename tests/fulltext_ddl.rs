use mylite::Database;
use serde_json::json;

#[test]
fn generated_primary_prefix_and_fulltext_roundtrip() {
    let mut db = Database::new();
    db.execute(
        "CREATE TABLE orders_testC (
        tenant_id INT NOT NULL, entity JSON, info JSON,
        entity_id VARCHAR(100) GENERATED ALWAYS AS (entity->>'$._id') STORED,
        details LONGTEXT, PRIMARY KEY (tenant_id, entity_id(10)),
        FULLTEXT KEY search_idx (entity_id,details))",
        &[],
    )
    .unwrap();
    let result = db.execute("SHOW CREATE TABLE orders_testC", &[]).unwrap();
    let sql = result["rows"][0]["Create Table"].as_str().unwrap();
    assert!(sql.contains("STORED NOT NULL"), "{sql}");
    assert!(
        sql.contains("FULLTEXT KEY `search_idx` (`entity_id`,`details`)"),
        "{sql}"
    );
    db.execute("DROP TABLE orders_testC", &[]).unwrap();
    db.execute(sql, &[]).unwrap();
    db.execute(
        r#"INSERT INTO orders_testC(tenant_id,entity) VALUES (1,'{"_id":"1234567890a"}')"#,
        &[],
    )
    .unwrap();
    assert!(db
        .execute(
            r#"INSERT INTO orders_testC(tenant_id,entity) VALUES (1,'{"_id":"1234567890b"}')"#,
            &[]
        )
        .unwrap_err()
        .starts_with("1062 "));
    let idx = db.execute("SHOW INDEX FROM orders_testC", &[]).unwrap();
    assert_eq!(idx["rows"][1]["Sub_part"], 10);
    assert_eq!(idx["rows"][2]["Index_type"], "FULLTEXT");
    assert!(idx["rows"][2]["Collation"].is_null());
    db.execute(
        "ALTER TABLE orders_testC RENAME INDEX search_idx TO ft",
        &[],
    )
    .unwrap();
    assert_eq!(db.execute("SELECT COLUMN_NAME, COLLATION FROM information_schema.statistics WHERE INDEX_TYPE='FULLTEXT' AND INDEX_NAME='ft' ORDER BY SEQ_IN_INDEX",&[]).unwrap()["rows"],json!([{"COLUMN_NAME":"entity_id","COLLATION":null},{"COLUMN_NAME":"details","COLLATION":null}]));
    db.execute("ALTER TABLE orders_testC DROP INDEX ft", &[])
        .unwrap();
    assert_eq!(
        db.execute("SHOW INDEX FROM orders_testC", &[]).unwrap()["rows"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn fulltext_validates_fields_and_never_serves_equality_lookups() {
    let mut db = Database::new();
    for (sql, code) in [
        ("CREATE TABLE bad (i INT, FULLTEXT KEY ft(i))", "1283"),
        (
            "CREATE TABLE bad (i INT, x VARCHAR(10) AS (i) VIRTUAL, FULLTEXT KEY ft(x))",
            "3106",
        ),
    ] {
        assert!(db.execute(sql, &[]).unwrap_err().starts_with(code));
    }
    db.exec("CREATE TABLE a (v VARCHAR(20)); CREATE TABLE b (v VARCHAR(20), FULLTEXT INDEX ft(v)); INSERT INTO a VALUES ('hello'); INSERT INTO b VALUES ('hello')",false).unwrap();
    assert_eq!(
        db.execute("SELECT a.v FROM a JOIN b ON a.v=b.v", &[])
            .unwrap()["rows"],
        json!([{"v":"hello"}])
    );
}
