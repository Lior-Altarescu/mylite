const steps = (...sql) => sql.map(sql=>({sql}));
const zone = "SELECT @@session.time_zone AS session_zone,@@global.time_zone AS global_zone,@@system_time_zone AS system_zone";
const read = "SELECT id,d,ts,UNIX_TIMESTAMP(d) AS local_epoch,UNIX_TIMESTAMP(ts) AS instant_epoch,CONVERT_TZ(d,'+05:30','+00:00') AS converted FROM zone_stamps ORDER BY id";
export const zoneCases = [
  ["short session offset",steps("SET time_zone='+5:30'",zone)],
  ["negative zero offset",steps("SET @@session.time_zone='-00:00'",zone)],
  ["short minutes",steps("SET SESSION time_zone='+00:5'",zone)],
  ["western offset boundary",steps("SET time_zone='-13:59'",zone)],
  ["eastern offset boundary",steps("SET time_zone='+14:00'",zone)],
  ["lowercase system zone",steps("SET time_zone='system'",zone)],
  ["epoch at offset",steps("SET time_zone='+05:30'",
    "SELECT UNIX_TIMESTAMP('1970-01-01 05:30:00.500') AS epoch_start, UNIX_TIMESTAMP('1970-01-01 05:30:01.100') AS after_start, FROM_UNIXTIME(0) AS local_start")],
  ["formatted epoch",steps("SELECT FROM_UNIXTIME(1.234,'%Y/%m/%d %H:%i:%s.%f') AS formatted,FROM_UNIXTIME(0.9999999) AS rollover")],
  ["explicit displacement in columns",steps(
    "CREATE TABLE zone_stamps(id INT PRIMARY KEY,d DATETIME(3),ts TIMESTAMP(3))",
    "INSERT INTO zone_stamps VALUES (1,'2020-01-01 12:00:00+02:00','2020-01-01 12:00:00+02:00'),(2,'2020-01-01 12:00:00.123456-03:30','2020-01-01 12:00:00.123456-03:30'),(3,'2020-01-01T12:00:00-13:59','2020-01-01T12:00:00-13:59')",read)],
  ["switch session after insert",steps("SET time_zone='-03:30'",read,"SET time_zone='+00:00'",read)],
  ["outside epoch conversion",steps("SELECT CONVERT_TZ('1970-01-01 00:00:00.5000','+00:00','+01:00') AS epoch_first,CONVERT_TZ('1969-12-31 23:00:01','-01:00','+02:00') AS crossing,CONVERT_TZ('1970-01-01 00:00:01','+00:00','-01:00') AS previous_day")],
  ["unknown conversion zones",steps("SELECT CONVERT_TZ('2021-01-01','+00:00','Unknown/Zone') AS missing,CONVERT_TZ('2021-01-01','-14:00','+00:00') AS invalid_zone,FROM_UNIXTIME(NULL) AS no_epoch,UNIX_TIMESTAMP(NULL) AS no_date")],
  ["numeric and text epochs",steps("SELECT FROM_UNIXTIME('1.2') AS string_epoch, FROM_UNIXTIME(1.25) AS decimal_epoch, FROM_UNIXTIME(-1) AS negative_epoch, UNIX_TIMESTAMP(20240101000000) AS compact_date")],
];
for (const value of ["1969-12-31 23:59:59","1970-01-01 00:00:00","1970-01-01 00:00:01.0","2001-02-03 04:05:06.1234","2038-01-19 03:14:08","3001-01-18 23:59:59.999999","3001-01-19 00:00:00","9999-12-31 23:59:59"]) {
  zoneCases.push(["epoch "+value,steps(`SELECT UNIX_TIMESTAMP('${value}') AS seconds_value, CONVERT_TZ('${value}','+00:00','+05:30') AS displaced`)]);
}
zoneCases.push(["64 bit epoch boundary",steps("SELECT FROM_UNIXTIME(2147483648) AS after_2038,FROM_UNIXTIME(32536771199.999999) AS epoch_last,FROM_UNIXTIME(32536771200) AS beyond")]);
export const zoneErrors = [];
for (const bad of ["-14:00","+14:01","+01:60","Unknown/Zone"]) {
  const label = "invalid session zone "+bad;
  zoneCases.push([label,steps(`SET time_zone='${bad}'`)]);
  zoneErrors.push([label,1298]);
}
for (const bad of ["-00:00","+1:00","+14:01"]) {
  const label = "invalid datetime displacement "+bad;
  zoneCases.push([label,steps(`INSERT INTO zone_stamps(id,d) VALUES(4,'2020-01-01 12:00:00${bad}')`)]);
  zoneErrors.push([label,1292]);
}
zoneCases.push(["zone restore",steps(zone,"DROP TABLE zone_stamps","SET time_zone=DEFAULT",zone)]);

