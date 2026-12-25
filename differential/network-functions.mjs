const steps = (...sql) => sql.map(sql => ({ sql }));
export const networkCases = [
  ["UUID generation charset", steps("SELECT CHARSET(UUID()) AS cs, COLLATION(UUID()) AS collation_name, COERCIBILITY(UUID()) AS derivation")],
  ["IPv4 conversion round trips", steps(
    "SELECT INET_ATON('127.0.0.1') AS loopback_number, INET_NTOA(INET_ATON('192.0.2.9')) AS roundtrip_address, HEX(INET6_ATON('192.0.2.9')) AS ipv4_binary_hex, INET6_NTOA(INET6_ATON('192.0.2.9')) AS ipv6_ntoa_ipv4")],
  ["IPv4 short forms", steps(
    "SELECT INET_ATON('127.1') AS short_two_parts, INET_ATON('127.0.1') AS short_three_parts, INET_ATON('10') AS single_part, INET_NTOA(INET_ATON('127.1')) AS short_roundtrip")],
  ["IPv6 address conversion", steps(
    "SELECT HEX(INET6_ATON('2001:db8::1')) AS ipv6_hex, INET6_NTOA(INET6_ATON('2001:db8::1')) AS ipv6_text, HEX(INET6_ATON('::1')) AS loopback_hex, INET6_NTOA(INET6_ATON('::1')) AS loopback_text")],
  ["IPv4 mapped address conversion", steps(
    "SELECT HEX(INET6_ATON('::ffff:192.0.2.9')) AS mapped_hex, INET6_NTOA(INET6_ATON('::ffff:192.0.2.9')) AS mapped_text, INET6_NTOA(INET6_ATON('::192.0.2.9')) AS compatible_text")],
  ["IPv4 and IPv6 classifiers", steps(
    "SELECT IS_IPV4('192.0.2.9') AS ipv4_plain, IS_IPV4('127.1') AS ipv4_short, IS_IPV6('2001:db8::1') AS ipv6_plain, IS_IPV6('::ffff:192.0.2.9') AS ipv6_mapped")],
  ["IPv4 compatible and mapped classifiers", steps(
    "SELECT IS_IPV4_COMPAT('::192.0.2.9') AS ipv4_compatible, IS_IPV4_COMPAT('::ffff:192.0.2.9') AS mapped_as_compatible, IS_IPV4_MAPPED('::ffff:192.0.2.9') AS ipv4_mapped, IS_IPV4_MAPPED('::192.0.2.9') AS compatible_as_mapped")],
  ["network functions null inputs", steps(
    "SELECT INET_ATON(NULL) AS aton_null, INET_NTOA(NULL) AS ntoa_null, HEX(INET6_ATON(NULL)) AS aton6_null_hex, INET6_NTOA(NULL) AS ntoa6_null, IS_IPV4(NULL) AS is_ipv4_null, IS_IPV6(NULL) AS is_ipv6_null, IS_IPV4_COMPAT(NULL) AS compat_null, IS_IPV4_MAPPED(NULL) AS mapped_null")],
  ["network functions invalid inputs", steps(
    "SELECT INET_ATON('999.1.1.1') AS aton_invalid, INET_NTOA(-1) AS ntoa_negative, HEX(INET6_ATON('not-an-ip')) AS aton6_invalid_hex, INET6_NTOA(X'01') AS ntoa6_wrong_length, IS_IPV4('bad') AS invalid_ipv4, IS_IPV6('bad') AS invalid_ipv6, IS_IPV4_COMPAT('bad') AS invalid_compat, IS_IPV4_MAPPED('bad') AS invalid_mapped")],
  ["network classifiers for nonmapped IPv6", steps(
    "SELECT IS_IPV4_COMPAT('2001:db8::1') AS global_as_compat, IS_IPV4_MAPPED('2001:db8::1') AS global_as_mapped, IS_IPV4('::1') AS loopback_as_ipv4, IS_IPV6('::1') AS loopback_as_ipv6")],
  ["uuid properties and repeated calls", steps(
    "SELECT CHAR_LENGTH(UUID()) AS uuid_length, SUBSTRING(UUID(),15,1) AS uuid_version, IS_UUID(UUID()) AS uuid_valid, UUID()=UUID() AS repeated_equal, UUID_SHORT()>0 AS short_positive, UUID_SHORT()<>UUID_SHORT() AS short_unique")],
  ["uuid storage and no implicit defaults", steps(
    "CREATE TABLE uuid_values(id INT PRIMARY KEY, u CHAR(36), s BIGINT UNSIGNED)",
    "INSERT INTO uuid_values VALUES(1,UUID(),UUID_SHORT()),(2,UUID(),UUID_SHORT())",
    "SELECT id,CHAR_LENGTH(u) AS uuid_length,SUBSTRING(u,15,1) AS uuid_version,IS_UUID(u) AS uuid_valid,s>0 AS short_positive FROM uuid_values ORDER BY id",
    "SELECT COLUMN_NAME,COLUMN_DEFAULT IS NULL AS no_default FROM information_schema.COLUMNS WHERE TABLE_SCHEMA='ddl_test' AND TABLE_NAME='uuid_values' ORDER BY ORDINAL_POSITION",
    "DROP TABLE uuid_values")],
];

