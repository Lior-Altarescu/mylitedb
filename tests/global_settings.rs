mod support;
use mylite::Database;
use serde_json::json;

#[test]
fn metadata_timeout_is_session_scoped_and_independent_from_row_locks() {
    let mut root = Database::for_version("8.4").unwrap();
    root.configure_server("root", &support::server_password(), 3306, 1);
    let mut old = root.session().unwrap();
    root.execute("SET GLOBAL lock_wait_timeout=12", &[])
        .unwrap();
    let mut client = root.session().unwrap();
    assert_eq!(old.metadata_lock_wait_seconds(), 31536000);
    assert_eq!(client.metadata_lock_wait_seconds(), 12);
    old.exec(
        "USE `ddl_test`; SET lock_wait_timeout=7; SET SESSION innodb_lock_wait_timeout=3",
        false,
    )
    .unwrap();
    assert_eq!(old.metadata_lock_wait_seconds(), 7);
    assert_eq!(old.lock_wait_seconds(), 3);
    client
        .execute("SET @@session.lock_wait_timeout=0", &[])
        .unwrap();
    assert_eq!(client.metadata_lock_wait_seconds(), 1);
    client
        .execute("SET SESSION lock_wait_timeout=DEFAULT", &[])
        .unwrap();
    assert_eq!(client.metadata_lock_wait_seconds(), 12);
    assert_eq!(
        old.execute(
            "SELECT @@lock_wait_timeout l, @@global.lock_wait_timeout g",
            &[]
        )
        .unwrap()["rows"],
        json!([{"l":7,"g":12}])
    );
    old.reset();
    assert_eq!(old.metadata_lock_wait_seconds(), 12);
}

#[test]
fn global_defaults_and_persisted_charset_and_flush_settings() {
    let mut db = Database::for_version("8.4").unwrap();
    db.configure_server("root", &support::server_password(), 3306, 1);
    db.exec("SET GLOBAL sync_binlog=10; SET GLOBAL innodb_flush_log_at_trx_commit=2; SET GLOBAL binlog_expire_logs_seconds=60; SET GLOBAL max_connections=199; SET GLOBAL innodb_max_dirty_pages_pct=30", false).unwrap();
    let read="SELECT @@global.sync_binlog AS s, @@global.innodb_flush_log_at_trx_commit AS f, @@global.binlog_expire_logs_seconds AS b, @@global.max_connections AS m, @@global.innodb_max_dirty_pages_pct AS d";
    assert_eq!(
        db.execute(read, &[]).unwrap()["rows"],
        json!([{"s":10,"f":2,"b":60,"m":199,"d":30.0}])
    );
    for var in [
        "sync_binlog",
        "innodb_flush_log_at_trx_commit",
        "binlog_expire_logs_seconds",
        "max_connections",
        "innodb_max_dirty_pages_pct",
    ] {
        db.execute(&format!("SET GLOBAL {var}=DEFAULT"), &[])
            .unwrap();
    }
    assert_eq!(
        db.execute(read, &[]).unwrap()["rows"],
        json!([{"s":1,"f":1,"b":2592000,"m":151,"d":90.0}])
    );
    db.exec(
        "SET PERSIST innodb_max_dirty_pages_pct=55.25; SET PERSIST character_set_server='latin1'",
        false,
    )
    .unwrap();
    let settings="SELECT @@global.character_set_server AS g, @@global.collation_server AS c, @@session.character_set_server AS s, @@global.innodb_max_dirty_pages_pct AS d";
    assert_eq!(
        db.execute(settings, &[]).unwrap()["rows"],
        json!([{"g":"latin1","c":"latin1_swedish_ci","s":"utf8mb4","d":55.25}])
    );
    assert_eq!(db.execute("SELECT VARIABLE_NAME AS k, VARIABLE_VALUE AS v FROM performance_schema.persisted_variables ORDER BY VARIABLE_NAME",&[]).unwrap()["rows"],json!([{"k":"character_set_server","v":"latin1"},{"k":"innodb_max_dirty_pages_pct","v":"55.250000"}]));
    assert!(db
        .execute("SET PERSIST character_set_server=invalid_charset", &[])
        .unwrap_err()
        .starts_with("1115"));
    assert!(db
        .execute("SET PERSIST innodb_max_dirty_pages_pct='80'", &[])
        .unwrap_err()
        .starts_with("1232"));
    assert!(db
        .execute("SET PERSIST not_a_valid_setting=1", &[])
        .unwrap_err()
        .starts_with("1193"));
    db.exec("SET PERSIST_ONLY innodb_max_dirty_pages_pct=10; SET PERSIST_ONLY character_set_server=ascii", false).unwrap();
    let mut fresh = db.session().unwrap();
    assert_eq!(
        fresh.execute(settings, &[]).unwrap()["rows"],
        json!([{"g":"latin1","c":"latin1_swedish_ci","s":"latin1","d":55.25}])
    );
    fresh.execute("CREATE DATABASE inherited", &[]).unwrap();
    assert!(fresh
        .execute("SHOW CREATE DATABASE inherited", &[])
        .unwrap()["rows"][0]["Create Database"]
        .as_str()
        .unwrap()
        .contains("latin1_swedish_ci"));
    db.restart_globals();
    assert_eq!(
        db.execute(settings, &[]).unwrap()["rows"],
        json!([{"g":"ascii","c":"ascii_general_ci","s":"ascii","d":10.0}])
    );
}
