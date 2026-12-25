const steps = (...sql) => sql.map(sql=>({sql}));
const ny = "America/New_York";
const rows = "SELECT id,ts,UNIX_TIMESTAMP(ts) AS instant FROM named_stamps ORDER BY id";
export const namedZoneCases = [
  ["named session zone",steps("SET time_zone='America/New_York'","SELECT @@session.time_zone AS zone_name,@@global.time_zone AS global_zone")],
  ["seasonal offsets",steps("SELECT FROM_UNIXTIME(1704067200) AS winter,FROM_UNIXTIME(1719792000) AS summer")],
  ["strict skipped timestamp",steps("CREATE TABLE named_stamps(id INT PRIMARY KEY,ts TIMESTAMP(6))","INSERT INTO named_stamps VALUES(1,'2024-03-10 02:15:00.123456')")],
  ["repeated timestamp instants",steps("INSERT INTO named_stamps VALUES(1,'2024-11-03 01:30:00'),(2,'2024-11-03 06:30:00+00:00'),(3,'2024-11-03 01:30:00-05:00')", rows)],
  ["stored instants in UTC",steps("SET time_zone='UTC'",rows)],
  ["stored instants in Kathmandu",steps("SET time_zone='Asia/Kathmandu'",rows,"DROP TABLE named_stamps")],
  ["half hour daylight transition",steps("SELECT CONVERT_TZ('2024-10-06 02:15:00','Australia/Lord_Howe','UTC') AS skipped, CONVERT_TZ('2024-04-07 01:45:00','Australia/Lord_Howe','UTC') AS repeated")],
  ["named zones case insensitive",steps("SELECT CONVERT_TZ('2024-07-01 12:00:00','america/new_york','europe/berlin') AS local_value")],
  ["named seasonal offsets across regions", steps("SELECT CONVERT_TZ('2024-03-20 12:00:00','Europe/Berlin','America/New_York') AS value_one,CONVERT_TZ('2024-04-20 12:00:00','Europe/Berlin','America/New_York') AS value_two")],
  ["non integral historical displacement", steps("SELECT CONVERT_TZ('1985-01-01 00:00:00','UTC','Asia/Kathmandu') AS older, CONVERT_TZ('1987-01-01 00:00:00','UTC','Asia/Kathmandu') AS newer")],
  ["named zone global default",steps("SET GLOBAL time_zone='Asia/Tokyo'", "SET time_zone=DEFAULT","SELECT @@time_zone AS z,FROM_UNIXTIME(1) AS local_value","SET GLOBAL time_zone=DEFAULT","SET time_zone=DEFAULT")],
];
for (const stamp of ["2024-03-10 01:59:59.999999","2024-03-10 02:15:00.123456","2024-03-10 03:00:00","2024-11-03 01:30:00.000000","2024-11-03 02:00:00"]) {
  namedZoneCases.push(["New York transition "+stamp,steps(
    "SET time_zone='America/New_York'",
    `SELECT UNIX_TIMESTAMP('${stamp}') AS epoch_value, CONVERT_TZ('${stamp}','${ny}','UTC') AS utc_value`,
    "SET time_zone=DEFAULT")]);
}
export const namedZoneErrors = [["strict skipped timestamp",1292]];
