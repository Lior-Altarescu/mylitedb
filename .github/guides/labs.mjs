export const seed =
  "CREATE TABLE books (id INT PRIMARY KEY, stock INT); INSERT INTO books VALUES (1, 100), (2, 50);";
export const samples = [
  ["Read inventory", "SELECT id, stock FROM books ORDER BY id;"],
  ["Filter rows", "SELECT id, stock FROM books WHERE stock > 60;"],
  ["Aggregate stock", "SELECT SUM(stock) AS units FROM books;"],
  [
    "Update a row",
    "UPDATE books SET stock = stock - 1 WHERE id = 1;\nSELECT * FROM books ORDER BY id;",
  ],
  [
    "Insert a row",
    "INSERT INTO books VALUES (3, 25);\nSELECT * FROM books ORDER BY id;",
  ],
  ["Delete a row", "DELETE FROM books WHERE id = 2;\nSELECT * FROM books;"],
  [
    "Join tables",
    "CREATE TABLE prices (id INT PRIMARY KEY, cents INT);\nINSERT INTO prices VALUES (1, 899);\nSELECT b.id, b.stock, p.cents FROM books b JOIN prices p ON b.id = p.id;",
  ],
  [
    "Group rows",
    "SELECT stock, COUNT(*) AS copies FROM books GROUP BY stock ORDER BY stock;",
  ],
  [
    "Create an index",
    "CREATE INDEX by_stock ON books (stock);\nSELECT id FROM books WHERE stock = 50;",
  ],
  [
    "Alter a table",
    "ALTER TABLE books ADD COLUMN price INT;\nSELECT * FROM books;",
  ],
  [
    "Rollback",
    "BEGIN; UPDATE books SET stock = 1; ROLLBACK; SELECT * FROM books;",
  ],
  [
    "Savepoint",
    "BEGIN; SAVEPOINT initial; DELETE FROM books; ROLLBACK TO initial; COMMIT; SELECT * FROM books;",
  ],
  [
    "Commit",
    "BEGIN; UPDATE books SET stock = 20 WHERE id = 1; COMMIT; SELECT * FROM books;",
  ],
  [
    "Stored procedure",
    "CREATE PROCEDURE count_books() SELECT COUNT(*) AS items FROM books; CALL count_books();",
  ],
];
export const tools = [
  [
    "playground",
    "MySQL-compatible SQL playground",
    "Run a script against an in-memory bookstore in your browser. Edit the SQL and run it again to keep working with the same tables.",
    1,
  ],
  [
    "forks",
    "Database fork simulator",
    "Compare two independent copies of one bookstore fixture. Run a sale in each fork and watch the original inventory stay unchanged.",
    7,
  ],
  [
    "transactions",
    "SQL transaction playground",
    "Use two sessions on one database. Change stock in the writer, compare the reader, then commit or roll back.",
    9,
  ],
  [
    "compatibility",
    "MySQL compatibility explorer",
    "Search tested SQL examples and rerun each against a fresh database. A pass applies only to the statement shown.",
    12,
  ],
  [
    "failover",
    "Replication and failover simulator",
    "Step through a writer outage and promotion. This is a teaching simulation with synthetic inventory, independent of the native cluster.",
    11,
  ],
];
