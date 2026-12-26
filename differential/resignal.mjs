// RESIGNAL SET replaces the current condition. Supplying a condition name
// or SQLSTATE appends a condition, even if the SQLSTATE did not change.
const steps = (...queries) => queries.map((sql) => ({ sql }));
const details = (i, index) => `GET STACKED DIAGNOSTICS CONDITION ${index}
  @rs_state${i}=RETURNED_SQLSTATE, @rs_errno${i}=MYSQL_ERRNO,
  @rs_message${i}=MESSAGE_TEXT, @rs_table${i}=TABLE_NAME, @rs_column${i}=COLUMN_NAME`;
const original = (state) => `SIGNAL SQLSTATE '${state}' SET MYSQL_ERRNO=30303,
  MESSAGE_TEXT='previous', TABLE_NAME='items', COLUMN_NAME='qty'`;
const variants = [
  [
    "override fields",
    "SET MYSQL_ERRNO=30800,MESSAGE_TEXT=reason,COLUMN_NAME=@rs_field",
  ],
  ["new state inherits message", "SQLSTATE '45003'"],
  [
    "same state appends",
    "SQLSTATE '45000' SET MYSQL_ERRNO=30005,MESSAGE_TEXT='new'",
  ],
  ["new warning", "SQLSTATE '01001' SET MESSAGE_TEXT='warn'"],
  ["warning to exception", "SQLSTATE '45000'", "01000"],
  ["invalid error number", "SET MYSQL_ERRNO=0"],
  ["update warning", "SET MESSAGE_TEXT='new'", "01001"],
  ["named condition", "blocked SET MESSAGE_TEXT=reason"],
];
export const resignalCases = variants.map(([name, clause, state = "45000"]) => [
  "resignal " + name,
  steps(
    "SET @rs_field='sku'",
    `CREATE PROCEDURE rs_handler(IN reason VARCHAR(30)) BEGIN
       DECLARE blocked CONDITION FOR SQLSTATE '45009';
       DECLARE EXIT HANDLER FOR SQLEXCEPTION, SQLWARNING BEGIN
         GET STACKED DIAGNOSTICS @rs_count=NUMBER;
         ${details(1, 1)};
         ${details(2, "@rs_count")};
       END;
       BEGIN
         DECLARE EXIT HANDLER FOR SQLSTATE '${state}' RESIGNAL ${clause};
         ${original(state)};
       END;
     END`,
    "CALL rs_handler('new')",
    `SELECT @rs_count AS n,@rs_state1 AS s1,@rs_errno1 AS e1,@rs_message1 AS m1,
       @rs_table1 AS t1,@rs_column1 AS c1,@rs_state2 AS s2,@rs_errno2 AS e2,
       @rs_message2 AS m2,@rs_table2 AS t2,@rs_column2 AS c2`,
    "DROP PROCEDURE rs_handler",
  ),
]);
resignalCases.push(
  [
    "resignal session warning levels",
    steps(
      `CREATE PROCEDURE rs_warning() BEGIN
       DECLARE EXIT HANDLER FOR SQLEXCEPTION RESIGNAL SQLSTATE '01001' SET MESSAGE_TEXT='later';
       ${original("45001")};
     END`,
      "CALL rs_warning()",
      "SHOW WARNINGS",
      "SHOW ERRORS",
      "GET DIAGNOSTICS CONDITION 1 @rs_state1=RETURNED_SQLSTATE",
      "GET DIAGNOSTICS CONDITION 2 @rs_state2=RETURNED_SQLSTATE",
      "SELECT @rs_state1 AS s1,@rs_state2 AS s2",
      "DROP PROCEDURE rs_warning",
    ),
  ],
  [
    "resignal trigger override",
    steps(
      "CREATE TABLE rs_rows(id INT)",
      `CREATE TRIGGER rs_block BEFORE INSERT ON rs_rows FOR EACH ROW BEGIN
       DECLARE reason VARCHAR(30) DEFAULT 'invalid';
       DECLARE EXIT HANDLER FOR 30303 RESIGNAL SET MESSAGE_TEXT=reason;
       ${original("45001")};
     END`,
      "INSERT INTO rs_rows VALUES(1)",
    ),
  ],
  [
    "resignal trigger rollback",
    steps("SELECT id FROM rs_rows", "DROP TABLE rs_rows"),
  ],
);
export const resignalErrors = [["resignal trigger override", 30303]];
