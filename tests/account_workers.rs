mod support;
use mylite::Database;
use serde_json::json;

#[test]
fn bare_user_with_host_and_no_password() {
    let mut db = Database::for_version("8.4").unwrap();
    db.configure_server("root", &support::server_password(), 3306, 1);
    db.execute(
        "CREATE USER IF NOT EXISTS u1@'10.%', u2@localhost, 'u@3'@'%'",
        &[],
    )
    .unwrap();
    let create = db.execute("SHOW CREATE USER 'u1'@'10.%'", &[]).unwrap();
    assert!(create["rows"][0]["CREATE USER for u1@10.%"]
        .as_str()
        .unwrap()
        .contains("`u1`@`10.%` IDENTIFIED WITH 'caching_sha2_password' REQUIRE NONE"));
    db.execute("SHOW CREATE USER 'u2'@'localhost'", &[])
        .unwrap();
    db.execute("SHOW CREATE USER 'u@3'@'%'", &[]).unwrap();
    db.execute("CREATE USER IF NOT EXISTS u1@'10.%'", &[])
        .unwrap();
    assert_eq!(
        db.execute("SHOW WARNINGS", &[]).unwrap()["rows"][0]["Code"],
        3163
    );
    assert!(db.execute("SHOW CREATE USER 'u1'@'%'", &[]).is_err());
    assert!(db.execute("CREATE USER invalid@", &[]).is_err());
}

#[test]
fn worker_count_aliases_share_global_and_persisted_state() {
    for version in ["8.4", "9.7", "26.7", "26.10"] {
        let mut db = Database::for_version(version).unwrap();
        db.configure_server("root", &support::server_password(), 3306, 1);
        let check = |db: &mut Database, value: i64| {
            assert_eq!(
                db.execute(
                    "SELECT @@replica_parallel_workers r, @@global.slave_parallel_workers s",
                    &[]
                )
                .unwrap()["rows"],
                json!([{"r":value,"s":value}])
            );
        };
        check(&mut db, 4);
        assert_eq!(
            db.execute("SHOW WARNINGS", &[]).unwrap()["rows"][0]["Code"],
            1287
        );
        assert!(db
            .execute("SELECT @@session.replica_parallel_workers", &[])
            .unwrap_err()
            .starts_with("1238 "));
        assert!(db
            .execute("SET SESSION slave_parallel_workers=3", &[])
            .unwrap_err()
            .starts_with("1229 "));
        db.execute("SET GLOBAL replica_parallel_workers=0", &[])
            .unwrap();
        check(&mut db, if version == "8.4" { 0 } else { 1 });
        db.execute("SET GLOBAL replica_parallel_workers=2222", &[])
            .unwrap();
        check(&mut db, 1024);
        db.execute("SET PERSIST slave_parallel_workers=7", &[])
            .unwrap();
        check(&mut db, 7);
        assert_eq!(db.execute("SELECT VARIABLE_NAME, VARIABLE_VALUE FROM performance_schema.persisted_variables ORDER BY VARIABLE_NAME",&[]).unwrap()["rows"], json!([{"VARIABLE_NAME":"replica_parallel_workers","VARIABLE_VALUE":"7"},{"VARIABLE_NAME":"slave_parallel_workers","VARIABLE_VALUE":"7"}]));
        db.execute("SET GLOBAL replica_parallel_workers=DEFAULT", &[])
            .unwrap();
        check(&mut db, 4);
        db.restart_globals();
        check(&mut db, 7);
        db.execute("RESET PERSIST replica_parallel_workers", &[])
            .unwrap();
        db.restart_globals();
        check(&mut db, 4);
    }
}