const uuid = "6CCD780C-BABA-1026-9564-5B8C656024DB";
const compact = uuid.replaceAll("-", "");
networkCases.push(
  ["binary IPv4-compatible and mapped checks", steps(
    "SELECT IS_IPV4_COMPAT(INET6_ATON('::192.0.2.9')) AS compat_val, IS_IPV4_MAPPED(INET6_ATON('::ffff:192.0.2.9')) AS mapped_val, IS_IPV4_COMPAT(INET6_ATON('::1')) AS loopback_val, IS_IPV4_COMPAT(INET6_ATON('::2')) AS low_val")],
  ["IP leading zeros and compression", steps(
    "SELECT INET_ATON('1..3.4') AS missing_octet, IS_IPV4('001.002.003.004') AS padded, IS_IPV4('0001.2.3.4') AS excessive, INET6_NTOA(INET6_ATON('::ffff:001.002.003.004')) AS embedded_addr, INET6_NTOA(INET6_ATON('2001:0:1:2:3:4:5:6')) AS compressed")],
  ["IP invalid conversion warnings", steps(
    "SELECT INET_ATON('bad') AS v4, INET6_ATON('bad') AS v6, INET6_NTOA(X'01') AS bad_bytes, INET_NTOA(-1) AS negative_addr", "SHOW WARNINGS")],
  ["UUID accepted representations", steps(
    `SELECT IS_UUID('${uuid}') AS canonical, IS_UUID('${compact}') AS compact_id, IS_UUID('{${uuid}}') AS braced, IS_UUID('{${compact}}') AS invalid_braces, IS_UUID(' ${uuid}') AS leading_space, IS_UUID(NULL) AS null_id`)],
  ["UUID binary swap order", steps(
    `SELECT HEX(UUID_TO_BIN('${uuid}')) AS standard, HEX(UUID_TO_BIN('${uuid}',1)) AS reordered, HEX(UUID_TO_BIN('${uuid}',2)) AS nonzero, HEX(UUID_TO_BIN('${uuid}',NULL)) AS null_flag, BIN_TO_UUID(UUID_TO_BIN('${uuid}',1),1) AS restored`)],
  ["UUID and IP binary storage", steps(
    "CREATE TABLE net_ids (id BINARY(16), addr VARBINARY(16))",
    `INSERT INTO net_ids VALUES (UUID_TO_BIN('${uuid}',1),INET6_ATON('2001:db8::1')), (NULL,NULL)`,
    "SELECT BIN_TO_UUID(id,1) AS id_text, INET6_NTOA(addr) AS ip_text FROM net_ids ORDER BY id IS NULL",
    "DROP TABLE net_ids")],
  ["UUID and IP parameter binding", [{sql:"SELECT BIN_TO_UUID(UUID_TO_BIN(?,?),?) AS restored, INET6_NTOA(?) AS addr",params:[uuid,1,1,Buffer.from([1,2,3,4])]}]],
  ["UUID and IP charset metadata",steps(
    `SELECT CHARSET(UUID_TO_BIN('${uuid}')) AS bin_cs, COERCIBILITY(BIN_TO_UUID(NULL)) AS id_coercibility, CHARSET(INET6_ATON('::1')) AS addr_cs, COERCIBILITY(INET_NTOA(1)) AS addr_coercibility`)],
);
export const networkErrors = [];
for (const [expr,errno] of [
  ["UUID(1)",1582], ["UUID_SHORT(1)",1582],
  ["UUID_TO_BIN('bad')",1411], ["BIN_TO_UUID(X'FF')",1411], ["IS_UUID()",1582], ["INET_ATON(1,2)",1582],
]) {
  const name = "invalid argument " + expr;
  networkCases.push([name,steps("SELECT "+expr+" AS bad_arg")]);
  networkErrors.push([name,errno]);
}
networkCases.push(
  ["UUID defaults generated per row", steps(
    "CREATE TABLE uuid_default (id INT PRIMARY KEY, u CHAR(36) DEFAULT (UUID()))",
    "INSERT INTO uuid_default(id) VALUES (1),(2)",
    "SELECT COUNT(DISTINCT u) AS distinct_ids FROM uuid_default",
    "DROP TABLE uuid_default")],
);
for (const [name, sql, errno] of [
  ["UUID forbidden in generated columns", "CREATE TABLE uu (a INT, b CHAR(36) AS (UUID()))", 3763],
  ["UUID_SHORT forbidden in column checks", "CREATE TABLE uc (a INT CHECK(UUID_SHORT()>0))", 3814],
  ["UUID forbidden in table checks", "CREATE TABLE ut (a INT, CHECK(IS_UUID(UUID())))", 3814],
]) {
  networkCases.push([name, steps(sql)]);
  networkErrors.push([name, errno]);
}
