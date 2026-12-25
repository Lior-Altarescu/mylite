export const charsetCases = [
  ["character set descriptions", "SELECT * FROM information_schema.CHARACTER_SETS ORDER BY CHARACTER_SET_NAME"],
  ["collation properties", "SELECT * FROM information_schema.COLLATIONS ORDER BY ID"],
  ["applicable character sets", "SELECT * FROM information_schema.COLLATION_CHARACTER_SET_APPLICABILITY ORDER BY COLLATION_NAME"],
  ["default collations", "SELECT s.CHARACTER_SET_NAME,c.ID FROM information_schema.CHARACTER_SETS s JOIN information_schema.COLLATIONS c ON s.DEFAULT_COLLATE_NAME=c.COLLATION_NAME WHERE c.IS_DEFAULT='Yes' ORDER BY c.ID"],
  ["show character sets", "SHOW CHARACTER SET"],
  ["show collation inventory", "SHOW COLLATION"],
  ["character set pattern", "SHOW CHARSET LIKE 'utf8%'"],
  ["collation pattern", "SHOW COLLATION LIKE 'utf8mb4_0900%'"],
  ["character set width", "SHOW CHARACTER SET WHERE Maxlen=4"],
  ["collation by charset", "SHOW COLLATION WHERE Charset='UTF8MB4' AND `Default`='Yes'"],
].map(([name,sql])=>[name,[{sql}]]);

const steps = (...queries) => queries.map(sql=>({sql}));
charsetCases.push(
  ["catalog outside default schema",steps(
    "CREATE DATABASE charset_app", "USE charset_app", "SHOW CHARSET LIKE 'utf8mb4'",
    "SHOW COLLATION WHERE Id=255", "CREATE TABLE audit (msg VARCHAR(30)) DEFAULT CHARSET=utf8mb4",
    "USE ddl_test")],
  ["application collation joins",steps(
    `SELECT t.TABLE_NAME,c.COLUMN_NAME,m.CHARACTER_SET_NAME,k.ID
     FROM information_schema.TABLES t
     JOIN information_schema.COLUMNS c ON t.TABLE_SCHEMA=c.TABLE_SCHEMA AND t.TABLE_NAME=c.TABLE_NAME
     JOIN information_schema.COLLATION_CHARACTER_SET_APPLICABILITY m ON m.COLLATION_NAME=t.TABLE_COLLATION
     JOIN information_schema.COLLATIONS k ON k.COLLATION_NAME=c.COLLATION_NAME
     WHERE t.TABLE_SCHEMA='charset_app' AND c.COLUMN_NAME='msg'`,
    "DROP DATABASE charset_app")],
);

charsetCases.push(["character set introducers and explicit binary collation", steps(
  "SELECT HEX(_utf8mb4'café 🙂') AS utf8_hex, CHARSET(_utf8mb4'café 🙂') AS utf8_charset, COLLATION(_utf8mb4'café 🙂') AS utf8_collation, COERCIBILITY(_utf8mb4'café 🙂') AS utf8_coercibility, LENGTH(_utf8mb4'café 🙂') AS utf8_bytes, CHAR_LENGTH(_utf8mb4'café 🙂') AS utf8_chars",
  "SELECT HEX(_latin1'café') AS latin_hex, CHARSET(_latin1'café') AS latin_charset, COLLATION(_latin1'café') AS latin_collation, COERCIBILITY(_latin1'café') AS latin_coercibility, LENGTH(_latin1'café') AS latin_bytes, CHAR_LENGTH(_latin1'café') AS latin_chars, HEX(_latin1 X'80') AS latin_high_byte",
  "SELECT HEX(_ascii'plain') AS ascii_hex, CHARSET(_ascii'plain') AS ascii_charset, COLLATION(_ascii'plain') AS ascii_collation, COERCIBILITY(_ascii'plain') AS ascii_coercibility, LENGTH(_ascii'plain') AS ascii_bytes, CHAR_LENGTH(_ascii'plain') AS ascii_chars",
  "SELECT (_utf8mb4'café' COLLATE utf8mb4_bin = _utf8mb4'café' COLLATE utf8mb4_bin) AS binary_equal, COLLATION(_utf8mb4'café' COLLATE utf8mb4_bin) AS explicit_collation")]);
