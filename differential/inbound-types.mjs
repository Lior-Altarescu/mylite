export const typedTable = `CREATE TABLE incoming.typed (
  id INT PRIMARY KEY, price DECIMAL(12,2), wide DECIMAL(50,15), ratio DECIMAL(5,5),
  f FLOAT, d DOUBLE, day_value DATE, instant TIMESTAMP(6) NULL, local_time DATETIME(3),
  elapsed TIME(5), n INT UNSIGNED, code CHAR(80), fixed_bytes BINARY(8), note TEXT, payload BLOB,
  tiny_bytes TINYBLOB, medium_bytes MEDIUMBLOB, long_bytes LONGBLOB, rounded DECIMAL, flags BIT(12), mask_value BIT(53),
  choice ENUM('blue','green','can''t'), selections SET('one','two','three')
)`;

export const typedWrites = [
  `INSERT INTO incoming.typed VALUES(1,-1234567890.12,12345678901234567890123456789.123456789012345,
    -0.12345,1.125,-123.625,'2024-02-29','2030-01-02 03:04:05.123456','1999-12-31 23:59:59.987',
    '-123:45:56.12345',4294967295,'café 🚀',X'00ABFF','a café',X'00FF80',X'01',X'0203',X'000004',-9999999999,2748,9007199254740991,'can''t','one,three')`,
  "INSERT INTO incoming.typed(id,price,ratio,elapsed) VALUES(2,0,0,'-00:00:00.00001'),(3,5,0.1,'838:59:58.99999')",
  "UPDATE incoming.typed SET price=900.01, wide=-0.000000000000001, instant='2000-01-01 00:00:00.100001' WHERE id=2",
  "UPDATE incoming.typed SET n=17, choice='blue', selections='' WHERE id=1",
  "INSERT INTO incoming.typed(id,elapsed) VALUES(4,'-01:00:00')",
  "DELETE FROM incoming.typed WHERE id=4",
];
export const typedSelect = "SELECT * FROM incoming.typed ORDER BY id";

export const jsonTable =
  "CREATE TABLE incoming.documents(id INT PRIMARY KEY, doc JSON, revision INT)";
export const jsonWrites = [
  `INSERT INTO incoming.documents VALUES
    (1,'{"longer":[-20000,true,null,false,1.125,{},[],{"nested":"café 🚀"}],"k":1234567890123,"id":18446744073709551615}',0),
    (2,'null',0),(3,NULL,0),(4,'[-9223372036854775808,65535,4294967295,0.00000001]',0)`,
  "UPDATE incoming.documents SET revision=1",
  `UPDATE incoming.documents SET doc='["${"abc".repeat(80)}", -1, null]' WHERE id=4`,
  "UPDATE incoming.documents SET revision=2 WHERE id=4",
];
export const jsonSelect = "SELECT * FROM incoming.documents ORDER BY id";
