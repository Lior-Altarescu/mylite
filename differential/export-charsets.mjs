// Run from the project root with MYSQL_SOCKET set to a local reference server.
import mysql from "mysql2/promise";
import {writeFileSync} from "node:fs";
import assert from "node:assert/strict";

assert(process.env.MYSQL_SOCKET);
const db = await mysql.createConnection({socketPath:process.env.MYSQL_SOCKET,user:"root",rowsAsArray:true});
try {
  for (const table of ["character_sets","collations"]) {
    const [rows,fields] = await db.query("SELECT * FROM information_schema."+table);
    const lines = [fields.map(field=>field.name), ...rows];
    for (const row of lines) for (const field of row)
      assert(field !== null && !/[\t\r\n]/.test(field));
    writeFileSync("src/table/catalog/"+table+".tsv",lines.map(row=>row.join("\t")+"\n").join(""));
  }
} finally {
  await db.end();
}