charsetCases.push(
  ["convert using utf8mb4", steps("SELECT HEX(CONVERT(_latin1 X'E9' USING utf8mb4)) AS converted_hex, CHARSET(CONVERT(_latin1 X'E9' USING utf8mb4)) AS converted_charset, COLLATION(CONVERT(_latin1 X'E9' USING utf8mb4)) AS converted_collation, COERCIBILITY(CONVERT(_latin1 X'E9' USING utf8mb4)) AS converted_coercibility")],
  ["convert using latin1", steps("SELECT HEX(CONVERT(_utf8mb4'café' USING latin1)) AS converted_hex, CHARSET(CONVERT(_utf8mb4'café' USING latin1)) AS converted_charset, COLLATION(CONVERT(_utf8mb4'café' USING latin1)) AS converted_collation, COERCIBILITY(CONVERT(_utf8mb4'café' USING latin1)) AS converted_coercibility")],
  ["convert using ascii", steps("SELECT HEX(CONVERT(_utf8mb4'plain' USING ascii)) AS converted_hex, CHARSET(CONVERT(_utf8mb4'plain' USING ascii)) AS converted_charset, COLLATION(CONVERT(_utf8mb4'plain' USING ascii)) AS converted_collation")],
  ["convert using binary", steps("SELECT HEX(CONVERT(_utf8mb4'café' USING binary)) AS binary_hex, CHARSET(CONVERT(_utf8mb4'café' USING binary)) AS binary_charset, HEX(CONVERT(_latin1 X'80' USING binary)) AS preserved")],
  ["convert using utf16 and utf32", steps("SELECT HEX(CONVERT(_utf8mb4'🙂' USING utf16)) AS utf16_hex, CHARSET(CONVERT(_utf8mb4'🙂' USING utf16)) AS utf16_charset, HEX(CONVERT(_utf8mb4'café' USING utf32)) AS utf32_hex, CHARSET(CONVERT(_utf8mb4'café' USING utf32)) AS utf32_charset")],
  ["nested convert and null", steps("SELECT HEX(CONVERT(CONVERT(_latin1 X'E9' USING utf8mb4) USING latin1)) AS nested_hex, CHARSET(CONVERT(CONVERT(_latin1 X'E9' USING utf8mb4) USING latin1)) AS nested_charset, CONVERT(NULL USING utf8mb4) IS NULL AS null_result, CHARSET(CONVERT(NULL USING utf8mb4)) AS null_charset, COLLATION(CONVERT(NULL USING utf8mb4)) AS null_collation")],
);

charsetCases.push(
  ["latin1 decoding and byte preservation", steps(
    "SELECT _latin1 X'80' AS currency_value, _latin1 X'E9' AS accented, HEX(_latin1 X'80') AS source_hex, ASCII(_latin1 X'E9') AS first_byte, BIT_LENGTH(_latin1 X'80') AS bits, LENGTH(_latin1 X'E9') AS bytes_used",
    "SELECT _latin1'café' AS decoded, HEX(_latin1'café' COLLATE latin1_bin) AS original_bytes")],
  ["wide character encodings", steps(
    "SELECT _utf16 X'D83DDE42' AS big_endian, _utf16le X'3DD842DE' AS little_endian, _utf32 X'0001F642' AS full_width, HEX(_utf16 X'41') AS padded",
    "SELECT LENGTH(_utf16 X'D83DDE42') AS byte_count, CHAR_LENGTH(_utf16 X'D83DDE42') AS char_count, HEX(_utf16le X'3DD842DE') AS original_hex, CHARSET(_utf32 X'0001F642') AS cs")],
  ["ascii conversion diagnostic", steps("SELECT _ascii X'FF' AS invalid_ascii", "SHOW WARNINGS")],
);
for (const literal of ["_utf8 'abc'", "_utf8mb3 'abc'", "_ucs2 X'0041'", "N'abc'"]) {
  charsetCases.push(["legacy charset " + literal, steps("SELECT " + literal + " AS literal_value", "SHOW WARNINGS")]);
}
export const charsetErrors = [];
for (const [literal,errno] of [
  ["_utf8mb4 X'FF'",1300], ["_utf8mb3 X'F09F9982'",1300],
  ["_latin1 'abc' COLLATE utf8mb4_bin",1253], ["_unknown 'abc'",1064],
]) {
  const name = "rejected charset literal " + literal;
  charsetCases.push([name,steps("SELECT " + literal + " AS bad_value")]);
  charsetErrors.push([name,errno]);
}
charsetCases.push(
  ["convert unrepresentable text",steps(
    "SELECT CONVERT('€🙂' USING latin1) AS replaced, HEX(CONVERT('€🙂' USING latin1)) AS replaced_hex, CONVERT('é' USING ascii) AS ascii_value",
    "SHOW WARNINGS")],
  ["convert malformed binary",steps(
    "SELECT CONVERT(X'61FF62' USING utf8mb4) AS bad_text", "SHOW WARNINGS",
    "SELECT CONVERT(X'00D8' USING utf16le) AS bad_surrogate", "SHOW WARNINGS")],
  ["convert binary column",steps(
    "CREATE TABLE converted_bytes(id INT PRIMARY KEY, b VARBINARY(4))",
    "INSERT INTO converted_bytes VALUES (1,X'C3A9'),(2,NULL)",
    "SELECT CONVERT(b USING utf8mb4) AS converted, CHARSET(CONVERT(b USING utf8mb4)) AS cs FROM converted_bytes ORDER BY id",
    "DROP TABLE converted_bytes")],
  ["convert parameter roundtrip", [{sql:"SELECT HEX(CONVERT(? USING latin1)) AS encoded, CONVERT(CONVERT(? USING latin1) USING utf8mb4) AS decoded",params:['€é','€é']}]],
  ["convert unknown character set",steps("SELECT CONVERT('abc' USING bad_charset) AS bad_value")],
);
charsetErrors.push(["convert unknown character set",1115]);
