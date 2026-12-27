use mylite::Database;
use serde_json::json;

#[test]
fn text_prefix_index_discovery_and_replay() {
    let mut db = Database::new();
    db.execute("CREATE TABLE t(d LONGTEXT, INDEX i (d(50)))", &[])
        .unwrap();
    assert_eq!(
        db.execute("SHOW INDEX FROM t", &[]).unwrap()["rows"][0]["Sub_part"],
        50
    );
    db.execute("ALTER TABLE t ADD COLUMN a TINYTEXT, ADD COLUMN b TEXT, ADD COLUMN c MEDIUMTEXT, ADD KEY combo (a(15), b(20) DESC, c(30), d(40))",&[]).unwrap();
    let ddl = db.execute("SHOW CREATE TABLE t", &[]).unwrap();
    let sql = ddl["rows"][0]["Create Table"].as_str().unwrap();
    assert!(
        sql.contains("KEY `combo` (`a`(15),`b`(20) DESC,`c`(30),`d`(40))"),
        "{sql}"
    );
    db.execute("DROP TABLE t", &[]).unwrap();
    db.execute(sql, &[]).unwrap();
    let parts = db.execute("SELECT SUB_PART, COLLATION FROM information_schema.STATISTICS WHERE INDEX_NAME='combo' ORDER BY SEQ_IN_INDEX",&[]).unwrap();
    assert_eq!(
        parts["rows"],
        json!([{"SUB_PART":15,"COLLATION":"A"},{"SUB_PART":20,"COLLATION":"D"},{"SUB_PART":30,"COLLATION":"A"},{"SUB_PART":40,"COLLATION":"A"}])
    );
}

#[test]
fn text_prefix_key_uses_characters_and_honors_column_charset() {
    let mut db = Database::new();
    db.execute("CREATE TABLE t(d LONGTEXT, code MEDIUMTEXT CHARACTER SET latin1, INDEX by_code(code(2000)))",&[]).unwrap();
    db.execute("CREATE UNIQUE INDEX by_d ON t(d(2))", &[])
        .unwrap();
    db.execute("INSERT INTO t(d) VALUES ('你好A'),('你们B')", &[])
        .unwrap();
    assert!(db
        .execute("INSERT INTO t(d) VALUES ('你好C')", &[])
        .unwrap_err()
        .starts_with("1062 "));
    db.execute("ALTER TABLE t DROP INDEX by_d, ADD INDEX by_d(d(3))", &[])
        .unwrap();
    db.execute("INSERT INTO t(d) VALUES ('你好C')", &[])
        .unwrap();
}

#[test]
fn text_prefix_bounds_are_checked_in_bytes() {
    let mut db = Database::new();
    for (part, code) in [
        ("LONGTEXT, KEY i(a)", "1170"),
        ("MEDIUMTEXT, KEY i(a(0))", "1391"),
        ("TINYTEXT, KEY i(a(64))", "1071"),
        ("LONGTEXT, KEY i(a(769))", "1071"),
    ] {
        assert!(
            db.execute(&format!("CREATE TABLE t(a {part})"), &[])
                .unwrap_err()
                .starts_with(code),
            "{part}"
        );
    }
    db.execute("CREATE TABLE t(a LONGTEXT,KEY i(a(768)))", &[])
        .unwrap();
}

#[test]
fn named_and_btree_prefixes_survive_replay() {
    let mut db = Database::new();
    db.execute(
        "CREATE TABLE orders (tenant INT, reference LONGTEXT, detail TEXT,
                CONSTRAINT uq UNIQUE (tenant, reference(35)),
                INDEX by_detail(detail(10)) USING BTREE,
                KEY by_ref USING BTREE(reference(70),tenant))",
        &[],
    )
    .unwrap();
    let ddl = db.execute("SHOW CREATE TABLE orders", &[]).unwrap();
    let sql = ddl["rows"][0]["Create Table"].as_str().unwrap();
    db.execute("DROP TABLE orders", &[]).unwrap();
    db.execute(sql, &[]).unwrap();
    let rows = db.execute("SELECT INDEX_NAME, SUB_PART FROM information_schema.STATISTICS WHERE SUB_PART IS NOT NULL ORDER BY INDEX_NAME",&[]).unwrap();
    assert_eq!(
        rows["rows"],
        json!([
            {"INDEX_NAME":"by_detail","SUB_PART":10},
            {"INDEX_NAME":"by_ref","SUB_PART":70},
            {"INDEX_NAME":"uq","SUB_PART":35}
        ])
    );
}
