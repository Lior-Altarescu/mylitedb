use mylite::Database;
use serde_json::json;

#[test]
fn failed_changes_preserve_supporting_indexes_and_enforcement() {
    let mut db = Database::new();
    db.exec("CREATE TABLE parent_fk(id INT PRIMARY KEY);
             CREATE TABLE child_fk(pid INT, n INT, CONSTRAINT owner_fk FOREIGN KEY(pid) REFERENCES parent_fk(id));
             INSERT INTO parent_fk VALUES(1);
             INSERT INTO child_fk VALUES(1,2)", false).unwrap();
    for (sql, code) in [
        (
            "ALTER TABLE child_fk DROP INDEX owner_fk, ADD KEY wrong(n,pid)",
            "1553",
        ),
        (
            "ALTER TABLE child_fk DROP FOREIGN KEY owner_fk, ADD CONSTRAINT Owner_fk FOREIGN KEY(pid) REFERENCES parent_fk(id) ON DELETE CASCADE",
            "1826",
        ),
        ("ALTER TABLE parent_fk MODIFY id BIGINT", "3780"),
        ("DROP TABLE parent_fk", "3730"),
        ("TRUNCATE TABLE parent_fk", "1701"),
        ("INSERT INTO child_fk VALUES(3,4)", "1452"),
    ] {
        assert!(db.execute(sql, &[]).unwrap_err().starts_with(code), "{sql}");
    }
    let indexes = "SELECT INDEX_NAME FROM information_schema.STATISTICS WHERE TABLE_NAME='child_fk' AND SEQ_IN_INDEX=1";
    assert_eq!(
        db.execute(indexes, &[]).unwrap()["rows"],
        json!([{"INDEX_NAME":"owner_fk"}])
    );
    db.exec("ALTER TABLE child_fk ADD INDEX wider(pid,n); ALTER TABLE child_fk DROP FOREIGN KEY owner_fk",false).unwrap();
    assert_eq!(
        db.execute(indexes, &[]).unwrap()["rows"],
        json!([{"INDEX_NAME":"wider"}])
    );
}

#[test]
fn generated_key_with_prefix_index_replays() {
    let mut db = Database::new();
    db.exec("CREATE TABLE root_fk(id INT PRIMARY KEY);
             CREATE TABLE leaf_fk(label VARCHAR(40),pid INT, KEY label_idx(label(5)), FOREIGN KEY(pid) REFERENCES root_fk(id))",false).unwrap();
    let ddl = db.execute("SHOW CREATE TABLE leaf_fk", &[]).unwrap();
    db.execute("DROP TABLE leaf_fk", &[]).unwrap();
    db.execute(ddl["rows"][0]["Create Table"].as_str().unwrap(), &[])
        .unwrap();
    assert_eq!(
        db.execute("SHOW INDEX FROM leaf_fk", &[]).unwrap()["rows"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(db
        .execute("INSERT INTO leaf_fk VALUES('abc',2)", &[])
        .unwrap_err()
        .starts_with("1452"));
}

#[test]
fn suspended_checks_do_not_mask_new_violations() {
    let mut db = Database::for_version("8.4").unwrap();
    db.exec("SET @old_fk=@@foreign_key_checks;
             SET foreign_key_checks=OFF;
             CREATE TABLE orphan(id INT PRIMARY KEY,p INT,n INT,FOREIGN KEY(p) REFERENCES late(id) ON DELETE CASCADE);
             INSERT INTO orphan VALUES(1,5,0);
             SET foreign_key_checks=@old_fk;
             UPDATE orphan SET n=2;
             CREATE TABLE late(id INT PRIMARY KEY)",false).unwrap();
    for sql in [
        "INSERT INTO orphan VALUES(2,5,0)",
        "UPDATE orphan SET p=7 WHERE id=1",
    ] {
        assert!(db.execute(sql, &[]).unwrap_err().starts_with("1452"));
    }
    db.exec(
        "START TRANSACTION; SET foreign_key_checks=0; INSERT INTO orphan VALUES(2,7,3); ROLLBACK;
             INSERT INTO late VALUES(5); DELETE FROM late",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT * FROM orphan", &[]).unwrap()["rows"],
        json!([{"id":1,"p":5,"n":2}])
    );
    db.exec(
        "SET foreign_key_checks=ON; INSERT INTO late VALUES(5); DELETE FROM late",
        false,
    )
    .unwrap();
    assert_eq!(
        db.execute("SELECT * FROM orphan", &[]).unwrap()["rows"],
        json!([])
    );
}

#[test]
fn reset_and_connect_inherit_global_check_policy() {
    let mut db = Database::new();
    let read = |db: &mut Database| {
        db.execute("SELECT @@foreign_key_checks AS v", &[]).unwrap()["rows"][0]["v"].clone()
    };
    db.execute("SET GLOBAL foreign_key_checks=OFF", &[])
        .unwrap();
    let mut peer = db.session().unwrap();
    assert_eq!(read(&mut db), 1);
    assert_eq!(read(&mut peer), 0);
    db.execute("SET GLOBAL foreign_key_checks=ON", &[]).unwrap();
    assert_eq!(read(&mut peer), 0);
    peer.reset();
    assert_eq!(read(&mut peer), 1);
}

#[test]
fn import_session_assignments_use_a_single_snapshot() {
    let mut db = Database::new();
    let state = "SELECT @@foreign_key_checks AS f, @@unique_checks AS u, @old_fk AS saved";
    db.execute(
        "SET @old_fk=@@SESSION.foreign_key_checks, FOREIGN_KEY_CHECKS=0, UNIQUE_CHECKS=0",
        &[],
    )
    .unwrap();
    let before = db.execute(state, &[]).unwrap();
    assert_eq!(before["rows"], json!([{"f":0,"u":0,"saved":1}]));
    assert!(db
        .execute("SET @old_fk=0,foreign_key_checks=1,unique_checks=9", &[])
        .unwrap_err()
        .starts_with("1231"));
    assert_eq!(db.execute(state, &[]).unwrap(), before);
    db.execute(
        "SET @old_fk=0, FOREIGN_KEY_CHECKS=@old_fk, UNIQUE_CHECKS=@old_fk",
        &[],
    )
    .unwrap();
    assert_eq!(
        db.execute(state, &[]).unwrap()["rows"],
        json!([{"f":1,"u":1,"saved":0}])
    );
    db.exec("SET UNIQUE_CHECKS=0; CREATE TABLE import_ids(id INT PRIMARY KEY,code INT UNIQUE); INSERT INTO import_ids VALUES(1,2)",false).unwrap();
    assert!(db
        .execute("INSERT INTO import_ids VALUES(2,2)", &[])
        .unwrap_err()
        .starts_with("1062"));
}

#[test]
fn import_parameter_types_are_local_to_the_prepared_handle() {
    let mut db = Database::new();
    let sql = "SET foreign_key_checks=?, unique_checks=?";
    let a = db.prepare(sql).unwrap();
    let b = db.prepare(sql).unwrap();
    db.execute_prepared(a, &[json!(false), json!("ON")], false)
        .unwrap();
    db.execute_prepared(a, &[json!("ON"), json!("ON")], false)
        .unwrap();
    assert_eq!(db.warning_count(), 1);
    db.execute_prepared(a, &[json!("ON"), json!(false)], false)
        .unwrap();
    assert_eq!(db.warning_count(), 0);
    assert_eq!(
        db.execute(
            "SELECT @@foreign_key_checks AS f, @@unique_checks AS u",
            &[]
        )
        .unwrap()["rows"],
        json!([{"f":1,"u":0}])
    );
    for v in [json!(1.0), json!("ON")] {
        assert!(db
            .execute_prepared(a, &[v, json!(true)], false)
            .unwrap_err()
            .starts_with("1232"));
    }
    db.execute_prepared(b, &[json!("OFF"), json!("ON")], false)
        .unwrap();
    assert_eq!(
        db.execute(
            "SELECT @@foreign_key_checks AS f, @@unique_checks AS u",
            &[]
        )
        .unwrap()["rows"],
        json!([{"f":0,"u":1}])
    );
}

#[test]
fn imported_orphans_follow_rebuild_policy_after_column_and_table_renames() {
    for version in ["8.4", "9.7", "26.7", "26.10"] {
        let mut db = Database::for_version(version).unwrap();
        db.exec(
            "CREATE TABLE p(id INT PRIMARY KEY);
                 CREATE TABLE c(id INT PRIMARY KEY, pid INT, FOREIGN KEY(pid) REFERENCES p(id));
                 SET foreign_key_checks=0;
                 INSERT INTO c VALUES(1,10);
                 SET foreign_key_checks=1;
                 ALTER TABLE c ADD COLUMN x INT FIRST;
                 ALTER TABLE c MODIFY pid INT FIRST;
                 ALTER TABLE p RENAME COLUMN id TO pkey;
                 RENAME TABLE p TO parent;
                 RENAME TABLE c TO child",
            false,
        )
        .unwrap();
        let copy = "ALTER TABLE child ADD COLUMN extra INT, ALGORITHM=COPY";
        if version == "8.4" {
            assert_eq!(db.execute(copy, &[]).unwrap()["affectedRows"], 1);
            db.execute("ALTER TABLE child DROP COLUMN extra", &[])
                .unwrap();
        } else {
            assert!(db.execute(copy, &[]).unwrap_err().starts_with("1452"));
        }
        let add =
            "ALTER TABLE child ADD CONSTRAINT new_fk FOREIGN KEY(pid) REFERENCES parent(pkey)";
        assert!(db.execute(add, &[]).unwrap_err().starts_with("1452"));
        assert_eq!(
            db.execute("SELECT * FROM child", &[]).unwrap()["rows"],
            json!([{"id":1,"pid":10,"x":null}])
        );
        db.execute("INSERT INTO parent VALUES(10)", &[]).unwrap();
        db.execute(copy, &[]).unwrap();
        db.execute(add, &[]).unwrap();
        assert!(db
            .execute("INSERT INTO child(id,pid) VALUES(2,11)", &[])
            .unwrap_err()
            .starts_with("1452"));
    }
}

#[test]
fn recursive_updates_are_restricted_but_deletes_can_cascade() {
    for action in ["SET NULL", "CASCADE"] {
        let mut db = Database::new();
        db.exec(
            &format!(
                "CREATE TABLE tree(id INT PRIMARY KEY, owner INT,
            FOREIGN KEY(owner) REFERENCES tree(id) ON UPDATE {action} ON DELETE CASCADE);
            INSERT INTO tree VALUES(1,NULL),(2,1),(3,2)"
            ),
            false,
        )
        .unwrap();
        assert!(db
            .execute("UPDATE tree SET id=4 WHERE id=1", &[])
            .unwrap_err()
            .starts_with("1451"));
        assert_eq!(
            db.execute("SELECT * FROM tree ORDER BY id", &[]).unwrap()["rows"],
            json!([{"id":1,"owner":null},{"id":2,"owner":1},{"id":3,"owner":2}])
        );
        db.execute("DELETE FROM tree WHERE id=1", &[]).unwrap();
        assert_eq!(
            db.execute("SELECT * FROM tree", &[]).unwrap()["rows"],
            json!([])
        );
        assert!(db.execute("CREATE TABLE invalid_fk(owner INT NOT NULL, FOREIGN KEY(owner) REFERENCES tree(id) ON DELETE SET NULL)", &[]).unwrap_err().starts_with("1830"));
    }
}

#[test]
fn metadata_edits_with_missing_parent_preserve_orphans_until_copy() {
    for version in ["8.4", "9.7", "26.7", "26.10"] {
        let mut db = Database::for_version(version).unwrap();
        db.exec(
            "SET foreign_key_checks=0;
             CREATE TABLE early(id INT PRIMARY KEY,v INT,FOREIGN KEY(v) REFERENCES late(id));
             INSERT INTO early VALUES(1,10);
             SET foreign_key_checks=1;
             ALTER TABLE early ADD COLUMN x INT FIRST;
             ALTER TABLE early RENAME TO moved",
            false,
        )
        .unwrap();
        let copy = "ALTER TABLE moved ADD COLUMN a INT, ALGORITHM=COPY";
        assert!(db.execute(copy, &[]).unwrap_err().starts_with("1452"));
        assert_eq!(
            db.execute("SELECT * FROM moved", &[]).unwrap()["rows"],
            json!([{"x":null,"id":1,"v":10}])
        );
    }
}

#[test]
fn update_cycle_is_atomic_and_delete_cycle_terminates() {
    for version in ["8.4", "9.7", "26.7", "26.10"] {
        for (a, b) in [("fk_a", "fk_b"), ("fk_b", "fk_a")] {
            let mut db = Database::for_version(version).unwrap();
            db.exec(
                &format!(
                    "CREATE TABLE {a}(id INT PRIMARY KEY,prev INT);
            CREATE TABLE {b}(id INT PRIMARY KEY,FOREIGN KEY(id) REFERENCES {a}(id)
                ON UPDATE CASCADE ON DELETE CASCADE);
            ALTER TABLE {a} ADD FOREIGN KEY(prev) REFERENCES {b}(id)
                ON UPDATE CASCADE ON DELETE CASCADE;
            INSERT INTO {a} VALUES(1,NULL),(2,NULL);
            INSERT INTO {b} VALUES(1),(2);
            UPDATE {a} SET prev=1 WHERE id=2"
                ),
                false,
            )
            .unwrap();
            assert!(db
                .execute(&format!("UPDATE {a} SET id=3 WHERE id=1"), &[])
                .unwrap_err()
                .starts_with("1451"));
            let rows = |db: &mut Database, table: &str| {
                db.execute(&format!("SELECT * FROM {table} ORDER BY id"), &[])
                    .unwrap()["rows"]
                    .clone()
            };
            assert_eq!(
                rows(&mut db, a),
                json!([{"id":1,"prev":null},{"id":2,"prev":1}])
            );
            assert_eq!(rows(&mut db, b), json!([{"id":1},{"id":2}]));
            db.exec(
                &format!("UPDATE {a} SET prev=2 WHERE id=1; DELETE FROM {a} WHERE id=1"),
                false,
            )
            .unwrap();
            if version == "8.4" {
                assert_eq!(rows(&mut db, a), json!([]));
                assert_eq!(rows(&mut db, b), json!([]));
            } else {
                assert_eq!(rows(&mut db, a), json!([{"id":2,"prev":1}]));
                assert_eq!(rows(&mut db, b), json!([{"id":2}]));
            }
        }
    }
}

#[test]
fn parent_after_triggers_observe_cascades_without_firing_child_triggers() {
    let mut db = Database::new();
    db.exec("CREATE TABLE p(id INT PRIMARY KEY);
       CREATE TABLE c(id INT PRIMARY KEY,pid INT,seen INT,FOREIGN KEY(pid) REFERENCES p(id) ON DELETE CASCADE ON UPDATE CASCADE);
       CREATE TABLE audit(id INT);
       CREATE TRIGGER child_update AFTER UPDATE ON c FOR EACH ROW INSERT INTO audit VALUES(NEW.pid);
       CREATE TRIGGER child_delete AFTER DELETE ON c FOR EACH ROW INSERT INTO audit VALUES(OLD.pid+10);
       CREATE TRIGGER parent_update AFTER UPDATE ON p FOR EACH ROW UPDATE c SET seen=seen+1 WHERE pid=NEW.id;
       CREATE TRIGGER parent_delete AFTER DELETE ON p FOR EACH ROW INSERT INTO c VALUES(OLD.id,NULL,12);
       INSERT INTO p VALUES(1); INSERT INTO c VALUES(2,1,0); UPDATE p SET id=2",false).unwrap();
    assert_eq!(
        db.execute("SELECT * FROM c", &[]).unwrap()["rows"],
        json!([{"id":2,"pid":2,"seen":1}])
    );
    db.execute("DELETE FROM p", &[]).unwrap();
    assert_eq!(
        db.execute("SELECT * FROM c", &[]).unwrap()["rows"],
        json!([{"id":2,"pid":null,"seen":12}])
    );
    assert_eq!(
        db.execute("SELECT * FROM audit", &[]).unwrap()["rows"],
        json!([{"id":2}])
    );
}

#[test]
fn after_triggers_cannot_repair_a_foreign_key_violation() {
    let mut db = Database::new();
    db.exec(
        "CREATE TABLE p(id INT PRIMARY KEY);
       CREATE TABLE c(id INT PRIMARY KEY,pid INT,FOREIGN KEY(pid) REFERENCES p(id));
       CREATE TRIGGER parent_delete AFTER DELETE ON p FOR EACH ROW DELETE FROM c WHERE pid=OLD.id;
       CREATE TRIGGER child_insert AFTER INSERT ON c FOR EACH ROW INSERT INTO p VALUES(NEW.pid);
       INSERT INTO p VALUES(1)",
        false,
    )
    .unwrap();
    assert!(db
        .execute("INSERT INTO c VALUES(2,2)", &[])
        .unwrap_err()
        .starts_with("1452"));
    db.exec(
        "DROP TRIGGER child_insert; INSERT INTO c VALUES(1,1)",
        false,
    )
    .unwrap();
    assert!(db
        .execute("DELETE FROM p", &[])
        .unwrap_err()
        .starts_with("1451"));
    assert_eq!(
        db.execute("SELECT * FROM p", &[]).unwrap()["rows"],
        json!([{"id":1}])
    );
    assert_eq!(
        db.execute("SELECT * FROM c", &[]).unwrap()["rows"],
        json!([{"id":1,"pid":1}])
    );
}
