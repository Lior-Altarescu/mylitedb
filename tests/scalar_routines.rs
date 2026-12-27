use mylite::Database;
use serde_json::json;

#[test]
fn json_cast_uses_scalar_values() {
    let mut db = Database::new();
    let result = db.execute(r#"SELECT CAST(JSON_EXTRACT('{"a":5}', '$.a') AS SIGNED) AS n, CAST(JSON_EXTRACT('{"a":5}', '$.missing') AS SIGNED) AS missing, CAST(CAST('2.5' AS JSON) AS SIGNED) AS rounded, CAST(CAST('true' AS JSON) AS SIGNED) AS yes, CAST(CAST('-4' AS JSON) AS UNSIGNED) AS u, CAST(CAST('"5"' AS JSON) AS DECIMAL(4,2)) AS d"#,&[]).unwrap();
    assert_eq!(
        result["rows"],
        json!([{"n":5,"missing":null,"rounded":2,"yes":1,"u":"18446744073709551612","d":"5.00"}])
    );
    let result = db
        .execute("SELECT CAST(CAST('null' AS JSON) AS SIGNED) AS n", &[])
        .unwrap();
    assert_eq!(result["rows"], json!([{"n":0}]));
    assert_eq!(
        db.execute("SHOW WARNINGS", &[]).unwrap()["rows"][0]["Code"],
        3156
    );
}

#[test]
fn simple_return_functions() {
    let mut db = Database::new();
    db.execute("CREATE FUNCTION f() RETURNS INT RETURN 1", &[])
        .unwrap();
    db.execute(
        "CREATE FUNCTION g(x INT) RETURNS INT NO SQL RETURN x+1;",
        &[],
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT f() AS a, g(2) AS b", &[]).unwrap()["rows"],
        json!([{"a":1,"b":3}])
    );
    db.execute("CREATE DATABASE other", &[]).unwrap();
    db.execute("CREATE FUNCTION IF NOT EXISTS other.f(doc JSON) RETURNS INT DETERMINISTIC RETURN CAST(JSON_EXTRACT(doc,'$.a') AS SIGNED)",&[]).unwrap();
    db.execute(
        "CREATE FUNCTION IF NOT EXISTS other.f() RETURNS INT RETURN 2",
        &[],
    )
    .unwrap();
    assert_eq!(
        db.execute("SHOW WARNINGS", &[]).unwrap()["rows"][0]["Code"],
        1304
    );
    assert_eq!(
        db.execute(r#"SELECT other.f('{"a":5}') AS a, f() AS b"#, &[])
            .unwrap()["rows"],
        json!([{"a":5,"b":1}])
    );
    db.execute("DROP FUNCTION IF EXISTS other.f", &[]).unwrap();
    assert!(db.execute("SELECT other.f() AS x", &[]).is_err());
    assert_eq!(
        db.execute("SELECT f() AS a", &[]).unwrap()["rows"],
        json!([{"a":1}])
    );
}
