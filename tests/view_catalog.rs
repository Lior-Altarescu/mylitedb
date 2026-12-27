use mylite::Database;
use serde_json::{json, Value};

fn columns(db: &mut Database, view: &str) -> Value {
    db.execute(&format!("SELECT COLUMN_NAME AS n, COLUMN_TYPE AS t, IS_NULLABLE AS nullable, COLUMN_DEFAULT AS d
         FROM information_schema.COLUMNS
         WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='{view}' ORDER BY ORDINAL_POSITION"),&[]).unwrap()["rows"].clone()
}

fn fixture() -> Database {
    let mut db = Database::new();
    db.exec("CREATE TABLE a(id INT PRIMARY KEY,n VARCHAR(30) NOT NULL DEFAULT 'hello',v DECIMAL(8,3),flag INT NOT NULL DEFAULT 7);
       CREATE TABLE b(id INT,n VARCHAR(50),v DECIMAL(10,2),flag INT NOT NULL)",false).unwrap();
    db
}

#[test]
fn nested_projection_uses_declarations_on_empty_inputs() {
    let mut db = fixture();
    db.exec("CREATE VIEW via_derived AS SELECT d.* FROM (SELECT id AS k,n AS txt FROM a) AS d;
       CREATE VIEW via_cte AS WITH c(k,txt) AS (SELECT id,n FROM a), d AS (SELECT * FROM c) SELECT k,txt FROM d;
       CREATE VIEW via_outer AS SELECT b.id,b.ref FROM a LEFT JOIN (SELECT id,flag AS ref FROM a) AS b ON a.id=b.id",false).unwrap();
    for view in ["via_derived", "via_cte"] {
        assert_eq!(
            columns(&mut db, view),
            json!([
                {"n":"k","t":"int","nullable":"NO","d":null},
                {"n":"txt","t":"varchar(30)","nullable":"NO","d":"hello"}
            ])
        );
    }
    assert_eq!(
        columns(&mut db, "via_outer"),
        json!([
            {"n":"id","t":"int","nullable":"YES","d":null},
            {"n":"ref","t":"int","nullable":"YES","d":"7"}
        ])
    );
}

#[test]
fn set_views_merge_widths_and_apply_operator_nullability() {
    let mut db = fixture();
    db.exec("CREATE VIEW via_union AS SELECT id AS k,n,v,flag FROM a UNION ALL SELECT id,n,v,flag FROM b;
      CREATE VIEW via_intersect AS SELECT * FROM a INTERSECT SELECT * FROM b;
      CREATE VIEW via_except AS SELECT * FROM a EXCEPT SELECT * FROM b;
      CREATE VIEW via_cte_union AS WITH c AS (SELECT id,n FROM a) SELECT * FROM c UNION ALL SELECT id,n FROM b;
      CREATE VIEW via_recursive AS WITH RECURSIVE c(k) AS (SELECT 1 UNION ALL SELECT k+1 FROM c WHERE k<2) SELECT * FROM c",false).unwrap();
    assert_eq!(
        columns(&mut db, "via_union"),
        json!([
            {"n":"k","t":"int","nullable":"YES","d":null},
            {"n":"n","t":"varchar(50)","nullable":"YES","d":null},
            {"n":"v","t":"decimal(11,3)","nullable":"YES","d":null},
            {"n":"flag","t":"int","nullable":"NO","d":"0"}
        ])
    );
    for view in ["via_intersect", "via_except"] {
        assert_eq!(
            columns(&mut db, view),
            json!([
                {"n":"id","t":"int","nullable":"NO","d":"0"},
                {"n":"n","t":"varchar(50)","nullable":"NO","d":""},
                {"n":"v","t":"decimal(11,3)","nullable":"YES","d":null},
                {"n":"flag","t":"int","nullable":"NO","d":"0"}
            ])
        );
    }
    assert_eq!(
        columns(&mut db, "via_cte_union"),
        json!([
            {"n":"id","t":"int","nullable":"YES","d":null},
            {"n":"n","t":"varchar(50)","nullable":"YES","d":null}
        ])
    );
    assert_eq!(
        columns(&mut db, "via_recursive"),
        json!([
            {"n":"k","t":"bigint","nullable":"YES","d":null}
        ])
    );
}

#[test]
fn show_and_describe_share_set_declarations_in_the_view_schema() {
    let mut db = fixture();
    db.exec(
        "CREATE VIEW via_constant AS SELECT 1 AS k,'one' AS n UNION ALL SELECT 22,'two';
       CREATE VIEW stored_view AS WITH c(k,txt) AS (SELECT id,n FROM a) SELECT * FROM c;
       CREATE DATABASE elsewhere; USE elsewhere; CREATE TABLE a(id BIGINT,n INT)",
        false,
    )
    .unwrap();
    let fields = db
        .execute("SHOW COLUMNS FROM ddl_test.stored_view", &[])
        .unwrap();
    assert_eq!(
        fields["rows"],
        json!([
            {"Field":"k","Type":"int","Null":"NO","Key":"","Default":null,"Extra":""},
            {"Field":"txt","Type":"varchar(30)","Null":"NO","Key":"","Default":"hello","Extra":""}
        ])
    );
    assert_eq!(
        db.execute("DESCRIBE ddl_test.via_constant", &[]).unwrap()["rows"],
        json!([
            {"Field":"k","Type":"bigint","Null":"NO","Key":"","Default":"0","Extra":""},
            {"Field":"n","Type":"varchar(3)","Null":"NO","Key":"","Default":"","Extra":""}
        ])
    );
}

#[test]
fn pooled_sessions_resolve_new_schemas_and_rename_views() {
    let mut owner = Database::new();
    let mut pool = owner.session().unwrap();
    owner
        .exec(
            "CREATE DATABASE d; CREATE TABLE d.t(id INT); INSERT INTO d.t VALUES (42)",
            false,
        )
        .unwrap();
    pool.execute("CREATE VIEW `d`.`v` AS SELECT * FROM `d`.`t`", &[])
        .unwrap();
    owner
        .execute("RENAME TABLE `d`.`v` TO `d`.`v2`", &[])
        .unwrap();
    assert!(pool.execute("SELECT * FROM d.v", &[]).is_err());
    assert!(pool.execute("RENAME TABLE d.v2 TO d.t", &[]).is_err());
    owner.execute("CREATE DATABASE other", &[]).unwrap();
    assert!(pool
        .execute("RENAME TABLE d.v2 TO other.v", &[])
        .unwrap_err()
        .starts_with("1450"));
    assert_eq!(
        pool.execute("SELECT * FROM d.v2", &[]).unwrap()["rows"],
        json!([{"id":42}])
    );
}
