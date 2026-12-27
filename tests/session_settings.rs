use mylite::Database;
use serde_json::json;

#[test]
fn migration_settings_validate_before_applying() {
    let mut db = Database::new();
    db.execute("SET default_storage_engine = 'InnoDB'", &[])
        .unwrap();
    assert_eq!(
        db.execute("SELECT @@default_storage_engine", &[]).unwrap()["rows"][0]
            ["@@default_storage_engine"],
        "InnoDB"
    );
    db.execute("SET foreign_key_checks = 0, sql_mode = ''", &[])
        .unwrap();
    let state = "SELECT @@foreign_key_checks AS f, @@sql_mode AS m, @@default_storage_engine AS e";
    let expected = json!([{"f":0, "m":"", "e":"InnoDB"}]);
    assert_eq!(db.execute(state, &[]).unwrap()["rows"], expected);
    for (sql, code) in [
        ("SET foreign_key_checks=1, missing_setting=0", "1193"),
        ("SET foreign_key_checks=1, sql_mode='BOGUS'", "1231"),
        (
            "SET sql_mode='STRICT_ALL_TABLES', default_storage_engine='bogus'",
            "1286",
        ),
        (
            "SET default_storage_engine=MEMORY, foreign_key_checks=2",
            "1231",
        ),
    ] {
        let err = db.execute(sql, &[]).unwrap_err();
        assert!(err.starts_with(code), "{err}");
        assert_eq!(db.execute(state, &[]).unwrap()["rows"], expected);
    }
}

#[test]
fn session_engine_is_used_only_when_ddl_omits_engine() {
    let mut db = Database::new();
    let original = db.execute("SELECT @@sql_mode AS m", &[]).unwrap()["rows"][0]["m"].clone();
    db.execute("SET @old_mode=@@sql_mode, SESSION default_storage_engine='memory', @@local.sql_mode='STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'", &[]).unwrap();
    db.execute("CREATE TABLE a(id INT)", &[]).unwrap();
    db.execute("CREATE TABLE b(id INT) ENGINE=InnoDB", &[])
        .unwrap();
    let rows = db.execute("SELECT TABLE_NAME AS n, ENGINE AS e FROM information_schema.tables WHERE TABLE_NAME IN ('a','b') ORDER BY TABLE_NAME", &[]).unwrap();
    assert_eq!(
        rows["rows"],
        json!([{"n":"a","e":"MEMORY"},{"n":"b","e":"InnoDB"}])
    );
    db.execute(
        "SET sql_mode=@old_mode, default_storage_engine=DEFAULT",
        &[],
    )
    .unwrap();
    let restored = db
        .execute(
            "SELECT @@sql_mode AS m, @@session.default_storage_engine AS e",
            &[],
        )
        .unwrap();
    assert_eq!(restored["rows"], json!([{"m":original,"e":"InnoDB"}]));
    db.execute("SET default_storage_engine=MyISAM", &[])
        .unwrap();
    db.reset_connection();
    assert_eq!(
        db.execute("SELECT @@default_storage_engine AS e", &[])
            .unwrap()["rows"][0]["e"],
        "InnoDB"
    );
}
