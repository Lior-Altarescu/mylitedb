use mylite::Database;
use serde_json::json;

#[test]
fn show_databases_like_matches_names_and_reports_pattern() {
    let mut db = Database::new();
    db.exec(
        "CREATE DATABASE alpha; CREATE DATABASE Alpha2; CREATE SCHEMA alpha_3",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SHOW DATABASES LIKE 'alpha%'", &[]).unwrap()["rows"],
        json!([{"Database (alpha%)":"alpha"}, {"Database (alpha%)":"alpha_3"}])
    );
    assert_eq!(
        db.execute("SHOW SCHEMAS LIKE 'Alpha_'", &[]).unwrap()["rows"],
        json!([{"Database (Alpha_)":"Alpha2"}])
    );
    assert_eq!(
        db.execute("SHOW DATABASES LIKE 'missing'", &[]).unwrap()["rows"],
        json!([])
    );
    db.execute("CREATE DATABASE alphaX3", &[]).unwrap();
    assert_eq!(
        db.execute(r"SHOW DATABASES LIKE 'alpha\_%'", &[]).unwrap()["rows"],
        json!([{"Database (alpha\\_%)":"alpha_3"}])
    );
}

#[test]
fn schema_statistics_and_sizes() {
    let mut db = Database::new();
    db.exec("CREATE TABLE t(id INT PRIMARY KEY, v VARCHAR(32), KEY xy(v DESC,id ASC) COMMENT 'use this');
             CREATE TABLE compressed(id INT PRIMARY KEY) ROW_FORMAT=COMPRESSED;
             CREATE TABLE parts(id INT PRIMARY KEY) PARTITION BY HASH(id) PARTITIONS 4;
             CREATE VIEW v AS SELECT id FROM t", false).unwrap();
    assert_eq!(db.execute("SELECT TABLE_NAME,DATA_LENGTH FROM information_schema.tables WHERE table_schema='ddl_test' ORDER BY TABLE_NAME",&[]).unwrap()["rows"],
        json!([{"TABLE_NAME":"compressed","DATA_LENGTH":8192},{"TABLE_NAME":"parts","DATA_LENGTH":65536},{"TABLE_NAME":"t","DATA_LENGTH":16384},{"TABLE_NAME":"v","DATA_LENGTH":null}]));
    assert_eq!(
        db.execute(
            "SELECT COUNT(1) n, COUNT(DISTINCT 1) d, COUNT(NULL) z FROM information_schema.tables",
            &[]
        )
        .unwrap()["rows"],
        json!([{"n":4,"d":1,"z":0}])
    );
    assert_eq!(
        db.execute(
            "SELECT COUNT(1) n FROM information_schema.tables WHERE TABLE_NAME='missing'",
            &[]
        )
        .unwrap()["rows"],
        json!([{"n":0}])
    );
    assert_eq!(db.execute("SELECT TABLE_CATALOG,INDEX_SCHEMA,COLUMN_NAME,COLLATION,PACKED,NULLABLE,COMMENT,INDEX_COMMENT,EXPRESSION FROM information_schema.statistics WHERE INDEX_NAME='xy' ORDER BY SEQ_IN_INDEX", &[]).unwrap()["rows"],
        json!([
            {"TABLE_CATALOG":"def","INDEX_SCHEMA":"ddl_test","COLUMN_NAME":"v","COLLATION":"D","PACKED":null,"NULLABLE":"YES","COMMENT":"","INDEX_COMMENT":"use this","EXPRESSION":null},
            {"TABLE_CATALOG":"def","INDEX_SCHEMA":"ddl_test","COLUMN_NAME":"id","COLLATION":"A","PACKED":null,"NULLABLE":"","COMMENT":"","INDEX_COMMENT":"use this","EXPRESSION":null}
        ]));
    let indexes = db.execute("SHOW INDEX FROM t", &[]).unwrap();
    assert_eq!(indexes["rows"][1]["Collation"], "D");
    assert_eq!(indexes["rows"][1]["Index_comment"], "use this");
}

#[test]
fn expression_index_is_reported_without_a_column() {
    let mut db = Database::new();
    db.execute(
        "CREATE TABLE t(id INT PRIMARY KEY, KEY plus_one ((id + 1)))",
        &[],
    )
    .unwrap();
    assert_eq!(db.execute("SELECT INDEX_NAME,COLUMN_NAME,EXPRESSION,NULLABLE FROM information_schema.statistics WHERE EXPRESSION IS NOT NULL", &[]).unwrap()["rows"],
        json!([{"INDEX_NAME":"plus_one","COLUMN_NAME":null,"EXPRESSION":"(`id` + 1)","NULLABLE":""}]));
}