for (const [sql,errno] of [
  ["SET GLOBAL time_zone='+14:01'",1298],
  ["SET GLOBAL time_zone=NULL",1231],
  ["SET GLOBAL time_zone=123",1232],
  ["SET SESSION time_zone=NULL",1231],
  ["SET SESSION time_zone=123",1232],
  ["SET GLOBAL system_time_zone='X'",1238],
  ["SET SESSION system_time_zone='X'",1238],
  ["SELECT @@session.system_time_zone AS sys",1238],
  ["SET GLOBAL time_zone='DEFAULT'",1298],
]) {
  zoneCases.push([sql,steps(sql)]);
  zoneErrors.push([sql,errno]);
}
zoneCases.push(["time zone default scope",steps(
  "SET GLOBAL time_zone='+02:00'", "SET time_zone=DEFAULT",zone,
  "SET GLOBAL time_zone=DEFAULT",zone,"SET time_zone=SYSTEM",zone)]);

const weekDates = ["2020-12-31", "2021-01-01", "2023-12-31", "2024-01-01", "2024-02-29", "2024-12-31", "2025-01-01"];
for (let mode = 0; mode <= 7; mode++) {
  const fields = weekDates.flatMap((date, index) => [
    `WEEK('${date}',${mode}) AS week_${mode}_${index}`,
    `YEARWEEK('${date}',${mode}) AS yearweek_${mode}_${index}`,
  ]);
  zoneCases.push([`week functions mode ${mode}`, steps(`SELECT ${fields.join(",")}`)]);
}
zoneCases.push(["week functions omitted, null and wrapped modes", steps(
  "SELECT WEEK('2021-01-01') AS week_default, WEEKOFYEAR('2021-01-01') AS week_of_year, YEARWEEK('2021-01-01') AS yearweek_default, " +
  "WEEK(NULL,0) AS week_null, WEEKOFYEAR(NULL) AS week_of_year_null, YEARWEEK(NULL,0) AS yearweek_null, " +
  "WEEK('2021-01-01',8) AS week_wrap_8, WEEK('2021-01-01',-1) AS week_wrap_neg, " +
  "YEARWEEK('2021-01-01',8) AS yearweek_wrap_8, YEARWEEK('2021-01-01',-1) AS yearweek_wrap_neg")]);
zoneCases.push(["default week format session and global lifecycle", steps(
  "SET SESSION default_week_format=3",
  "SELECT @@session.default_week_format AS session_format, WEEK('2021-01-01') AS week_omitted, WEEK('2021-01-01',NULL) AS week_explicit_null, YEARWEEK('2021-01-01') AS yearweek_omitted",
  "SET SESSION default_week_format=8", "SHOW WARNINGS",
  "SELECT @@session.default_week_format AS session_format, WEEK('2021-01-01') AS week_omitted",
  "SET GLOBAL default_week_format=4",
  "SET SESSION default_week_format=DEFAULT",
  "SELECT @@global.default_week_format AS global_format, @@session.default_week_format AS session_format, WEEK('2021-01-01') AS week_omitted",
  "SET GLOBAL default_week_format=DEFAULT",
  "SET SESSION default_week_format=DEFAULT",
  "SELECT @@global.default_week_format AS global_restored, @@session.default_week_format AS session_restored")]);
const weekFormats = ["U","u","V","X","v","x"];
const formatted = ["2020-12-31","2021-01-01","2021-01-03","2024-12-31"].flatMap((d,i) =>
  weekFormats.map((f,j) => `DATE_FORMAT('${d}','%${f}') AS formatted_${i}_${j}`));
