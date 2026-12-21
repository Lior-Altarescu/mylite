import { MyLite } from "@ilikelegoz/mylite";
import { initMyLite } from "@ilikelegoz/mylite/browser";
const db = new MyLite({ version: "26.10" });
db.exec("CREATE TABLE books(id INT PRIMARY KEY)");
const stmt = db.prepare("INSERT INTO books VALUES(?)");
stmt.execute([1]);
stmt.close();
const first = db.query("SELECT * FROM books", [], { rowMode: "array" })
  .rows?.[0][0];
if (first !== 1) throw Error("array mismatch");
db.close();
if (typeof initMyLite !== "function") throw Error("missing browser export");
