export const foreignCases = [];
export const foreignErrors = [];
function check(name, ...statements) {
  foreignCases.push([name, statements.map(sql => ({sql}))]);
}
function reject(name, code, sql) {
  check(name, sql);
  foreignErrors.push([name, code]);
}
const keys = table => `SELECT INDEX_NAME,COLUMN_NAME,SEQ_IN_INDEX
  FROM information_schema.STATISTICS WHERE TABLE_SCHEMA=DATABASE()
  AND TABLE_NAME='${table}' ORDER BY INDEX_NAME,SEQ_IN_INDEX`;
const rules = table => `SELECT CONSTRAINT_NAME,UNIQUE_CONSTRAINT_NAME,MATCH_OPTION,
  UPDATE_RULE,DELETE_RULE,TABLE_NAME,REFERENCED_TABLE_NAME
  FROM information_schema.REFERENTIAL_CONSTRAINTS WHERE CONSTRAINT_SCHEMA=DATABASE()
  AND TABLE_NAME='${table}' ORDER BY CONSTRAINT_NAME`;
const usage = table => `SELECT CONSTRAINT_NAME,COLUMN_NAME,ORDINAL_POSITION,
  POSITION_IN_UNIQUE_CONSTRAINT,REFERENCED_TABLE_NAME,REFERENCED_COLUMN_NAME
  FROM information_schema.KEY_COLUMN_USAGE WHERE TABLE_SCHEMA=DATABASE()
  AND TABLE_NAME='${table}' ORDER BY CONSTRAINT_NAME,ORDINAL_POSITION`;
const child = "ALTER TABLE rel_child ";
const parent = "ALTER TABLE rel_parent ";
const indexList = keys("rel_child");
check("foreign key index creation",
  "CREATE TABLE rel_parent(id INT PRIMARY KEY,a INT,b INT,UNIQUE KEY uq_ab(a,b),KEY by_b(b))",
  `CREATE TABLE rel_child(id INT PRIMARY KEY,pid INT,x INT,y INT,
    CONSTRAINT rel_pid FOREIGN KEY(pid) REFERENCES rel_parent(id),
    CONSTRAINT Rel_pair FOREIGN KEY(x,y) REFERENCES rel_parent(a,b)
    ON UPDATE CASCADE ON DELETE SET NULL)`,
  "INSERT INTO rel_parent VALUES(1,2,3),(4,5,6)",
  "INSERT INTO rel_child VALUES(10,1,5,6),(20,NULL,NULL,3)",
  indexList, rules("rel_child"), usage("rel_child"));
reject("required child key",1553,child+"DROP INDEX Rel_pair");
reject("required parent key",1553,parent+"DROP INDEX uq_ab");
reject("required parent primary",1553,parent+"DROP PRIMARY KEY");
reject("required child column",1828,child+"DROP COLUMN pid");
reject("required parent column",1829,parent+"DROP COLUMN id");
reject("required parent table",3730,"DROP TABLE rel_parent");
reject("truncate referenced parent",1701,"TRUNCATE TABLE rel_parent");
reject("incompatible parent change",3780,parent+"MODIFY id BIGINT");
reject("incompatible child change",3780,child+"MODIFY pid BIGINT");
reject("duplicate schema foreign key",1826,
  "CREATE TABLE rel_bad(pid INT,CONSTRAINT REL_PID FOREIGN KEY(pid) REFERENCES rel_parent(id))");
for (const [label,code,target] of [
  ["nonunique",6125,"rel_parent(b)"],["missing column",3734,"rel_parent(z)"],
  ["unknown table",1824,"rel_missing(id)"],["arity",1239,"rel_parent(a,b)"],
]) reject("foreign reference "+label,code,
  "CREATE TABLE rel_bad(pid INT,FOREIGN KEY(pid) REFERENCES "+target+")");
