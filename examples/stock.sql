CREATE TABLE stock (
  sku VARCHAR(16) PRIMARY KEY,
  qty INT NOT NULL
);
INSERT INTO stock (sku, qty) VALUES ('pen', 5), ('pad', 8);