zoneCases.push(["date format week tokens around new year", steps("SELECT " + formatted.join(","))]);
zoneCases.push(["week mode lower bound", steps(
  "SET default_week_format=-1","SHOW WARNINGS","SELECT @@default_week_format AS clipped",
  "SET default_week_format=DEFAULT")]);
zoneCases.push(["numeric week inputs", steps(
  "SELECT WEEK(20210101) AS numeric_date, WEEK('2021-01-01',3.5) AS rounded_mode, YEARWEEK('2021-01-01',NULL) AS null_mode")]);
for (const [name,sql,errno] of [
  ["week format quoted integer","SET default_week_format='3'",1232],
  ["week of year requires date","SELECT WEEKOFYEAR() AS missing_date",1582],
]) {
  zoneCases.push([name,steps(sql)]);
  zoneErrors.push([name,errno]);
}
zoneCases.push(["week modes across server versions", steps(
  "SELECT WEEK('2024-06-21',NULL) AS null_week, YEARWEEK('2024-06-21',NULL) AS null_yearweek, " +
  "WEEK('2020-12-31',-2) AS negative_week, YEARWEEK('2020-01-01',-2) AS negative_yearweek, " +
  "WEEK('2021-01-01',11) AS high_mode, YEARWEEK('2021-01-01',2147483648) AS signed_mode")]);

zoneCases.push(["day number conversions and round trips", steps(
  "SELECT TO_DAYS('0000-01-01') AS days_year_zero_start, TO_SECONDS('0000-01-01') AS seconds_year_zero_start, " +
  "TO_DAYS('0000-02-28') AS days_year_zero_feb, TO_SECONDS('0000-02-28') AS seconds_year_zero_feb, " +
  "TO_DAYS('0000-03-01') AS days_year_zero_mar, TO_SECONDS('0000-03-01') AS seconds_year_zero_mar, " +
  "TO_DAYS('0001-01-01') AS days_year_one_start, TO_SECONDS('0001-01-01') AS seconds_year_one_start, " +
  "TO_DAYS('0000-12-31') AS days_year_zero_end, TO_SECONDS('0000-12-31') AS seconds_year_zero_end, " +
  "TO_DAYS('2000-02-29 23:59:59.999999') AS days_leap_fraction, TO_SECONDS('2000-02-29 23:59:59.999999') AS seconds_leap_fraction, " +
  "TO_DAYS(950501) AS days_compact, TO_SECONDS(950501) AS seconds_compact, " +
  "TO_DAYS('2024-03-01 12:34:56.789123') AS days_fractional, TO_SECONDS('2024-03-01 12:34:56.789123') AS seconds_fractional, " +
  "TO_DAYS(NULL) AS days_null, TO_SECONDS(NULL) AS seconds_null")]);
zoneCases.push(["from days boundaries and numeric coercion", steps(
  "SELECT FROM_DAYS(0) AS day_zero, FROM_DAYS(-1) AS day_negative, FROM_DAYS(365) AS day_365, FROM_DAYS(366) AS day_366, " +
  "FROM_DAYS(3652424) AS day_max, FROM_DAYS(4294967296) AS day_wrapped, FROM_DAYS(738156.5) AS day_fraction_numeric, " +
  "FROM_DAYS(NULL) AS day_null, FROM_DAYS(TO_DAYS('2000-02-29')) AS roundtrip_leap, " +
  "FROM_DAYS(TO_DAYS('2024-03-01')) AS roundtrip_modern, " +
  "TO_DAYS(FROM_DAYS(366)) AS roundtrip_year_one_days, TO_SECONDS(FROM_DAYS(366)) AS roundtrip_year_one_seconds")]);
zoneCases.push(["maketime valid decimal and negative values", steps(
  "SELECT MAKETIME(1,2,3) AS ordinary_time, MAKETIME(-25,59,59.123) AS negative_fraction, " +
  "MAKETIME(0,0,0.9999999) AS rounded_fraction, MAKETIME(1,1,59.9999999) AS carry_fraction, " +
  "MAKETIME(1,1,'3.5') AS string_seconds, MAKETIME(NULL,1,1) AS null_hour")]);
