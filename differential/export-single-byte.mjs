// Run with MYSQL_SOCKET set to a local reference server. Each row records
// the result for bytes 00..FF in order, including the C0 and C1 ranges.
import mysql from "mysql2/promise";
import { writeFileSync } from "node:fs";
import assert from "node:assert/strict";

assert(process.env.MYSQL_SOCKET);
const db = await mysql.createConnection({socketPath:process.env.MYSQL_SOCKET,user:"root",rowsAsArray:true});
const hex = Buffer.from(Array.from({length:256}, (_,i)=>i)).toString("hex");
const rows = [];
try {
  const [sets] = await db.query(`SELECT CHARACTER_SET_NAME, DEFAULT_COLLATE_NAME
    FROM information_schema.CHARACTER_SETS WHERE MAXLEN=1 AND CHARACTER_SET_NAME <> 'binary'
    ORDER BY CHARACTER_SET_NAME`);
  for (const [cs,mode] of sets) {
    const source = `_${cs} X'${hex}'`;
    const [[[unicode,reverse]]] = await db.query(`SELECT HEX(CONVERT(${source} USING utf32)),
      HEX(CONVERT(CONVERT(${source} USING utf32) USING ${cs}))`);
    assert.equal(unicode.length,2048,cs);
    assert.equal(reverse.length,512,cs);
    const mapping = unicode.match(/.{8}/g).map(code=>{
      assert(code.startsWith("0000"));
      return code.slice(4);
    }).join("");
    rows.push([cs,mode,mapping,reverse]);
    const [modes] = await db.query(`SELECT COLLATION_NAME FROM information_schema.COLLATIONS
      WHERE CHARACTER_SET_NAME=? AND SORTLEN=1 AND COLLATION_NAME NOT LIKE '%\\\\_bin' ORDER BY COLLATION_NAME`,[cs]);
    for (const [name] of modes) {
      const [[[weights]]] = await db.query(`SELECT HEX(WEIGHT_STRING(${source} COLLATE ${name}))`);
      assert.equal(weights.length,512,name);
      rows.push([name,weights]);
    }
  }
  writeFileSync(process.env.OUTPUT || "src/collation/single-byte.tsv",rows.map(r=>r.join("\t")+"\n").join(""));
} finally {
  await db.end();
}