reject("missing child key field",1072,child+"ADD FOREIGN KEY(z) REFERENCES rel_parent(id)");
check("foreign key release retains index",child+"DROP FOREIGN KEY rel_pid",indexList);
reject("inplace validating foreign key",1846,
  child+"ADD FOREIGN KEY(pid) REFERENCES rel_parent(id), ALGORITHM=INPLACE");
check("replace implicit key on copy",
  child+"ADD FOREIGN KEY by_pid(pid) REFERENCES rel_parent(id)",indexList,rules("rel_child"));
check("covering index replaces implicit",child+"ADD INDEX by_owner(pid,id)",indexList);
reject("required covering key",1553,child+"DROP INDEX by_owner");
check("switch covering index atomically",
  child+"DROP INDEX by_owner, ADD INDEX owner_alt(pid)",indexList);
check("renamed implicit key retained",
  child+"RENAME INDEX Rel_pair TO pair_keep",child+"ADD INDEX wider(x,y,id)",indexList);
check("rename both ends of relationship",
  child+"RENAME TO rel_detail",parent+"RENAME COLUMN a TO part",
  "RENAME TABLE rel_parent TO rel_master",rules("rel_detail"),usage("rel_detail"));
check("cascade via renamed parent",
  "UPDATE rel_master SET part=8 WHERE id=4","SELECT * FROM rel_detail ORDER BY id",
  "DELETE FROM rel_master WHERE id=4","SELECT * FROM rel_detail ORDER BY id");
check("implicit index name collision",
  "CREATE TABLE rel_aux(p INT,q INT,KEY p(q),FOREIGN KEY(p) REFERENCES rel_master(id))",
  keys("rel_aux"),"DROP TABLE rel_aux");
check("shared composite foreign index",
  `CREATE TABLE rel_aux(p INT,q INT,CONSTRAINT short_key FOREIGN KEY(p) REFERENCES rel_master(id),
    CONSTRAINT long_key FOREIGN KEY(p,q) REFERENCES rel_master(part,b))`,
  keys("rel_aux"),rules("rel_aux"),"DROP TABLE rel_aux","DROP TABLE rel_detail","DROP TABLE rel_master");

const settings = "SELECT @@session.foreign_key_checks AS s,@@global.foreign_key_checks AS g";
const imported = "SELECT * FROM import_child ORDER BY id";
check("load child before parent",settings,
  "SET @saved_checks=@@foreign_key_checks","SET SESSION foreign_key_checks=0",settings,
  "SHOW VARIABLES LIKE 'foreign_key_checks'",
  "CREATE TABLE import_child(id INT PRIMARY KEY,pid INT,n INT)",
  "INSERT INTO import_child VALUES(1,4,0)",
  `ALTER TABLE import_child ADD CONSTRAINT import_fk FOREIGN KEY(pid)
    REFERENCES import_parent(id) ON DELETE CASCADE,ALGORITHM=INPLACE`,
  usage("import_child"),rules("import_child"));
reject("unchecked missing unique key",6125,"CREATE TABLE import_parent(id INT)");
reject("unchecked incompatible parent",3780,"CREATE TABLE import_parent(id BIGINT PRIMARY KEY)");
reject("unchecked drop supporting key",1553,"ALTER TABLE import_child DROP INDEX import_fk");
check("restore session without revalidation","SET foreign_key_checks=@saved_checks",settings,
  "INSERT INTO import_child VALUES(2,NULL,0)",imported);
const orphanUpdate = "UPDATE import_child SET n=1 WHERE id=1";
if (process.env.MYLITEDB_REFERENCE_RELEASE?.startsWith("8.4.")) {
  check("orphan update without parent table", orphanUpdate);
} else {
  reject("orphan update without parent table",1452,orphanUpdate);
}
check("orphan unchanged without parent table","UPDATE import_child SET pid=pid",imported);
reject("missing parent after restore",1452,"INSERT INTO import_child VALUES(3,7,0)");
check("late parent creation","CREATE TABLE import_parent(id INT PRIMARY KEY)",
  rules("import_child"),"UPDATE import_child SET n=2",imported);