zoneCases.push(["maketime invalid minute and second values", steps(
  "SELECT MAKETIME(1,60,1) AS minute_sixty, MAKETIME(1,-1,1) AS minute_negative, " +
  "MAKETIME(1,1,-1) AS second_negative, MAKETIME(1,1,60) AS second_sixty")]);
zoneCases.push(["maketime saturation with warnings", steps(
  "SELECT MAKETIME(900,2,3) AS positive_saturation, MAKETIME(-900,2,3.4) AS negative_saturation, MAKETIME(838,59,59.1) AS upper_fraction_saturation",
  "SHOW WARNINGS")]);
zoneCases.push(["sec to time valid numeric and string values", steps(
  "SELECT SEC_TO_TIME(1.200) AS positive_fraction, SEC_TO_TIME(-123.1) AS negative_fraction, " +
  "SEC_TO_TIME('3661') AS numeric_string, SEC_TO_TIME('3.45') AS decimal_string, " +
  "SEC_TO_TIME(59.9999999) AS rounded_minute, SEC_TO_TIME(NULL) AS null_seconds")]);
zoneCases.push(["sec to time saturation and invalid string", steps(
  "SELECT SEC_TO_TIME(3020399.1) AS near_limit, SEC_TO_TIME(3020400) AS at_limit, " +
  "SEC_TO_TIME(-4000000.234) AS negative_saturation, SEC_TO_TIME('bad') AS invalid_string",
  "SHOW WARNINGS")]);
for (const [name, sql, errno] of [
  ["maketime arity", "SELECT MAKETIME(1,2) AS bad_maketime_arity", 1582],
  ["sec to time arity", "SELECT SEC_TO_TIME() AS bad_sec_to_time_arity", 1582],
]) {
  zoneCases.push([name, steps(sql)]);
  zoneErrors.push([name, errno]);
}
zoneCases.push(["timediff ordinary and fractional values", steps(
  "SELECT TIMEDIFF('01:00:00','02:03:04') AS negative_difference, TIMEDIFF('01:00:00.1','02:03:04.23') AS fractional_difference, " +
  "TIMEDIFF('2024-03-01 00:00:00.123','2024-02-28 23:59:59.999') AS datetime_difference, TIMEDIFF(10000,1) AS numeric_difference")]);
zoneCases.push(["timediff clipped, null and invalid values", steps(
  "SELECT TIMEDIFF('2024-01-01 00:00:00','2023-01-01 00:00:00') AS clipped_year, TIMEDIFF('838:59:59','-00:00:02') AS clipped_time, " +
  "TIMEDIFF('2024-01-01 01:00:00','00:00:01') AS mixed_types, TIMEDIFF('bad','01:00:00') AS invalid_time",
  "SHOW WARNINGS")]);
zoneCases.push(["addtime and subtime ordinary datetime fractional values", steps(
  "SELECT ADDTIME('23:59:59','00:00:02') AS add_across_day, ADDTIME('23:59:59.500','00:00:00.1') AS add_fraction, " +
  "ADDTIME('23:59:59.500','00:00:00.5') AS add_fraction_carry, ADDTIME('2024-02-28 23:59:59','00:00:01') AS add_leap_day, " +
  "SUBTIME('2024-01-01 00:00:00.00','00:00:00.001') AS subtract_fraction, SUBTIME('-12:34:56','1 00:00:00') AS subtract_negative")]);
zoneCases.push(["addtime subtime clipped and invalid values", steps(
  "SELECT ADDTIME('838:59:59','00:00:02') AS add_clipped, SUBTIME('-838:59:59','00:00:02') AS subtract_clipped, " +
  "ADDTIME('bad','00:00:01') AS invalid_left, ADDTIME('12:00:00','bad') AS invalid_right, " +
  "ADDTIME('9999-12-31 23:59:59','00:00:01') AS datetime_overflow, ADDTIME(NULL,'01:00:00') AS null_input",
  "SHOW WARNINGS")]);
