// Inline and inherited window keys use the source scope, not SELECT aliases.
export const expressionWindowCases = [
  [
    "window expression fixture",
    [
      {
        sql: "CREATE TABLE expr_win(id INT PRIMARY KEY, team INT, score INT, label VARCHAR(12))",
      },
      {
        sql: `INSERT INTO expr_win VALUES
      (1,1,-4,'Alpha'),(2,1,4,'alpha'),(3,2,3,'Beta'),(4,2,NULL,'beta'),(5,3,7,'Gamma')`,
      },
    ],
  ],
  [
    "computed window keys",
    [
      {
        sql: `SELECT id,RANK() OVER (ORDER BY ABS(score) DESC) AS r,
      ROW_NUMBER() OVER (PARTITION BY team % 2 ORDER BY score IS NULL, score DESC, id) AS num,
      COUNT(*) OVER (PARTITION BY LOWER(label)) AS peers FROM expr_win ORDER BY id`,
      },
      {
        sql: `SELECT id,COUNT(*) OVER w AS n,FIRST_VALUE(id) OVER w AS first_id
      FROM expr_win WINDOW w AS (ORDER BY score * 2 RANGE 6 PRECEDING) ORDER BY id`,
      },
      {
        sql: `SELECT id,COUNT(*) OVER (ORDER BY CASE WHEN score IS NULL THEN -1 ELSE ABS(score) END) AS n
      FROM expr_win ORDER BY id`,
      },
      {
        sql: `SELECT id,COUNT(*) OVER (ORDER BY ?) AS n FROM expr_win ORDER BY id`,
        params: [1],
      },
    ],
  ],
  [
    "computed named window keys",
    [
      {
        sql: `SELECT id,ROW_NUMBER() OVER w AS num,MAX(score) OVER (w ROWS ? PRECEDING) AS best
      FROM expr_win WHERE id>? WINDOW w AS (p ORDER BY ABS(score - ?), id),
      p AS (PARTITION BY team % ?) ORDER BY id`,
        params: [1, 0, 3, 2],
      },
      {
        sql: `SELECT id,ROW_NUMBER() OVER (PARTITION BY team % ? ORDER BY score + ?,id) AS rn
      FROM expr_win WHERE id > ? ORDER BY id`,
        params: [2, 1, 1],
      },
      {
        sql: `SELECT team,RANK() OVER (ORDER BY ABS(SUM(score) - 4) DESC) AS r
      FROM expr_win GROUP BY team HAVING COUNT(*)>0 ORDER BY team`,
      },
    ],
  ],
];

expressionWindowCases.push([
  "conditional range expression types",
  [
    "COALESCE(score,0)",
    "IFNULL(score,0)",
    "IF(score IS NULL,0,score)",
    "CASE WHEN score IS NULL THEN 0 ELSE score END",
    "CASE WHEN id>0 THEN score END",
    "NULLIF(score,3)",
  ].map((key) => ({
    sql: `SELECT id, COUNT(*) OVER (ORDER BY ${key} RANGE 4 PRECEDING) AS n FROM expr_win ORDER BY id`,
  })),
]);
export const expressionWindowErrors = [];
for (const key of [
  "COALESCE(score,label)",
  "CASE WHEN id>0 THEN score ELSE label END",
]) {
  const name = "non-numeric RANGE on empty input " + key;
  expressionWindowCases.push([
    name,
    [
      {
        sql: `SELECT COUNT(*) OVER (ORDER BY ${key} RANGE 1 PRECEDING) FROM expr_win WHERE 0`,
      },
    ],
  ]);
  expressionWindowErrors.push([name, 3587]);
}
