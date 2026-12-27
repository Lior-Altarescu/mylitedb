use mylite::Database;
use serde_json::json;

#[test]
fn size_lookup_uses_secondary_index_pages() {
    let mut db = Database::new();
    db.exec(
        "CREATE DATABASE reference_db; USE reference_db;
        CREATE TABLE reference_table (id INT PRIMARY KEY, value_col INT);
        INSERT INTO reference_table VALUES (1,2);
        CREATE VIEW reference_view AS SELECT * FROM reference_table",
        false,
    )
    .unwrap();
    let lookup = "SELECT TABLE_ROWS, INDEX_LENGTH, ROUND(((DATA_LENGTH + INDEX_LENGTH)/1024/1024)) AS sizeInMB
        FROM information_schema.TABLES WHERE table_schema=? AND table_name=?";
    let args = [json!("reference_db"), json!("reference_table")];
    let before = db.execute(lookup, &args).unwrap();
    assert_eq!(before["rows"][0]["INDEX_LENGTH"], 0);
    db.execute(
        "ALTER TABLE reference_table ADD INDEX reference_index(value_col)",
        &[],
    )
    .unwrap();
    let after = db.execute(lookup, &args).unwrap();
    assert_eq!(after["rows"][0]["TABLE_ROWS"], 1);
    assert_eq!(after["rows"][0]["INDEX_LENGTH"], 16384);
    assert_eq!(after["rows"][0]["sizeInMB"],json!("0"));
    let view = db
        .execute(lookup, &[json!("reference_db"), json!("reference_view")])
        .unwrap();
    assert_eq!(
        view["rows"],
        json!([{"TABLE_ROWS":null,"INDEX_LENGTH":null,"sizeInMB":null}])
    );
}

#[test]
fn empty_procedure_and_numeric_varchar() {
    let mut db = Database::new();
    db.execute("CREATE PROCEDURE reference_procedure() BEGIN END", &[])
        .unwrap();
    db.execute("CALL reference_procedure()", &[]).unwrap();
    db.execute("CREATE TABLE reference_table(id VARCHAR(36))", &[])
        .unwrap();
    db.execute(
        "INSERT INTO reference_table VALUES (1),(?),(-3)",
        &[json!(2)],
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT id FROM reference_table ORDER BY id", &[])
            .unwrap()["rows"],
        json!([{"id":"-3"},{"id":"1"},{"id":"2"}])
    );
}