reject("changed orphan after restore",1452,"UPDATE import_child SET pid=5 WHERE id=1");
check("suspend cascade and parent protection",
  "INSERT INTO import_parent VALUES(4)","SET @@session.foreign_key_checks=OFF",
  "DELETE FROM import_parent",imported,"TRUNCATE TABLE import_parent",
  "DROP TABLE import_parent",rules("import_child"),
  "CREATE TABLE import_parent(id INT PRIMARY KEY)","SET foreign_key_checks=DEFAULT",settings);
reject("reject quoted numeric checks",1231,"SET foreign_key_checks='0'");
reject("reject invalid checks",1231,"SET foreign_key_checks=2");
check("resume cascade on repaired reference","SET foreign_key_checks=1","INSERT INTO import_parent VALUES(4)",
  "DELETE FROM import_parent",imported,"DROP TABLE import_child","DROP TABLE import_parent");
check("checks global default","SET GLOBAL foreign_key_checks=OFF",settings,
  "SET SESSION foreign_key_checks=DEFAULT",settings,
  "SET GLOBAL foreign_key_checks=DEFAULT",settings,"SET foreign_key_checks=ON",settings);

check("imported orphan survives metadata edits",
  "CREATE TABLE fk_source(id INT PRIMARY KEY)",
  "CREATE TABLE fk_copy(id INT PRIMARY KEY,pid INT,CONSTRAINT fk_link FOREIGN KEY(pid) REFERENCES fk_source(id))",
  "SET foreign_key_checks=0","INSERT INTO fk_copy VALUES(1,10)","SET foreign_key_checks=1",
  "ALTER TABLE fk_copy ADD COLUMN x INT FIRST","ALTER TABLE fk_copy MODIFY pid INT FIRST",
  "ALTER TABLE fk_source RENAME COLUMN id TO pkey",
  "RENAME TABLE fk_source TO fk_target","RENAME TABLE fk_copy TO fk_moved",
  "SELECT pid,id,x FROM fk_moved",usage("fk_moved"));
const rebuild = "ALTER TABLE fk_moved ADD COLUMN extra INT,ALGORITHM=COPY";
if (process.env.MYLITEDB_REFERENCE_RELEASE?.startsWith("8.4.")) {
  check("copy preserves retained orphan",rebuild,"ALTER TABLE fk_moved DROP COLUMN extra");
} else {
  reject("copy checks retained orphan",1452,rebuild);
}
reject("new constraint checks imported orphan",1452,
  "ALTER TABLE fk_moved ADD CONSTRAINT fk_extra FOREIGN KEY(pid) REFERENCES fk_target(pkey)");
reject("drop and reuse foreign key name",1826,
  "ALTER TABLE fk_moved DROP FOREIGN KEY fk_link, ADD CONSTRAINT FK_link FOREIGN KEY(pid) REFERENCES fk_target(pkey)");
check("copy after orphan repair","INSERT INTO fk_target VALUES(10)",rebuild,
  "SELECT * FROM fk_moved","DROP TABLE fk_moved","DROP TABLE fk_target");
check("self-referential foreign key",
  "CREATE TABLE fk_tree(id INT PRIMARY KEY,owner INT,FOREIGN KEY(owner) REFERENCES fk_tree(id) ON DELETE CASCADE ON UPDATE CASCADE)",
  "INSERT INTO fk_tree VALUES(1,NULL),(2,1),(3,2)");
reject("recursive update restricts",1451,"UPDATE fk_tree SET id=4 WHERE id=1");
reject("set null requires nullable child",1830,
  "CREATE TABLE fk_required(owner INT NOT NULL,FOREIGN KEY(owner) REFERENCES fk_tree(id) ON DELETE SET NULL)");
check("recursive delete cascades","SELECT * FROM fk_tree ORDER BY id",
  "DELETE FROM fk_tree WHERE id=1","SELECT * FROM fk_tree","DROP TABLE fk_tree");

