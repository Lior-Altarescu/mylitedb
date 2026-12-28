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

#[test]
fn show_create_quoting_is_local_and_resets() {
    let mut db = Database::new();
    db.execute("CREATE DATABASE fixtures", &[]).unwrap();
    db.execute("CREATE TABLE widgets(id INT PRIMARY KEY, `odd-name` VARCHAR(12) DEFAULT '`literal`', `select` INT, KEY idx(id))", &[]).unwrap();
    let ddl = |db: &mut Database| {
        db.execute("SHOW CREATE TABLE widgets", &[]).unwrap()["rows"][0]["Create Table"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let quoted = ddl(&mut db);
    assert!(quoted.contains("`widgets`") && quoted.contains("`id`"));
    db.execute(
        "SET SESSION sql_quote_show_create=OFF, foreign_key_checks=0",
        &[],
    )
    .unwrap();
    let bare = ddl(&mut db);
    assert!(bare.starts_with("CREATE TABLE widgets "), "{bare}");
    assert!(
        bare.contains("id int") && bare.contains("KEY idx (id)"),
        "{bare}"
    );
    assert!(
        bare.contains("`odd-name`") && bare.contains("`select`") && bare.contains("'`literal`'")
    );
    let schema = db.execute("SHOW CREATE DATABASE fixtures", &[]).unwrap();
    assert!(schema["rows"][0]["Create Database"]
        .as_str()
        .unwrap()
        .starts_with("CREATE DATABASE fixtures "));
    assert!(db
        .execute("SET sql_quote_show_create=1, foreign_key_checks=3", &[])
        .is_err());
    assert_eq!(ddl(&mut db), bare);
    db.execute("SET @@session.sql_quote_show_create=DEFAULT", &[])
        .unwrap();
    assert_eq!(ddl(&mut db), quoted);
    db.execute("SET sql_quote_show_create=0", &[]).unwrap();
    db.reset_connection();
    assert_eq!(ddl(&mut db), quoted);
}