for (const [name, sql] of [
  ["timediff arity", "SELECT TIMEDIFF('12:00:00') AS bad_timediff_arity"],
  ["subtime arity", "SELECT SUBTIME(1) AS bad_subtime_arity"],
]) {
  zoneCases.push([name, steps(sql)]);
  zoneErrors.push([name, 1582]);
}
zoneCases.push(["time format valid and escaped directives", steps(
  "SELECT TIME_FORMAT('25:03:04.567','%H %k %h %I %l %p %r %T %i %S %s %f %% %q %') AS broad_time_format, " +
  "TIME_FORMAT('-25:03:04.567','abc %T %r %f') AS negative_format, TIME_FORMAT('-00:00:01','literal') AS literal_format, " +
  "TIME_FORMAT('01:02:03','%Y-%m-%d %H:%i:%s') AS mixed_directives, TIME_FORMAT(123456,'%r') AS numeric_time")]);
zoneCases.push(["time format null and invalid formats", steps(
  "SELECT TIME_FORMAT('01:02:03','%a') AS unsupported_weekday, TIME_FORMAT('01:02:03','%W') AS unsupported_week, " +
  "TIME_FORMAT('01:02:03','%j') AS unsupported_day_of_year, TIME_FORMAT('01:02:03','%D') AS unsupported_ordinal, " +
  "TIME_FORMAT('01:02:03','%U') AS unsupported_week_number, TIME_FORMAT('01:02:03','') AS empty_format, " +
  "TIME_FORMAT(NULL,'%H') AS null_value, TIME_FORMAT('12:00:00',NULL) AS null_format")]);
zoneCases.push(["time format invalid input and saturation", steps(
  "SELECT TIME_FORMAT('bad','%T') AS invalid_time, TIME_FORMAT('2024-01-01 12:34:56','%T') AS datetime_time, " +
  "TIME_FORMAT('838:59:59','%T') AS at_limit, TIME_FORMAT('839:00:00','%T') AS over_limit",
  "SHOW WARNINGS")]);
zoneCases.push(["time format datetime fallback and signed clipping", steps(
  "SELECT TIME_FORMAT('900:01:02','%T') AS date_like, TIME_FORMAT('999:13:31','%T') AS invalid_month, " +
  "TIME_FORMAT('-839:00:00','%T') AS negative_time, TIME_FORMAT('12:60:00','%T') AS invalid_minutes",
  "SHOW WARNINGS")]);
zoneCases.push(["date format valid null and escape directives", steps(
  "SELECT DATE_FORMAT('2024-02-29','%q|%%|%') AS escapes, DATE_FORMAT('2024-02-29','%Y-%m-%d') AS mixed_directives, " +
  "DATE_FORMAT('2024-02-29','') AS empty_format, DATE_FORMAT('2024-02-29','%T') AS time_directive, " +
  "DATE_FORMAT(NULL,'%Y') AS null_value, TIME_FORMAT('12:00:00','%H:%i:%s') AS clock_directives")]);
zoneCases.push(["date format invalid dates", steps(
  "SELECT DATE_FORMAT('bad','%Y') AS invalid_date, DATE_FORMAT('0000-00-00','%Y-%m-%d') AS zero_date",
  "SHOW WARNINGS")]);
for (const [name, sql] of [
  ["time format arity", "SELECT TIME_FORMAT('00:00:00') AS bad_time_format_arity"],
  ["date format arity", "SELECT DATE_FORMAT('2024-02-29') AS bad_date_format_arity"],
]) {
  zoneCases.push([name, steps(sql)]);
  zoneErrors.push([name, 1582]);
}
zoneCases.push(["period arithmetic valid values", steps(
  "SELECT PERIOD_ADD(202312,1) AS add_year_boundary, PERIOD_DIFF(202401,202312) AS diff_year_boundary, " +
  "PERIOD_ADD(6912,1) AS add_short_year_rollover, PERIOD_ADD(7001,-1) AS add_short_year_back, " +
  "PERIOD_ADD(1,0) AS add_two_digit_year, PERIOD_ADD(10001,-1) AS add_five_digit_period_back, " +
  "PERIOD_ADD(10001,-1200) AS add_back_to_zero, PERIOD_DIFF(6901,7001) AS diff_short_years, " +
  "PERIOD_ADD(202301.5,1.5) AS add_numeric_decimals, PERIOD_ADD('202301.5','1.5') AS add_string_decimals",
  "SHOW WARNINGS")]);
