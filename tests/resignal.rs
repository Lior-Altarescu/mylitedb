use mylite::Database;
use serde_json::json;

#[test]
fn overrides_replace_fields_without_losing_metadata() {
    let mut db = Database::new();
    db.execute(
        "CREATE PROCEDURE mapped(IN reason VARCHAR(20)) BEGIN
      DECLARE EXIT HANDLER FOR SQLSTATE '45001'
        RESIGNAL SET MESSAGE_TEXT=reason, COLUMN_NAME=@col, MYSQL_ERRNO=30999;
      SIGNAL SQLSTATE '45001' SET MESSAGE_TEXT='old',TABLE_NAME='orders',COLUMN_NAME='cost';
    END",
        &[],
    )
    .unwrap();
    db.execute("SET @col='qty'", &[]).unwrap();
    assert_eq!(
        db.execute("CALL mapped('out of stock')", &[]).unwrap_err(),
        "30999 45001 out of stock"
    );
    db.execute("GET DIAGNOSTICS @n=NUMBER", &[]).unwrap();
    db.execute(
        "GET DIAGNOSTICS CONDITION 1 @t=TABLE_NAME,@c=COLUMN_NAME,@m=MESSAGE_TEXT",
        &[],
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT @n AS n,@t AS t,@c AS c,@m AS m", &[])
            .unwrap()["rows"],
        json!([{"n":1,"t":"orders","c":"qty","m":"out of stock"}])
    );
}

#[test]
fn replacement_state_appends_and_stacked_preserves_both_conditions() {
    let mut db = Database::new();
    db.execute(
        "CREATE PROCEDURE remap() BEGIN
      DECLARE blocked CONDITION FOR SQLSTATE '45003';
      DECLARE EXIT HANDLER FOR blocked BEGIN
        GET STACKED DIAGNOSTICS @n=NUMBER;
        GET STACKED DIAGNOSTICS CONDITION 1 @e1=MYSQL_ERRNO,@t1=TABLE_NAME;
        GET STACKED DIAGNOSTICS CONDITION 2 @e2=MYSQL_ERRNO,@m=MESSAGE_TEXT,@t2=TABLE_NAME;
      END;
      BEGIN
        DECLARE EXIT HANDLER FOR SQLEXCEPTION RESIGNAL blocked;
        SIGNAL SQLSTATE '45001' SET MYSQL_ERRNO=30303,MESSAGE_TEXT='stock',TABLE_NAME='orders';
      END;
    END",
        &[],
    )
    .unwrap();
    db.execute("CALL remap()", &[]).unwrap();
    assert_eq!(
        db.execute(
            "SELECT @n AS n,@e1 AS e1,@t1 AS t1,@e2 AS e2,@t2 AS t2,@m AS m",
            &[]
        )
        .unwrap()["rows"],
        json!([{"n":2,"e1":30303,"t1":"orders","e2":1644,"t2":"","m":"stock"}])
    );
}

