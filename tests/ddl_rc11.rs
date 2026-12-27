use mylite::Database;
use serde_json::json;

#[test]
fn reflect_index_order_and_defaults() {
    let mut db = Database::new();
    db.execute("CREATE TABLE t (id INT PRIMARY KEY, v VARCHAR(11) NULL, x VARCHAR(44), k DECIMAL(10,2) UNSIGNED DEFAULT 0, KEY myv(v ASC, x(4) DESC), UNIQUE KEY key_name (x))",&[]).unwrap();
    let ddl = db.execute("SHOW CREATE TABLE t", &[]).unwrap();
    let sql = ddl["rows"][0]["Create Table"].as_str().unwrap();
    assert_eq!(
        sql,
        "CREATE TABLE `t` (
  `id` int NOT NULL,
  `v` varchar(11) DEFAULT NULL,
  `x` varchar(44) DEFAULT NULL,
  `k` decimal(10,2) unsigned DEFAULT '0.00',
  PRIMARY KEY (`id`),
  UNIQUE KEY `key_name` (`x`),
  KEY `myv` (`v`,`x`(4) DESC)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci"
    );
    db.execute("DROP TABLE t", &[]).unwrap();
    db.execute(sql, &[]).unwrap();
    assert!(db
        .execute("INSERT INTO t (id,k) VALUES(1,-1)", &[])
        .is_err());
}

#[test]
fn binary_and_json_generated_values() {
    let mut db = Database::new();
    db.execute("CREATE TABLE t(id BINARY(2), entity JSON, n BIGINT UNSIGNED AS (entity -> '$.x') STORED, v VARCHAR(100) AS (entity->>'$._id'), z BINARY(4) DEFAULT 0, b DECIMAL(6,2) DEFAULT X'20')",&[]).unwrap();
    db.execute(r#"INSERT INTO t(id,entity) VALUES (UNHEX('ff'),'{"x":1,"_id":"a"}'),(UNHEX('aa'),'{"x":2,"_id":"b"}')"#,&[]).unwrap();
    let q = db
        .execute(
            "SELECT HEX(id) AS h,n,v,HEX(z) AS z, b FROM t ORDER BY n",
            &[],
        )
        .unwrap();
    assert_eq!(
        q["rows"],
        json!([{"h":"FF00","n":1,"v":"a","z":"30000000","b":"32.00"},{"h":"AA00","n":2,"v":"b","z":"30000000","b":"32.00"}])
    );
}

#[test]
fn generated_integer_partition() {
    let mut db = Database::new();
    db.execute("CREATE TABLE j (id BIGINT UNSIGNED, i TINYINT UNSIGNED GENERATED ALWAYS AS (MOD(FLOOR(id/100),4)) STORED) PARTITION BY LIST(i) (PARTITION p0 VALUES IN (0,1), PARTITION p1 VALUES IN (2,3))",&[]).unwrap();
    db.execute("INSERT INTO j(id) VALUES(301),(401)", &[])
        .unwrap();
    assert_eq!(
        db.execute("SELECT i FROM j ORDER BY id", &[]).unwrap()["rows"],
        json!([{"i":3},{"i":0}])
    );
}

#[test]
fn prefixed_hex_defaults_allow_an_odd_digit() {
    let mut db = Database::new();
    db.execute("CREATE TABLE b (id INT, x BINARY(2) DEFAULT 0xF)", &[])
        .unwrap();
    db.execute("INSERT INTO b(id) VALUES (1)", &[]).unwrap();
    assert_eq!(
        db.execute("SELECT HEX(x) AS h FROM b", &[]).unwrap()["rows"],
        json!([{"h":"0F00"}])
    );
    assert!(db
        .execute("CREATE TABLE bad (x BINARY(2) DEFAULT X'F')", &[])
        .is_err());
}