zoneCases.push(["period arithmetic nulls", steps(
  "SELECT PERIOD_ADD(202401,NULL) AS add_null_offset, PERIOD_DIFF(NULL,202312) AS diff_null_left, PERIOD_DIFF(202312,NULL) AS diff_null_right")]);
for (const [name, sql, errno] of [
  ["period add zero", "SELECT PERIOD_ADD(0,1) AS bad_period_add_zero", 1210],
  ["period add month zero", "SELECT PERIOD_ADD(202300,1) AS bad_period_add_month_zero", 1210],
  ["period add month thirteen", "SELECT PERIOD_ADD(202313,1) AS bad_period_add_month_thirteen", 1210],
  ["period add negative", "SELECT PERIOD_ADD(-1,1) AS bad_period_add_negative", 1210],
  ["period diff zero", "SELECT PERIOD_DIFF(0,202312) AS bad_period_diff_zero", 1210],
  ["period diff invalid month", "SELECT PERIOD_DIFF(201212,201213) AS bad_period_diff_month", 1210],
  ["period add arity", "SELECT PERIOD_ADD(202401) AS bad_period_add_arity", 1582],
  ["period diff arity", "SELECT PERIOD_DIFF() AS bad_period_diff_arity", 1582],
]) {
  const label = "invalid " + name;
  zoneCases.push([label, steps(sql)]);
  zoneErrors.push([label, errno]);
}
for (const expression of [
  "TO_DAYS('0000-00-00')", "TO_DAYS('0000-02-29')", "TO_DAYS('bad')",
  "TO_SECONDS('2020-02-31')", "TO_SECONDS(0)", "FROM_DAYS(3652425)",
  "FROM_DAYS(-1)", "FROM_DAYS('738156.5')", "FROM_DAYS('1234xyz')",
  "WEEK('bad')", "WEEK('2021-01-01','3.5')"
]) {
  zoneCases.push(["calendar diagnostics " + expression, steps(
    "SELECT " + expression + " AS converted", "SHOW WARNINGS")]);
}
zoneCases.push(["day conversion short years",steps(
  "SELECT TO_DAYS(101) AS short_number, TO_DAYS('23-01-01') AS short_text, TO_DAYS(700101) AS pivot_year, TO_DAYS('0010-01-01') AS early_date, TO_DAYS('9999-12-31') AS last_date")]);
for (const func of ["TO_DAYS","TO_SECONDS","FROM_DAYS"]) {
  const name = "missing argument for " + func;
  zoneCases.push([name, steps("SELECT " + func + "() AS missing_argument")]);
  zoneErrors.push([name,1582]);
}
zoneCases.push(["period arithmetic outside the date range", steps(
  "SELECT PERIOD_ADD(999912,1) AS extended_year, PERIOD_ADD(10001,-1199) AS early_year, " +
  "PERIOD_ADD(202401,4294967296) AS large_offset, PERIOD_DIFF(123456789012,202401) AS large_diff, " +
  "PERIOD_ADD(0,NULL) AS null_before_validation, PERIOD_DIFF(201213,NULL) AS null_difference")]);
zoneCases.push(["make date ordinal and short years", steps(
  "SELECT MAKEDATE(2020,60) AS leap_day, MAKEDATE(2021,366) AS next_year, MAKEDATE(0,1) AS year_zero, " +
  "MAKEDATE(69,1) AS last_modern, MAKEDATE(70,1) AS first_old, MAKEDATE(100,1) AS year_one_hundred, " +
  "MAKEDATE(9999,365) AS last_date, MAKEDATE(2020.5,1.5) AS rounded_date")]);
zoneCases.push(["make date rejected ranges", steps(
  "SELECT MAKEDATE(-1,1) AS negative_year, MAKEDATE(10000,1) AS large_year, MAKEDATE(2021,0) AS day_zero, " +
  "MAKEDATE(2021,-1) AS negative_day, MAKEDATE(9999,366) AS beyond, MAKEDATE(2000,4294967296) AS large_day, " +
  "MAKEDATE(NULL,1) AS null_year, MAKEDATE(2024,NULL) AS null_day", "SHOW WARNINGS")]);
