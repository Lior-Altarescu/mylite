// Shared by Node and the browser example.
export function scenario(MyLiteDB) {
  const db = new MyLiteDB();
  let branch;
  try {
    db.query('CREATE TABLE customers (id INT PRIMARY KEY, name VARCHAR(40) NOT NULL)');
    db.query(`CREATE TABLE orders (
      id INT AUTO_INCREMENT PRIMARY KEY,
      customer_id INT NOT NULL,
      amount INT NOT NULL
    )`);
    db.query('CREATE INDEX by_customer ON orders (customer_id)');
    db.query("INSERT INTO customers VALUES (1, 'Ada'), (2, 'Lin')");
    db.query('INSERT INTO orders (customer_id, amount) VALUES (1, 15), (1, 20), (2, 17)');
    branch = db.fork();
    branch.query('UPDATE orders SET amount = amount + ? WHERE id = ?', [5, 1]);
    branch.query('DELETE FROM orders WHERE customer_id = ?', [2]);

    const report = `
      SELECT c.name, COUNT(o.id) AS orders, SUM(o.amount) AS total
      FROM customers c LEFT JOIN orders o ON c.id = o.customer_id
      GROUP BY c.name ORDER BY c.name`;
    return { original: db.query(report).rows, branch: branch.query(report).rows };
  } finally {
    branch?.close();
    db.close();
  }
}
