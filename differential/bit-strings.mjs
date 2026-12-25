const labels = Array.from({length: 66}, (_, i) => "'bit" + i + "'").join(",");
export const bitStringCases = [
  ["elt selection and nulls", "SELECT ELT(2,'zero','one','two') AS selected_value, ELT(0,'a','b') AS index_zero, ELT(NULL,'a','b') AS null_index, ELT(2,'a',NULL,'c') AS null_choice"],
  ["elt numeric and string indices", "SELECT ELT(2.9,'a','b','c') AS decimal_index, ELT('3','a','b','c') AS string_index, ELT(-1,'a','b') AS negative_index, ELT(1,12,13) AS numeric_value"],
  ["make set low and high bits", `SELECT MAKE_SET(9,'a','b','c','d') AS sparse_bits, MAKE_SET(1099511627776,${labels}) AS high_bit, MAKE_SET(-1,${labels}) AS negative_mask`],
  ["make set null and separator", "SELECT MAKE_SET(7,'left',NULL,'right') AS null_piece, MAKE_SET(7,'a','','c') AS empty_piece, MAKE_SET(NULL,'a') AS null_mask"],
  ["export set count separator and mask", "SELECT EXPORT_SET(5,'Y','N') AS defaults, EXPORT_SET(5,'on','off',':',5) AS five_bits, EXPORT_SET(-1,'1','0','|',4) AS negative_mask, EXPORT_SET(8,NULL,'0',',',4) AS null_on"],
  ["export set count boundaries", "SELECT EXPORT_SET(1,'a','b','',0) AS empty_list, EXPORT_SET(-1,'1','0','',-1) AS capped_count"],
  ...["ELT(1)", "MAKE_SET(1)", "EXPORT_SET(1,2)"].map(expr => [expr + " wrong arity", "SELECT " + expr]),
].map(([name, sql]) => [name, [{sql}]]);
export const bitStringErrors = bitStringCases.filter(([name]) => name.endsWith(" wrong arity")).map(([name]) => [name, 1582]);
bitStringCases.push(
  ["binary introducers and bit literals", [{sql:"SELECT HEX(_binary X'0F0F' & X'3333') AS introducer_and, HEX(~_binary X'00FF') AS introducer_not, HEX(_binary 'AB' << 3) AS shifted_text, BIT_COUNT(b'101') AS bit_literal_count, HEX(b'101') AS bit_literal_hex, BIT_COUNT(_binary b'101') AS binary_bit_literal_count, HEX(_binary b'101') AS binary_bit_literal_hex"}]],
  ["binary bitwise values and shifts", [{sql:"SELECT HEX(UNHEX('0F0F') & UNHEX('3333')) AS binary_and, HEX(UNHEX('0F0F') | UNHEX('3333')) AS binary_or, HEX(UNHEX('0F0F') ^ UNHEX('3333')) AS binary_xor, HEX(~UNHEX('00FF')) AS binary_not, HEX(UNHEX('0001') << 8) AS binary_left_shift, HEX(UNHEX('0100') >> 8) AS binary_right_shift, BIT_COUNT(UNHEX('F00F')) AS binary_population"}]],
  ["binary bitwise mismatched lengths", [{sql:"SELECT HEX(UNHEX('01') & UNHEX('0001')) AS mismatched_and"}]],
  ["varbinary bitwise columns and null", [
    {sql:"CREATE TABLE bit_values(id INT PRIMARY KEY, v VARBINARY(4))"},
    {sql:"INSERT INTO bit_values VALUES(1,UNHEX('0F0F')),(2,UNHEX('3333')),(3,NULL)"},
    {sql:"SELECT id,HEX(v) AS hex_value,HEX(v & UNHEX('00FF')) AS masked_value,BIT_COUNT(v) AS bit_count FROM bit_values ORDER BY id"},
    {sql:"DROP TABLE bit_values"},
  ]],
);
bitStringCases.push(
  ["integer bitwise operators", [{sql:"SELECT 5 & 3 AS and_value, 5 | 2 AS or_value, 5 ^ 3 AS xor_value, ~0 AS complement_zero, ~5 AS complement_five, 3 << 4 AS left_shift, 128 >> 3 AS right_shift"}]],
  ["bitwise null and negative operands", [{sql:"SELECT NULL & 3 AS null_and, 3 | NULL AS null_or, NULL ^ NULL AS null_xor, -1 & 7 AS negative_and, -8 >> 1 AS negative_right_shift, -1 << 2 AS negative_left_shift"}]],
  ["large bitwise shifts and make set interaction", [{sql:"SELECT 1 << 63 AS top_bit, 1 << 64 AS shift_64, 1 << 100 AS shift_large, 9223372036854775807 >> 63 AS max_right_shift, MAKE_SET((1 << 2) | (1 << 5),'a','b','c','d','e','f') AS selected_bits"}]],
  ["bitwise precedence and parentheses", [{sql:"SELECT 1 | 2 & 4 AS and_before_or, (1 | 2) & 4 AS grouped_or, 1 + 2 << 3 AS add_then_shift, 1 + (2 << 3) AS grouped_shift, ~1 & 255 AS masked_complement"}]],
);
bitStringCases.push(
  ["numeric bitwise rounding and shifts", [{sql:"SELECT 5.7 & 3.2 AS rounded_bits, 8 >> -1 AS negative_count, 1 << 4294967296 AS huge_count, 2 * 3 ^ 1 AS xor_first, 1 << 2 << 1 AS associative_shift"}]],
  ["integer division and shifts", [{sql:"SELECT 16 DIV 2 + 2 AS add_after_div, 16 DIV 2 >> 1 AS shift_after_div, 2 << 3 DIV 2 AS divide_first"}]],
);
bitStringErrors.push(["binary bitwise mismatched lengths", 3513]);
bitStringCases.push(
  ["binary sub-byte shifts and leading zeros", [{sql:"SELECT HEX(UNHEX('00FF') << 3) AS shifted, HEX(UNHEX('F001') >> 5) AS dropped, HEX(UNHEX('0102') << -1) AS zeroed, HEX(UNHEX('') >> 2) AS empty_bytes"}]],
  ["binary wide masks and bit counts", [{sql:"SELECT HEX(~UNHEX('FFFFFFFFFFFFFF00FF')) AS wide_not, BIT_COUNT(UNHEX('FFFFFFFFFFFFFFFFFF')) AS wide_count, HEX(UNHEX('800000000000000001') >> 63) AS wide_shift"}]],
  ["hex literals and binary functions", [{sql:"SELECT HEX(UNHEX('AA') | X'01') AS mixed_hex, HEX(X'AA' | X'01') AS literal_hex, HEX(~X'FF') AS integer_not"}]],
  ["binary mixed integer warning", [{sql:"SELECT UNHEX('FF') & 1 AS integer_bits"}, {sql:"SHOW WARNINGS"}]],
);
bitStringCases.push(
  ["bit literal padding and width", [{sql:"SELECT HEX(b'') AS empty_bits, HEX(b'010111000') AS padded, HEX(0b101) AS compact, HEX(_binary 0b101 << 1) AS introduced_shift, b'101' << 1 AS numeric_shift"}]],
  ["binary literal character metadata", [{sql:"SELECT CHARSET(_binary 'abc') AS cs, COLLATION(b'101') AS collation_name, COERCIBILITY(_binary X'FF') AS coercibility_value"}]],
  ["invalid bit digit", [{sql:"SELECT b'102' AS invalid_digit"}]],
  ["prepared bit string versus number", ['12',12,null,Buffer.from([1,2])].map(value => ({
    sql:"SELECT HEX(? << 1) AS shifted, HEX(~?) AS inverted, BIT_COUNT(?) AS population",
    params:[value,value,value],
  }))],
  ["prepared binary mask", [{sql:"SELECT HEX(? & UNHEX('00FF')) AS masked, HEX(? ^ ?) AS toggled",params:[Buffer.from([1,2]),'AB','CD']}]],
  ["prepared binary length mismatch", [{sql:"SELECT ? & UNHEX('00FF') AS masked",params:['258']}]],
);
bitStringErrors.push(["invalid bit digit",1064],["prepared binary length mismatch",3513]);
bitStringCases.push(
  ["prepared bit parameter type isolation", [
    [7, "12", "abc"], ["12", "12", "xyz"], [null, 7, "123"], ["12", "12", "foo"],
  ].map(params => ({sql:"SELECT HEX(? << 1) AS left_bits, BIT_COUNT(?) AS population, CONCAT('tag-', ?) AS label_value",params}))],
);
bitStringCases.push(["prepared bit reprepare and NULL bindings", [
  [7,"AB"], [7,null], ["12","12"], [null,7], ["12","12"], [7,7],
  [7,null], ["12","12"], [null,7], ["12","12"], [null,null], ["12","12"],
].flatMap(params => [
  {sql:"SELECT HEX(? << 1) AS x, BIT_COUNT(?) AS y", params},
  {sql:"SHOW WARNINGS"},
])]);
