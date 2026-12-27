use mylite::Database;
use serde_json::json;

#[test]
fn generated_key_survives_row_format_migration() {
    for format in ["DYNAMIC", "COMPRESSED", "COMPACT", "REDUNDANT", "DEFAULT"] {
        for populated in [false, true] {
            migrate(format, populated);
        }
    }
}

fn migrate(format: &str, populated: bool) {
    let mut db = Database::for_version("8.4").unwrap();
    db.execute(
        &format!(
            "CREATE TABLE `q7-v3` (
        `a9-k4` VARBINARY(16) NOT NULL,
        `m2-x8` VARCHAR(36) CHARACTER SET latin1 COLLATE latin1_general_cs
          GENERATED ALWAYS AS (JSON_UNQUOTE(JSON_EXTRACT(`d6-p5`, '$.z42'))) STORED NOT NULL,
        `d6-p5` JSON NOT NULL,
        PRIMARY KEY(`a9-k4`, `m2-x8`)
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin ROW_FORMAT={format}"
        ),
        &[],
    )
    .unwrap();
    if populated {
        db.execute(
            r#"INSERT INTO `q7-v3`(`a9-k4`,`d6-p5`)
          VALUES (X'03','{"z42":"r1"}'),(X'03','{"z42":"r2"}')"#,
            &[],
        )
        .unwrap();
    }
    db.execute(
        "ALTER TABLE `q7-v3` DROP PRIMARY KEY, DROP COLUMN `a9-k4`, ADD PRIMARY KEY(`m2-x8`)",
        &[],
    )
    .unwrap();
    let ddl = db.execute("SHOW CREATE TABLE `q7-v3`", &[]).unwrap();
    let sql = ddl["rows"][0]["Create Table"].as_str().unwrap();
    assert!(sql.contains(&format!("ROW_FORMAT={format}")));
    assert!(!sql.contains("a9-k4"));
    let fields = db
        .execute(
            "SELECT COLUMN_NAME,COLUMN_KEY FROM information_schema.COLUMNS
        WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='q7-v3' ORDER BY ORDINAL_POSITION",
            &[],
        )
        .unwrap();
    assert_eq!(
        fields["rows"],
        json!([{"COLUMN_NAME":"m2-x8","COLUMN_KEY":"PRI"},{"COLUMN_NAME":"d6-p5","COLUMN_KEY":""}])
    );
    let rows = db
        .execute("SELECT `m2-x8` FROM `q7-v3` ORDER BY `m2-x8`", &[])
        .unwrap();
    assert_eq!(
        rows["rows"],
        if populated {
            json!([{"m2-x8":"r1"},{"m2-x8":"r2"}])
        } else {
            json!([])
        }
    );
    let insert = r#"INSERT INTO `q7-v3`(`d6-p5`) VALUES ('{"z42":"r3"}')"#;
    db.execute(insert, &[]).unwrap();
    assert_eq!(
        db.execute("SELECT `m2-x8` FROM `q7-v3` WHERE `m2-x8`='r3'", &[])
            .unwrap()["rows"],
        json!([{"m2-x8":"r3"}])
    );
    assert!(db.execute(insert, &[]).unwrap_err().starts_with("1062 "));
}
