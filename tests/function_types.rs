use mylite::Database;
use serde_json::json;

#[test]
fn scalar_functions_accept_mysql_declarations() {
    let mut db = Database::new();
    db.exec("CREATE FUNCTION is_odd(i INT(11) UNSIGNED) RETURNS BOOLEAN DETERMINISTIC RETURN i % 2 = 1;
             CREATE DEFINER=CURRENT_USER() FUNCTION short_name(x VARCHAR(10) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin) RETURNS CHAR(10) CHARSET utf8mb4 DETERMINISTIC SQL SECURITY INVOKER RETURN IF(x IS NULL,'NA',x);
             CREATE FUNCTION pack_value(x CHAR(36)) RETURNS BINARY(4) DETERMINISTIC RETURN UNHEX(REPLACE(x,'-',''));
             CREATE FUNCTION bytes_as_hex(x VARBINARY(8)) RETURNS VARCHAR(16) CHARSET ascii RETURN HEX(x)", false).unwrap();
    assert_eq!(db.execute("SELECT is_odd(3) odd_val, short_name('abc ') val, short_name(NULL) fallback, pack_value('00-FF') packed_value, bytes_as_hex(UNHEX('AAFF')) bin_value",&[]).unwrap()["rows"],
        json!([{"odd_val":1,"val":"abc","fallback":"NA","packed_value":[0,255,0,0],"bin_value":"AAFF"}]));
}

#[test]
fn invalid_return_declarations_rejected() {
    let mut db = Database::new();
    for ty in [
        "VARBINARY",
        "BINARY(256)",
        "CHAR(256)",
        "VARCHAR(10) CHARSET nope",
        "INT(300)",
        "VARCHAR(20) CHARACTER SET latin1 COLLATE utf8mb4_bin",
    ] {
        assert!(
            db.execute(&format!("CREATE FUNCTION f() RETURNS {ty} RETURN 1"), &[])
                .is_err(),
            "{ty}"
        );
    }
    db.execute("CREATE FUNCTION f() RETURNS INT RETURN 1", &[])
        .unwrap();
}