zoneCases.push(["make date missing day", steps("SELECT MAKEDATE(2020) AS missing_day")]);
zoneErrors.push(["make date missing day",1582]);
zoneCases.push(["time to seconds input forms",steps(
  "SELECT TIME_TO_SEC('-12:34:56.789') AS negative_time, TIME_TO_SEC('12:34') AS short_time, " +
  "TIME_TO_SEC('2020-01-01 12:34:56.123') AS datetime_value, TIME_TO_SEC(123456) AS numeric_time, " +
  "TIME_TO_SEC('1 02:03:04') AS day_prefix, TIME_TO_SEC(NULL) AS null_time, TIME_TO_SEC('00:00:59.9999999') AS rounded")]);
for (const value of ["bad","12:60:00","839:00:00","-839:00:00","838:59:59.9"]) {
  zoneCases.push(["time to seconds diagnostics "+value,steps(
    `SELECT TIME_TO_SEC('${value}') AS converted`, "SHOW WARNINGS")]);
}
zoneCases.push(["time conversion negative zero",steps(
  "SELECT SEC_TO_TIME(-0.0000001) AS negative_zero, SEC_TO_TIME('12x') AS partial_value", "SHOW WARNINGS")]);
zoneCases.push(["time to seconds missing argument",steps("SELECT TIME_TO_SEC() AS missing_time")]);
zoneErrors.push(["time to seconds missing argument",1582]);
zoneCases.push(["time arithmetic date-only strings",steps(
  "SELECT TIMEDIFF('2024-01-01','2023-12-30') AS day_difference, ADDTIME('2024-01-01','00:00:01') AS date_plus, ADDTIME('12:00:00','2024-01-01 00:00:00') AS mixed_add",
  "SHOW WARNINGS")]);
zoneCases.push(["time difference fraction and clipping",steps(
  "SELECT TIMEDIFF('838:59:59.00','-00:00:00.1') AS clipped, TIMEDIFF('10:00:00.0','10:00:00.000') AS exact_zero, TIMEDIFF('01:00:00.001','01:00:00.999') AS negative_fraction",
  "SHOW WARNINGS")]);
zoneCases.push(["temporal arithmetic typed source columns",steps(
  "CREATE TABLE calendar_math(d DATE,dt DATETIME(3),x TIME(2),y TIME,z VARCHAR(40))",
  "INSERT INTO calendar_math VALUES ('2024-02-28','2024-02-28 23:59:59.100','02:00:00.20','01:00:00','02:00:00')",
  "SELECT TIMEDIFF(d,d) AS same_date,TIMEDIFF(dt,d) AS mixed_date,TIMEDIFF(x,y) AS time_diff,TIMEDIFF(z,y) AS text_diff,ADDTIME(dt,x) AS leap_day,ADDTIME(d,y) AS from_date,ADDTIME(x,y) AS sum_time,ADDTIME(x,z) AS text_delta,SUBTIME(y,dt) AS mixed_sub FROM calendar_math",
  "DROP TABLE calendar_math")]);
zoneCases.push(["incomplete date formatting",steps(
  "SELECT DATE_FORMAT('2024-01-00','%Y-%m-%d %D %j %W %M') AS no_day, DATE_FORMAT('2024-00-15','%Y-%m-%d %D %j %W') AS no_month, DATE_FORMAT('2024-00-15','%M') AS absent_name",
  "SHOW WARNINGS")]);
zoneCases.push(["formatted dates and hour cycles",steps(
  "SELECT DATE_FORMAT(950501,'%Y%m%d') AS short_year, DATE_FORMAT('2024-02-29 13:01:02.1234567','%Y-%m-%d %T.%f') AS microseconds, " +
  "DATE_FORMAT('2024-02-29','%a %b %c %D %e %j %M %W %w %y') AS names, " +
  "TIME_FORMAT('36:00:00','%r %p') AS elapsed, TIME_FORMAT('00:00:00','%H %h %l %p') AS midnight, TIME_FORMAT('-01:00:00','') AS negative_empty")]);