#[test]
fn replacement_warning_keeps_error_visible_in_session() {
    let mut db = Database::new();
    db.execute(
        "CREATE PROCEDURE demote() BEGIN
        DECLARE EXIT HANDLER FOR SQLEXCEPTION RESIGNAL SQLSTATE '01001' SET MESSAGE_TEXT='later';
        SIGNAL SQLSTATE '45001' SET MYSQL_ERRNO=30303,MESSAGE_TEXT='stock';
    END",
        &[],
    )
    .unwrap();
    db.execute("CALL demote()", &[]).unwrap();
    assert_eq!(
        db.execute("SHOW WARNINGS", &[]).unwrap()["rows"],
        json!([
            {"Level":"Error","Code":30303,"Message":"stock"},
            {"Level":"Warning","Code":1642,"Message":"later"}
        ])
    );
    assert_eq!(
        db.execute("SHOW ERRORS", &[]).unwrap()["rows"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    db.execute("GET DIAGNOSTICS CONDITION 1 @s1=RETURNED_SQLSTATE", &[])
        .unwrap();
    db.execute("GET DIAGNOSTICS CONDITION 2 @s2=RETURNED_SQLSTATE", &[])
        .unwrap();
    assert_eq!(
        db.execute("SELECT @s1 AS s1,@s2 AS s2", &[]).unwrap()["rows"],
        json!([{"s1":"45001","s2":"01001"}])
    );
}

#[test]
fn invalid_resignal_appends_a_new_condition_and_requires_active_handler() {
    let mut db = Database::new();
    db.execute(
        "CREATE PROCEDURE invalid_resignal() BEGIN
        DECLARE EXIT HANDLER FOR SQLEXCEPTION RESIGNAL SET MYSQL_ERRNO=0;
        SIGNAL SQLSTATE '45001' SET MYSQL_ERRNO=30303,MESSAGE_TEXT='stock';
    END",
        &[],
    )
    .unwrap();
    assert!(db
        .execute("CALL invalid_resignal()", &[])
        .unwrap_err()
        .starts_with("1231 "));
    db.execute("GET DIAGNOSTICS CONDITION 1 @s1=RETURNED_SQLSTATE", &[])
        .unwrap();
    db.execute("GET DIAGNOSTICS CONDITION 2 @s2=RETURNED_SQLSTATE", &[])
        .unwrap();
    assert_eq!(
        db.execute("SELECT @s1 AS s1,@s2 AS s2", &[]).unwrap()["rows"],
        json!([{"s1":"45001","s2":"42000"}])
    );
    db.execute(
        "CREATE PROCEDURE inactive() BEGIN RESIGNAL SET MESSAGE_TEXT='oops'; END",
        &[],
    )
    .unwrap();
    assert!(db
        .execute("CALL inactive()", &[])
        .unwrap_err()
        .starts_with("1645 "));
}

#[test]
fn trigger_resignal_uses_dynamic_local_and_rolls_back() {
    let mut db = Database::new();
    db.execute("CREATE TABLE t (id INT)", &[]).unwrap();
    db.execute(
        "CREATE TRIGGER block_row BEFORE INSERT ON t FOR EACH ROW BEGIN
       DECLARE detail VARCHAR(10) DEFAULT 'invalid';
       DECLARE EXIT HANDLER FOR 30303 RESIGNAL SET MESSAGE_TEXT=detail;
       SIGNAL SQLSTATE '45001' SET MYSQL_ERRNO=30303,MESSAGE_TEXT='stock';
    END",
        &[],
    )
    .unwrap();
    assert_eq!(
        db.execute("INSERT INTO t VALUES(1)", &[]).unwrap_err(),
        "30303 45001 invalid"
    );
    assert_eq!(
        db.execute("SELECT id FROM t", &[]).unwrap()["rows"],
        json!([])
    );
}

#[test]
fn parameter_warnings_keep_body_diagnostics_in_order() {
    let mut db = Database::new();
    db.exec(
        "SET sql_mode='';
      CREATE PROCEDURE warn_param(IN n TINYINT) BEGIN
        SIGNAL SQLSTATE '01005' SET MESSAGE_TEXT='extra',TABLE_NAME='orders';
      END;
      CALL warn_param(300);
      GET DIAGNOSTICS CONDITION 2 @s=RETURNED_SQLSTATE,@t=TABLE_NAME",
        false,
    )
    .unwrap();
    assert_eq!(db.execute("SHOW ERRORS", &[]).unwrap()["rows"], json!([]));
    assert_eq!(
        db.execute("SELECT @s AS s,@t AS t", &[]).unwrap()["rows"],
        json!([{"s":"01005","t":"orders"}])
    );
}

#[test]
fn natural_not_found_is_a_warning() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE empty_items(id INT);
        CREATE PROCEDURE read_empty() BEGIN
          DECLARE n INT;
          SELECT id INTO n FROM empty_items;
        END;
        CALL read_empty()",
        false,
    )
    .unwrap();
    assert_eq!(db.execute("SHOW ERRORS", &[]).unwrap()["rows"], json!([]));
    let row = &db.execute("SHOW WARNINGS", &[]).unwrap()["rows"][0];
    assert_eq!(row["Level"], "Warning");
    assert_eq!(row["Code"], 1329);
}
