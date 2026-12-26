use mylite::Database;
use serde_json::json;

fn fixture() -> Database {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE expr_win(id INT PRIMARY KEY, team INT, score INT, label VARCHAR(12));
         INSERT INTO expr_win VALUES
           (1,1,-4,'Alpha'),(2,1,4,'alpha'),(3,2,3,'Beta'),(4,2,NULL,'beta'),(5,3,7,'Gamma')",
        false,
    )
    .unwrap();
    db
}

#[test]
fn partition_and_order_expressions_include_ties_and_nulls() {
    let mut db = fixture();
    let sql = "SELECT id,RANK() OVER (ORDER BY ABS(score) DESC) AS r,
      ROW_NUMBER() OVER (PARTITION BY team % 2 ORDER BY score IS NULL, score DESC, id) AS num,
      COUNT(*) OVER (PARTITION BY LOWER(label)) AS peers FROM expr_win ORDER BY id";
    assert_eq!(
        db.execute(sql, &[]).unwrap()["rows"],
        json!([
            {"id":1,"r":2,"num":3,"peers":2},
            {"id":2,"r":2,"num":2,"peers":2},
            {"id":3,"r":4,"num":1,"peers":2},
            {"id":4,"r":5,"num":2,"peers":2},
            {"id":5,"r":1,"num":1,"peers":1}
        ])
    );
}

#[test]
fn window_arguments_bind_before_shared_named_expression_keys() {
    let mut db = fixture();
    let sql = "SELECT id,ROW_NUMBER() OVER w AS num,MAX(score) OVER (w ROWS ? PRECEDING) AS best
      FROM expr_win WHERE id>? WINDOW w AS (p ORDER BY ABS(score - ?), id),
      p AS (PARTITION BY team % ?) ORDER BY id";
    assert_eq!(
        db.execute(sql, &[json!(1), json!(0), json!(3), json!(2)])
            .unwrap()["rows"],
        json!([
            {"id":1,"num":3,"best":7},
            {"id":2,"num":1,"best":4},
            {"id":3,"num":2,"best":3},
            {"id":4,"num":1,"best":null},
            {"id":5,"num":2,"best":7}
        ])
    );
}

#[test]
fn computed_range_keys_and_grouped_order() {
    let mut db = fixture();
    let sql = "SELECT id,COUNT(*) OVER w AS n,FIRST_VALUE(id) OVER w AS first_id
      FROM expr_win WINDOW w AS (ORDER BY score * 2 RANGE 6 PRECEDING) ORDER BY id";
    assert_eq!(
        db.execute(sql, &[]).unwrap()["rows"],
        json!([
            {"id":1,"n":1,"first_id":1},{"id":2,"n":2,"first_id":3},
            {"id":3,"n":1,"first_id":3},{"id":4,"n":1,"first_id":4},{"id":5,"n":2,"first_id":2}
        ])
    );
    let grouped = "SELECT team,RANK() OVER (ORDER BY ABS(SUM(score) - 4) DESC) AS r
      FROM expr_win GROUP BY team HAVING COUNT(*)>0 ORDER BY team";
    assert_eq!(
        db.execute(grouped, &[]).unwrap()["rows"],
        json!([{"team":1,"r":1},{"team":2,"r":3},{"team":3,"r":2}])
    );
}

#[test]
fn validate_computed_keys_even_on_empty_inputs() {
    let mut db = fixture();
    for (spec, code) in [
        ("PARTITION BY (+1)", "3592"),
        ("ORDER BY 0", "3592"),
        ("ORDER BY ABS(missing)", "1054"),
        ("ORDER BY LOWER(label) RANGE 2 PRECEDING", "3587"),
        ("ORDER BY score+1 RANGE INTERVAL 1 DAY PRECEDING", "3589"),
        ("ORDER BY ABS(score)", "1055"),
        ("PARTITION BY score+1", "1055"),
    ] {
        let sql =
            format!("SELECT COUNT(*) OVER ({spec}) AS n FROM expr_win WHERE id<0 GROUP BY team");
        assert!(
            db.execute(&sql, &[]).unwrap_err().starts_with(code),
            "{spec}"
        );
    }
    // A bound marker is a constant, never a legacy position.
    let sql = "SELECT COUNT(*) OVER (ORDER BY ?) AS n FROM expr_win LIMIT 1";
    assert_eq!(
        db.execute(sql, &[json!(1)]).unwrap()["rows"],
        json!([{"n":5}])
    );
}

#[test]
fn conditional_range_keys_check_all_result_branches() {
    let mut db = fixture();
    for key in [
        "COALESCE(score, 0)",
        "CASE WHEN score IS NULL THEN 0 ELSE score END",
        "IFNULL(score, 0)",
        "IF(score IS NULL, 0, score)",
    ] {
        let sql = format!("SELECT id, COUNT(*) OVER (ORDER BY {key} RANGE 4 PRECEDING) AS n FROM expr_win ORDER BY id");
        assert_eq!(
            db.execute(&sql, &[]).unwrap()["rows"],
            json!([
                {"id":1,"n":1},{"id":2,"n":3},{"id":3,"n":2},{"id":4,"n":2},{"id":5,"n":3}
            ]),
            "{key}"
        );
    }
    for key in [
        "COALESCE(score,label)",
        "CASE WHEN id>0 THEN score ELSE label END",
    ] {
        let sql = format!(
            "SELECT COUNT(*) OVER (ORDER BY {key} RANGE 1 PRECEDING) FROM expr_win WHERE 0"
        );
        assert!(db.execute(&sql, &[]).unwrap_err().starts_with("3587"));
    }
}
