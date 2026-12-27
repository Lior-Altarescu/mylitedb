use mylite::Database;
use serde_json::json;

#[test]
fn composite_array_index() {
    let mut db = Database::new();
    db.execute("CREATE TABLE t (tenant_id int NOT NULL,entity JSON,KEY k (tenant_id,(CAST(JSON_EXTRACT(entity,'$.arr[*].x') AS CHAR(5) ARRAY))),KEY y (tenant_id,(tenant_id+1) DESC))",&[]).unwrap();
    let ddl = db.execute("SHOW CREATE TABLE t", &[]).unwrap();
    let sql = ddl["rows"][0]["Create Table"].as_str().unwrap();
    assert!(
        sql.contains(
            "KEY `k` (`tenant_id`,(CAST(JSON_EXTRACT(`entity`, '$.arr[*].x') AS CHAR(5) ARRAY)))"
        ),
        "{sql}"
    );
    db.execute("DROP TABLE t", &[]).unwrap();
    db.execute(sql, &[]).unwrap();
    db.execute(r#"INSERT INTO t VALUES (1,'{"arr":[{"x":"a"},{"x":"b"},{"x":"a"}]}'),(1,'{"arr":[{"x":"c"}]}')"#,&[]).unwrap();
    let rows=db.execute("SELECT COLUMN_NAME, EXPRESSION, NULLABLE, CARDINALITY FROM information_schema.statistics WHERE INDEX_NAME='k' ORDER BY SEQ_IN_INDEX",&[]).unwrap();
    assert_eq!(
        rows["rows"],
        json!([
            {"COLUMN_NAME":"tenant_id","EXPRESSION":null,"NULLABLE":"","CARDINALITY":1},
            {"COLUMN_NAME":null,"EXPRESSION":"CAST(JSON_EXTRACT(`entity`, '$.arr[*].x') AS CHAR(5) ARRAY)","NULLABLE":"YES","CARDINALITY":3}
        ])
    );
    assert!(db
        .execute(
            r#"INSERT INTO t VALUES (2,'{"arr":[{"x":"abcdef"}]}')"#,
            &[]
        )
        .unwrap_err()
        .starts_with("3907"));
    assert!(db
        .execute(r#"INSERT INTO t VALUES (2,'{"arr":[{"x":null}]}')"#, &[])
        .unwrap_err()
        .starts_with("3903"));
    db.execute("UPDATE t SET entity=NULL", &[]).unwrap();
    let indexes = db.execute("SHOW INDEX FROM t", &[]).unwrap();
    assert_eq!(indexes["rows"][1]["Cardinality"], 1);
    assert_eq!(indexes["rows"][3]["Collation"], "D");
    db.execute("DELETE FROM t", &[]).unwrap();
    assert_eq!(
        db.execute("SHOW INDEX FROM t", &[]).unwrap()["rows"][1]["Cardinality"],
        0
    );
}

#[test]
fn array_index_requires_one_valid_cast() {
    let mut db = Database::new();
    for ddl in [
        "CREATE TABLE t(j JSON,KEY k((CAST(j AS UNSIGNED ARRAY)),(CAST(j AS UNSIGNED ARRAY))))",
        "CREATE TABLE t(j JSON,KEY k((CAST(missing AS CHAR(1) ARRAY))))",
        "CREATE TABLE t(j JSON,KEY k((CAST(j AS UNSIGNED ARRAY)) DESC))",
    ] {
        assert!(db.execute(ddl, &[]).is_err(), "{ddl}");
    }
    db.execute(
        "CREATE TABLE t(j JSON,KEY k((CAST(j AS UNSIGNED ARRAY))))",
        &[],
    )
    .unwrap();
    db.execute("INSERT INTO t VALUES ('[1,2,1]'),('[]'),('123')", &[])
        .unwrap();
    assert_eq!(
        db.execute("SHOW INDEX FROM t", &[]).unwrap()["rows"][0]["Cardinality"],
        3
    );
}
