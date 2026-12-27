use mylite::Database;
use serde_json::json;

#[test]
fn schema_qualified_discovery_and_show_create_round_trip() {
    let mut db = Database::new();
    db.exec(
        "CREATE DATABASE reference_db;
         CREATE TABLE reference_db.reference_table (id INTEGER NOT NULL AUTO_INCREMENT,
           label VARCHAR(80) DEFAULT 'a, b', price NUMERIC(9,2), PRIMARY KEY(id))",
        false,
    )
    .unwrap();
    let listing = db
        .execute("SHOW FULL TABLES FROM `reference_db`", &[])
        .unwrap();
    assert_eq!(
        listing["rows"],
        json!([{"Tables_in_reference_db":"reference_table","Table_type":"BASE TABLE"}])
    );
    let filtered = db
        .execute(
            "SHOW FULL TABLES FROM reference_db LIKE 'reference_t_ble'",
            &[],
        )
        .unwrap();
    assert_eq!(
        filtered["rows"],
        json!([{"Tables_in_reference_db (reference_t_ble)":"reference_table","Table_type":"BASE TABLE"}])
    );
    assert_eq!(
        db.execute("SHOW TABLES IN reference_db LIKE 'other%'", &[])
            .unwrap()["rows"],
        json!([])
    );
    assert!(db.execute("SHOW TABLES IN missing_db", &[]).is_err());
    let ddl = db
        .execute("SHOW CREATE TABLE reference_db.reference_table", &[])
        .unwrap();
    assert_eq!(ddl["columns"], json!(["Table", "Create Table"]));
    let sql = ddl["rows"][0]["Create Table"].as_str().unwrap();
    assert!(sql.contains("\n  `price` decimal(9,2)"));
    assert!(sql.contains("\n  PRIMARY KEY (`id`)"));
    db.execute("DROP TABLE reference_db.reference_table", &[])
        .unwrap();
    assert!(sql.starts_with("CREATE TABLE `reference_table`"));
    db.execute("USE reference_db", &[]).unwrap();
    db.execute(sql, &[]).unwrap();
    db.execute(
        "INSERT INTO reference_db.reference_table(price) VALUES (2.30)",
        &[],
    )
    .unwrap();
    let reference_table = db
        .execute("SELECT label FROM reference_db.reference_table", &[])
        .unwrap();
    assert_eq!(reference_table["rows"], json!([{"label":"a, b"}]));
}

#[test]
fn reflected_comments_and_fractional_seconds_track_alter() {
    let mut db = Database::new();
    db.execute(
        "CREATE TABLE times(id INT COMMENT 'owner''s ID', stamp DATETIME(3))",
        &[],
    )
    .unwrap();
    let query = "SELECT COLUMN_COMMENT,DATETIME_PRECISION FROM information_schema.COLUMNS WHERE TABLE_NAME='times' ORDER BY ORDINAL_POSITION";
    assert_eq!(
        db.execute(query, &[]).unwrap()["rows"],
        json!([
            {"COLUMN_COMMENT":"owner's ID","DATETIME_PRECISION":null},
            {"COLUMN_COMMENT":"","DATETIME_PRECISION":3}
        ])
    );
    db.execute(
        "ALTER TABLE times MODIFY COLUMN stamp DATETIME(4) COMMENT 'observed'",
        &[],
    )
    .unwrap();
    assert_eq!(
        db.execute(query, &[]).unwrap()["rows"][1],
        json!({"COLUMN_COMMENT":"observed","DATETIME_PRECISION":4})
    );
    let ddl = db.execute("SHOW FULL COLUMNS FROM times", &[]).unwrap();
    assert_eq!(ddl["rows"][1]["Comment"], "observed");
}

#[test]
fn jdbc_result_charset_is_scoped_to_one_session() {
    let mut db = Database::new();
    let mut peer = db.session().unwrap();
    let query = "SELECT @@character_set_results AS cs";
    peer.execute("SET character_set_results = NULL", &[])
        .unwrap();
    assert_eq!(
        peer.execute(query, &[]).unwrap()["rows"],
        json!([{"cs":null}])
    );
    assert_eq!(db.execute(query, &[]).unwrap()["rows"][0]["cs"], "utf8mb4");
    peer.execute("SET NAMES utf8mb4", &[]).unwrap();
    assert_eq!(
        peer.execute(query, &[]).unwrap()["rows"][0]["cs"],
        "utf8mb4"
    );
    peer.execute("SET @@session.character_set_results = NULL", &[])
        .unwrap();
    peer.reset();
    assert_eq!(
        peer.execute(query, &[]).unwrap()["rows"][0]["cs"],
        "utf8mb4"
    );
}

#[test]
fn compound_index_cardinality_counts_distinct_prefixes() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE groups_idx(team INT, member INT, KEY by_team(team, member));
         INSERT INTO groups_idx VALUES(1,1),(1,2),(1,2),(2,1)",
        false,
    )
    .unwrap();
    let stats = db
        .execute(
            "SELECT COLLATION, CARDINALITY FROM information_schema.STATISTICS
         WHERE TABLE_NAME='groups_idx' ORDER BY SEQ_IN_INDEX",
            &[],
        )
        .unwrap();
    assert_eq!(
        stats["rows"],
        json!([
            {"COLLATION":"A","CARDINALITY":2},
            {"COLLATION":"A","CARDINALITY":3}
        ])
    );
    let show = db.execute("SHOW INDEX FROM groups_idx", &[]).unwrap();
    assert_eq!(show["rows"][0]["Cardinality"], 2);
    assert_eq!(show["rows"][1]["Cardinality"], 3);
}

#[test]
fn wildcard_view_definition_quotes_visible_columns() {
    let mut db = Database::new();
    db.exec(
        "CREATE DATABASE reference_db;
         CREATE TABLE reference_db.reference_table (id INT, label VARCHAR(10), skip_id INT INVISIBLE);
         CREATE VIEW reference_db.reference_view AS SELECT * FROM reference_db.reference_table",
        false,
    )
    .unwrap();
    let rows = db.execute(
        "SELECT VIEW_DEFINITION FROM information_schema.VIEWS WHERE TABLE_SCHEMA = 'reference_db'",
        &[],
    ).unwrap();
    assert_eq!(
        rows["rows"][0]["VIEW_DEFINITION"],
        "select `reference_db`.`reference_table`.`id` AS `id`,`reference_db`.`reference_table`.`label` AS `label` from `reference_db`.`reference_table`"
    );
}

#[test]
fn alter_table_reports_duplicate_and_missing_column_codes() {
    let mut db = Database::new();
    db.execute("CREATE TABLE reference_table (id INT)", &[])
        .unwrap();
    for (change, expected) in [
        ("ADD COLUMN ID INT", "1060 42S21 Duplicate column name 'ID'"),
        (
            "DROP COLUMN absent",
            "1091 42000 Can't DROP 'absent'; check that column/key exists",
        ),
    ] {
        let sql = format!("ALTER TABLE reference_table {change}");
        assert_eq!(db.execute(&sql, &[]).unwrap_err(), expected);
    }
}