check("create cyclic foreign keys",
  "CREATE TABLE fk_a(id INT PRIMARY KEY,prev INT)",
  "CREATE TABLE fk_b(id INT PRIMARY KEY,FOREIGN KEY(id) REFERENCES fk_a(id) ON UPDATE CASCADE ON DELETE CASCADE)",
  "ALTER TABLE fk_a ADD FOREIGN KEY(prev) REFERENCES fk_b(id) ON UPDATE CASCADE ON DELETE CASCADE",
  "INSERT INTO fk_a VALUES(1,NULL),(2,NULL)","INSERT INTO fk_b VALUES(1),(2)",
  "UPDATE fk_a SET prev=1 WHERE id=2");
reject("cyclic updates cannot revisit a table",1451,"UPDATE fk_a SET id=3 WHERE id=1");
check("cyclic delete reaches all descendants",
  "SELECT * FROM fk_a ORDER BY id","SELECT * FROM fk_b ORDER BY id",
  "UPDATE fk_a SET prev=2 WHERE id=1","DELETE FROM fk_a WHERE id=1",
  "SELECT * FROM fk_a","SELECT * FROM fk_b",
  "ALTER TABLE fk_a DROP FOREIGN KEY fk_a_ibfk_1","DROP TABLE fk_b","DROP TABLE fk_a");

check("parent after triggers see cascades and child triggers skip them",
  "CREATE TABLE fk_p(id INT PRIMARY KEY)",
  "CREATE TABLE fk_c(id INT PRIMARY KEY,pid INT,seen INT,FOREIGN KEY(pid) REFERENCES fk_p(id) ON DELETE CASCADE ON UPDATE CASCADE)",
  "CREATE TABLE fk_audit(id INT)",
  "CREATE TRIGGER fk_child_update AFTER UPDATE ON fk_c FOR EACH ROW INSERT INTO fk_audit VALUES(NEW.pid)",
  "CREATE TRIGGER fk_child_delete AFTER DELETE ON fk_c FOR EACH ROW INSERT INTO fk_audit VALUES(OLD.pid+10)",
  "CREATE TRIGGER fk_parent_update AFTER UPDATE ON fk_p FOR EACH ROW UPDATE fk_c SET seen=seen+1 WHERE pid=NEW.id",
  "CREATE TRIGGER fk_parent_delete AFTER DELETE ON fk_p FOR EACH ROW INSERT INTO fk_c VALUES(OLD.id,NULL,12)",
  "INSERT INTO fk_p VALUES(1)","INSERT INTO fk_c VALUES(2,1,0)",
  "UPDATE fk_p SET id=2","SELECT * FROM fk_c","DELETE FROM fk_p",
  "SELECT * FROM fk_c","SELECT * FROM fk_audit","DROP TABLE fk_c","DROP TABLE fk_p","DROP TABLE fk_audit");

check("after triggers attempting to repair violations",
  "CREATE TABLE fk_p(id INT PRIMARY KEY)",
  "CREATE TABLE fk_c(id INT PRIMARY KEY,pid INT,FOREIGN KEY(pid) REFERENCES fk_p(id))",
  "CREATE TRIGGER fk_parent_delete AFTER DELETE ON fk_p FOR EACH ROW DELETE FROM fk_c WHERE pid=OLD.id",
  "CREATE TRIGGER fk_child_insert AFTER INSERT ON fk_c FOR EACH ROW INSERT INTO fk_p VALUES(NEW.pid)",
  "INSERT INTO fk_p VALUES(1)");
reject("insert check precedes after trigger",1452,"INSERT INTO fk_c VALUES(2,2)");
check("seed protected child","DROP TRIGGER fk_child_insert","INSERT INTO fk_c VALUES(1,1)");
reject("delete check precedes after trigger",1451,"DELETE FROM fk_p");
check("failed trigger repair is atomic","SELECT * FROM fk_p","SELECT * FROM fk_c",
  "DROP TABLE fk_c","DROP TABLE fk_p");
