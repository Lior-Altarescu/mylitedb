use mylite::Database;
use serde_json::json;

#[test]
fn generated_key_survives_row_format_migration() {
    for format in ["DYNAMIC", "COMPRESSED", "COMPACT", "REDUNDANT", "DEFAULT"] {
        let mut db = Database::for_version("8.4").unwrap();
        db.execute(
            &format!(
                "CREATE TABLE reference_records (
            batch_key VARBINARY(16) NOT NULL,
            serial_code VARCHAR(36) CHARACTER SET latin1 COLLATE latin1_general_cs
              GENERATED ALWAYS AS (JSON_UNQUOTE(JSON_EXTRACT(payload, '$.serial'))) STORED NOT NULL,
            payload JSON NOT NULL,
            PRIMARY KEY(batch_key, serial_code)
        ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin ROW_FORMAT={format}"
            ),
            &[],
        )
        .unwrap();
        db.execute(
            r#"INSERT INTO reference_records(batch_key,payload)
          VALUES (X'03','{"serial":"r1"}'),(X'03','{"serial":"r2"}')"#,
            &[],
        )
        .unwrap();
        db.execute("ALTER TABLE reference_records DROP PRIMARY KEY, DROP COLUMN batch_key, ADD PRIMARY KEY(serial_code)", &[]).unwrap();
        let ddl = db
            .execute("SHOW CREATE TABLE reference_records", &[])
            .unwrap();
        let sql = ddl["rows"][0]["Create Table"].as_str().unwrap();
        assert!(sql.contains(&format!("ROW_FORMAT={format}")));
        assert!(!sql.contains("batch_key"));
        assert_eq!(
            db.execute(
                "SELECT serial_code FROM reference_records ORDER BY serial_code",
                &[]
            )
            .unwrap()["rows"],
            json!([{"serial_code":"r1"},{"serial_code":"r2"}])
        );
        assert!(db
            .execute(
                r#"INSERT INTO reference_records(payload) VALUES ('{"serial":"r1"}')"#,
                &[]
            )
            .unwrap_err()
            .starts_with("1062 "));
    }
}
