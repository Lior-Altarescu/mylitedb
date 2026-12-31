import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { MyLiteDB } from 'mylitedb';

const seed = new MyLiteDB({ version: '8.4' });
after(() => seed.close());
seed.exec(`
  CREATE TABLE books (id INT PRIMARY KEY, stock INT NOT NULL);
  INSERT INTO books VALUES (1, 5);
`);

function stock(db) {
  return db.query('SELECT stock FROM books WHERE id = ?', [1]).rows[0].stock;
}

for (const [quantity, expected] of [[2, 3], [7, 5]]) {
  test(`try to reserve ${quantity} books from a fresh copy`, t => {
    const db = seed.fork();
    t.after(() => db.close());
    db.query(
      'UPDATE books SET stock = stock - ? WHERE id = ? AND stock >= ?',
      [quantity, 1, quantity],
    );
    assert.equal(stock(db), expected);
    assert.equal(stock(seed), 5);
  });
}
