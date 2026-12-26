use mylite::Database;
use serde_json::json;

#[test]
fn dynamic_signal_items_are_resolved_per_call() {
    let mut db = Database::new();
    db.execute(
        "CREATE PROCEDURE report(IN num INT, IN detail VARCHAR(140)) BEGIN
       DECLARE col VARCHAR(8) DEFAULT 'sku';
       DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN
         GET STACKED DIAGNOSTICS CONDITION 1 @n=MYSQL_ERRNO,@m=MESSAGE_TEXT,
             @t=TABLE_NAME,@c=COLUMN_NAME;
       END;
       SIGNAL SQLSTATE '45001' SET MYSQL_ERRNO=num,MESSAGE_TEXT=detail,
           TABLE_NAME=@tbl,COLUMN_NAME=col;
     END",
        &[],
    )
    .unwrap();
    for (n, m, t) in [(30500, "stock low", "items"), (30501, "missing", "orders")] {
        db.execute(&format!("SET @tbl='{t}'"), &[]).unwrap();
        db.execute(&format!("CALL report({n},'{m}')"), &[]).unwrap();
        let r = db
            .execute("SELECT @n AS n,@m AS m,@t AS t,@c AS c", &[])
            .unwrap();
        assert_eq!(r["rows"], json!([{"n":n,"m":m,"t":t,"c":"sku"}]));
    }
    for (args, errno) in [
        ("70000,'x'".into(), 1231),
        ("30500,NULL".into(), 1231),
        (format!("30500,'{}'", "x".repeat(129)), 1648),
    ] {
        db.execute(&format!("CALL report({args})"), &[]).unwrap();
        assert_eq!(
            db.execute("SELECT @n AS n", &[]).unwrap()["rows"],
            json!([{"n":errno}])
        );
    }
}

#[test]
fn signal_from_session_variables() {
    let mut db = Database::new();
    db.execute("SET @errno='30303'", &[]).unwrap();
    db.execute(
        "SIGNAL SQLSTATE '01000' SET MYSQL_ERRNO=@errno,MESSAGE_TEXT=42",
        &[],
    )
    .unwrap();
    db.execute(
        "GET DIAGNOSTICS CONDITION 1 @n=MYSQL_ERRNO,@m=MESSAGE_TEXT",
        &[],
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT @n AS n,@m AS m", &[]).unwrap()["rows"],
        json!([{"n":30303,"m":"42"}])
    );
}

#[test]
fn trigger_signal_resolves_locals_after_row_columns() {
    let mut db = Database::new();
    db.execute("CREATE TABLE signal_rows(qty INT)", &[])
        .unwrap();
    db.execute(
        "CREATE TRIGGER check_signal BEFORE INSERT ON signal_rows FOR EACH ROW BEGIN
       DECLARE n INT DEFAULT 30504;
       DECLARE item VARCHAR(32) DEFAULT 'qty';
       DECLARE msg VARCHAR(32);
       DECLARE CONTINUE HANDLER FOR 30504 BEGIN
         GET STACKED DIAGNOSTICS CONDITION 1 msg=COLUMN_NAME;
         IF msg='qty' THEN SET NEW.qty=42; END IF;
       END;
       SIGNAL SQLSTATE '45001' SET MYSQL_ERRNO=n,COLUMN_NAME=item;
     END",
        &[],
    )
    .unwrap();
    db.execute("INSERT INTO signal_rows VALUES (1)", &[])
        .unwrap();
    assert_eq!(
        db.execute("SELECT qty FROM signal_rows", &[]).unwrap()["rows"],
        json!([{"qty":42}])
    );
}

#[test]
fn trigger_signal_uses_invoking_session_for_each_write() {
    let mut creator = Database::new();
    creator.execute("CREATE DATABASE signals", &[]).unwrap();
    creator.execute("USE signals", &[]).unwrap();
    creator.execute("SET @message='creator'", &[]).unwrap();
    for phase in ["BEFORE", "AFTER"] {
        let table = format!("rows_{phase}");
        creator
            .execute(&format!("CREATE TABLE {table}(id INT)"), &[])
            .unwrap();
        creator
            .execute(
                &format!(
                    "CREATE TRIGGER block_{phase} {phase} INSERT ON {table} FOR EACH ROW
           SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT=@message,MYSQL_ERRNO=30701"
                ),
                &[],
            )
            .unwrap();
        let mut caller = creator.session().unwrap();
        caller.execute("USE signals", &[]).unwrap();
        let sql = format!("INSERT INTO {table} VALUES(1)");
        let uninitialized =
            "1231 42000 Variable 'MESSAGE_TEXT' can't be set to the value of 'NULL'";
        assert_eq!(caller.execute(&sql, &[]).unwrap_err(), uninitialized);
        caller.execute("SET @message='caller'", &[]).unwrap();
        assert_eq!(caller.execute(&sql, &[]).unwrap_err(), "30701 45000 caller");
        assert_eq!(
            creator.execute(&sql, &[]).unwrap_err(),
            "30701 45000 creator"
        );
        caller.execute("SET @message='changed'", &[]).unwrap();
        assert_eq!(
            caller.execute(&sql, &[]).unwrap_err(),
            "30701 45000 changed"
        );
        caller.reset_connection();
        assert_eq!(caller.execute(&sql, &[]).unwrap_err(), uninitialized);
        assert_eq!(
            creator
                .execute(&format!("SELECT id FROM {table}"), &[])
                .unwrap()["rows"],
            json!([])
        );
    }
}
