// Partition 1 contains peers and a NULL value. Partition 2 is a singleton.
const frame = (bounds, order = "id") => `PARTITION BY grp ORDER BY ${order} ${bounds}`;
const select = (functions, spec) =>
  "SELECT id," + functions.map((fn,i) => `${fn} OVER(${spec}) AS v${i}`).join(",") +
  " FROM frame_rows ORDER BY id";
const counts = ["COUNT(*)","COUNT(n)","MIN(n)","MAX(n)"];
const values = ["FIRST_VALUE(n)","LAST_VALUE(n)"];
const errors = [
  ["ROWS BETWEEN UNBOUNDED FOLLOWING AND UNBOUNDED FOLLOWING",3584],
  ["ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED PRECEDING",3585],
  ["ROWS BETWEEN CURRENT ROW AND 1 PRECEDING",3586],
  ["ROWS BETWEEN 1 FOLLOWING AND CURRENT ROW",3586],
  ["ROWS BETWEEN 1 FOLLOWING AND 1 PRECEDING",3586],
  ["ROWS 1 FOLLOWING",1064],
  ["GROUPS CURRENT ROW",1235],
  ["ROWS 1.2 PRECEDING",3586],
];
const boundSql = select(["COUNT(*)"],frame("ROWS BETWEEN ? PRECEDING AND ? FOLLOWING"));
const named = (definitions, over = "w1") => ({
  sql: `SELECT id, COUNT(*) OVER ${over} AS c FROM frame_rows` +
       (definitions ? " WINDOW " + definitions : "") + " ORDER BY id"
});
const sharedSql = "SELECT id,COUNT(*) OVER w1 AS c,FIRST_VALUE(n) OVER w1 AS f," +
  "LAST_VALUE(n) OVER w2 AS l FROM frame_rows WHERE id>? " +
  "WINDOW w2 AS (w0 ROWS BETWEEN CURRENT ROW AND ? FOLLOWING)," +
  "w1 AS (w0 ROWS ? PRECEDING),w0 AS (PARTITION BY grp ORDER BY id) ORDER BY id";
const manyWindows = (count, shared) => ({
  sql:"SELECT " + Array.from({length:count}, (_,i) =>
    "COUNT(*) OVER " + (shared ? "w1" : "()") + " AS c" + i).join(",") +
    " FROM frame_rows WHERE id=1" + (shared ? " WINDOW w1 AS ()" : "")
});
const namedCases = [
  ["window count boundary",[manyWindows(127,false),manyWindows(128,true)]],
  ["nonreserved window identifiers",[
    named("data AS (PARTITION BY grp)", "(data ORDER BY id)"),
    named("w1 AS (sorted ROWS 1 PRECEDING), sorted AS (ORDER BY id)"),
  ]],
  ["named window reuse", [
    {sql:"SELECT id,RANK() OVER w1 AS r,COUNT(*) OVER W1 AS c FROM frame_rows " +
      "WINDOW w1 AS (PARTITION BY grp ORDER BY k) ORDER BY id"},
    named("w1 AS (PARTITION BY grp ORDER BY id ROWS 1 PRECEDING)"),
  ]],
  ["named window inheritance", [
    named("w1 AS (w2 ROWS 1 PRECEDING),w2 AS (w3 ORDER BY id),w3 AS (PARTITION BY grp)"),
    named("w1 AS (PARTITION BY grp)", "(w1 ORDER BY id DESC ROWS 2 PRECEDING)"),
    named("w2 AS (PARTITION BY grp),w1 AS (w2 ORDER BY k)"),
  ]],
  ["named window parameters", [[0,1,2],[1,0,1]].map(params=>({sql:sharedSql,params}))],
];
const namedErrors = [
  ["too many inline windows",4086,manyWindows(128,false)],
  ["too many named windows",4086,named(Array.from({length:128},(_,i)=>"w"+i+" AS ()").join(","))],
  ["undefined window",3579,named("")],
  ["missing window parent",3579,named("w1 AS (),w2 AS (absent_w)")],
  ["duplicate window",3591,named("w1 AS (),W1 AS ()")],
  ["window cycle",3580,named("w1 AS (w2),w2 AS (w1)")],
  ["self referencing window",3580,named("w1 AS (w1)")],
  ["partition in child",3581,named("w1 AS (w2 PARTITION BY grp),w2 AS ()")],
  ["partition in inline child",3581,named("w1 AS ()","(w1 PARTITION BY grp)")],
  ["inherit framed window",3582,named("w1 AS (ORDER BY id ROWS 1 PRECEDING),w2 AS (w1)")],
  ["inline framed reference",3582,named("w1 AS (ORDER BY id ROWS 1 PRECEDING)","(w1)")],
  ["override window ordering",3583,named("w1 AS (w2 ORDER BY id),w2 AS (ORDER BY k)")],
  ["override inline ordering",3583,named("w1 AS (ORDER BY k)","(w1 ORDER BY id)")],
  ["unused window unknown column",1054,named("w1 AS (),w2 AS (ORDER BY absent_col)")],
];
const range = (key, bounds, params) => ({
  sql: "SELECT id,COUNT(*) OVER w AS c,MIN(id) OVER w AS lo,MAX(id) OVER w AS hi " +
    "FROM range_rows WINDOW w AS (" + (key ? "ORDER BY " + key : "") + " " + bounds + ") ORDER BY id",
  params,
});
const rangeCases = [
  ["range numeric peers", [
    {sql:"CREATE TABLE range_rows(id INT PRIMARY KEY,x DECIMAL(8,2),d DATE,dt DATETIME(6),t TIME,label VARCHAR(20))"},
    {sql:`INSERT INTO range_rows VALUES
      (1,NULL,NULL,NULL,NULL,'a'),(2,NULL,NULL,NULL,NULL,'b'),
      (3,-1.25,'2024-01-31','2024-02-28 23:59:59.999999','00:00:00','c'),
      (4,0,'2024-02-28','2024-02-29 00:00:00','00:00:30','d'),
      (5,0,'2024-02-29','2024-02-29 00:00:00','00:01:00','e'),
      (6,1.25,'2024-03-01','2024-02-29 00:00:00.000002','00:01:31','f'),
      (7,1.50,'2024-03-31','2024-03-01 00:00:00','24:00:00','g')`},
    range("x","RANGE 1.25 PRECEDING"),
    range("x DESC","RANGE BETWEEN 0.25 PRECEDING AND 1.25 FOLLOWING"),
    range("id","RANGE BETWEEN 1 FOLLOWING AND 2 FOLLOWING"),
  ]],
  ["range unbounded edge",[
    range("x","RANGE BETWEEN UNBOUNDED PRECEDING AND 1 FOLLOWING"),
    range("x DESC","RANGE BETWEEN 1 PRECEDING AND UNBOUNDED FOLLOWING"),
  ]],
  ["range numeric parameters", [0,0.25,1.25].map(x=>range("x","RANGE ? PRECEDING",[x]))],
  ["range calendar dates",[
    range("d","RANGE INTERVAL 1 DAY PRECEDING"),
    range("d DESC","RANGE BETWEEN INTERVAL 1 MONTH PRECEDING AND INTERVAL 1 MONTH FOLLOWING"),
    range("d","RANGE INTERVAL 24 HOUR PRECEDING"),
  ]],
  ["range subsecond",[
    range("dt","RANGE BETWEEN INTERVAL 1 MICROSECOND PRECEDING AND INTERVAL 2 MICROSECOND FOLLOWING"),
    range("dt DESC","RANGE INTERVAL 1 SECOND PRECEDING"),
  ]],
  ["range interval parameters",[1,30].map(n=>range("d","RANGE INTERVAL ? DAY PRECEDING",[n]))],
  ["range time", [range("t","RANGE INTERVAL 1 MINUTE PRECEDING")]],
  ["range inherited ordering", [
    {sql:"SELECT id, SUM(id) OVER (w RANGE 1.25 PRECEDING) AS total FROM range_rows WINDOW w AS (ORDER BY x) ORDER BY id"},
  ]],
];
const extraRanges = [
  ["derived range columns", [
    {sql:"SELECT id,COUNT(*) OVER (ORDER BY price RANGE 1.25 PRECEDING) AS c FROM (SELECT id,x AS price FROM range_rows) src ORDER BY id"},
    {sql:"WITH src AS (SELECT id,d FROM range_rows) SELECT id,COUNT(*) OVER (ORDER BY d RANGE INTERVAL 1 MONTH PRECEDING) AS c FROM src ORDER BY id"},
    {sql:"WITH src AS (SELECT id,d FROM range_rows WHERE id<0) SELECT id,COUNT(*) OVER (ORDER BY d RANGE INTERVAL 1 DAY PRECEDING) AS c FROM src ORDER BY id"},
  ]],
  ["range key precision", [
    {sql:"CREATE TABLE precise_ranges (id INT PRIMARY KEY,t TIME,n BIGINT UNSIGNED,a TIMESTAMP(6),f DOUBLE)"},
    {sql:`INSERT INTO precise_ranges VALUES
      (1,'-24:00:00',9007199254740992,'2024-03-01 00:00:00',-1.5),
      (2,'-00:30:00',9007199254740993,'2024-03-01 00:00:00.123456',0.5),
      (3,'00:30:00',9007199254740994,'2024-03-01 00:00:00.345678',1.0)`},
    {sql:`SELECT id,COUNT(*) OVER (ORDER BY n RANGE 1 PRECEDING) AS wide_n,
      COUNT(*) OVER (ORDER BY a RANGE INTERVAL 0.2 SECOND PRECEDING) AS timestamps,
      COUNT(*) OVER (ORDER BY t RANGE INTERVAL 1 HOUR PRECEDING) AS durations,
      COUNT(*) OVER (ORDER BY f RANGE 0.5 PRECEDING) AS floats FROM precise_ranges ORDER BY id`},
  ]],
];
const rangeErrors = [
  ["range type on empty input",3588,{sql:"SELECT COUNT(*) OVER (ORDER BY d RANGE 1 PRECEDING) AS c FROM range_rows WHERE id<0"}],
  ["negative day offset",3586,range("d","RANGE INTERVAL -1 DAY PRECEDING")],
  ["range missing ordering",3587,range("","RANGE 1 PRECEDING")],
  ["range multiple keys",3587,range("x,id","RANGE 1 PRECEDING")],
  ["range text key",3587,range("label","RANGE 1 PRECEDING")],
  ["range numeric bound on date",3588,range("d","RANGE 1 PRECEDING")],
  ["range interval on number",3589,range("x","RANGE INTERVAL 1 DAY PRECEDING")],
  ["interval in rows",3596,range("d","ROWS INTERVAL 1 DAY PRECEDING")],
  ["negative range",3586,range("x","RANGE ? PRECEDING",[-1])],
  ["null range",3586,range("x","RANGE ? PRECEDING",[null])],
];
const analytic = (fn, params) => ({sql:select([fn],frame("")),params});
const analyticCases = [
  ["window distribution peers", [
    {sql:select(["PERCENT_RANK()","CUME_DIST()"],frame("","k"))},
    {sql:select(["PERCENT_RANK()","CUME_DIST()"],"PARTITION BY grp")},
    {sql:select(["PERCENT_RANK()","CUME_DIST()"],"ORDER BY k DESC ROWS CURRENT ROW"),params:[]},
  ]],
  ["distribution precision", [
    {sql:"CREATE TABLE scores(id INT PRIMARY KEY,k INT)"},
    {sql:"INSERT INTO scores VALUES(1,NULL),(2,1),(3,1),(4,2),(5,7),(6,9),(7,10)"},
    {sql:"SELECT id,PERCENT_RANK() OVER w AS p,CUME_DIST() OVER w AS c FROM scores WINDOW w AS (ORDER BY k) ORDER BY id"},
  ]],
  ["distribution double rounding", [
    {sql:"INSERT INTO scores VALUES (8,11),(9,12),(10,13),(11,14)"},
    {sql:"SELECT id,PERCENT_RANK() OVER w AS p,CUME_DIST() OVER w AS c FROM scores WINDOW w AS (ORDER BY id) ORDER BY id"},
    {sql:"SELECT id,PERCENT_RANK() OVER w AS p,CUME_DIST() OVER w AS c FROM scores WINDOW w AS (ORDER BY id DESC) ORDER BY id",params:[]},
  ]],
  ["ntile remainder", [
    {sql:select(["NTILE(1)","NTILE(3)","NTILE(7)"],frame(""))},
    {sql:"SELECT id,NTILE(3) OVER (ORDER BY id DESC) AS bucket FROM scores ORDER BY id"},
  ]],
  ["ntile rebind", [1,2,5,"3"].map(n=>analytic("NTILE(?)",[n]))],
  ["nth value frames", [
    {sql:select(["NTH_VALUE(n,1)","NTH_VALUE(n,2)","NTH_VALUE(n,4)"],frame("ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING"))},
    {sql:select(["NTH_VALUE(n,3)","NTH_VALUE(n,5)"],frame("ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING"))},
  ]],
  ["value scalar inputs", [
    {sql:select(["FIRST_VALUE(COALESCE(n,0)+1)","LAST_VALUE(COALESCE(n,0)+1)","NTH_VALUE(COALESCE(n,0)+1,3)"],frame("ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING"))},
  ]],
  ["nth value rebind", [3,null,1,"2"].map(n=>analytic("NTH_VALUE(n,?)",[n]))],
  ["lag lead boundaries",[
    {sql:select(["LAG(n,0,99)","LEAD(n,1,99)","LAG(n,2,-1)","LEAD(n,9,id)"],frame("ROWS CURRENT ROW"))},
    {sql:select(["LAG(n,2)","LEAD(n,2)"],frame("","id DESC"))},
    {sql:select(["LAG(n+1,1,100)","LEAD(n+1,1,100)"],frame("","id"))},
  ]],
  ["lag lead parameters", [0,1,5].map(n=>({sql:select(["LAG(n,?,?)","LEAD(n,?,?)"],frame("")),params:[n,77,n,88]}))],
];
const analyticErrors = [
  ["ntile zero",1210,analytic("NTILE(0)")],
  ["ntile negative literal",1064,analytic("NTILE(-1)")],
  ["ntile column",1327,analytic("NTILE(id)")],
  ["ntile null parameter",1210,analytic("NTILE(?)",[null])],
  ["ntile fractional parameter",1210,analytic("NTILE(?)",[1.5])],
  ["nth value column",1210,analytic("NTH_VALUE(n,id)")],
  ["nth value null literal",1210,analytic("NTH_VALUE(n,NULL)")],
  ["nth value negative parameter",1210,analytic("NTH_VALUE(n,?)",[-1])],
  ["nth value zero",1210,analytic("NTH_VALUE(n,0)")],
  ["lag null parameter",1210,analytic("LAG(n,?)",[null])],
  ["lag negative parameter",1210,analytic("LAG(n,?)",[-1])],
  ["lead negative literal",1064,analytic("LEAD(n,-1)")],
];
const groupedCases = [
  ["grouped ranks", [
    {sql:"CREATE TABLE group_rows(id INT PRIMARY KEY, region_id INT, team INT, n INT)"},
    {sql:"INSERT INTO group_rows VALUES (1,1,1,2),(2,1,1,3),(3,1,2,8),(4,2,3,9),(5,2,3,1),(6,2,4,5),(7,3,5,NULL)"},
    {sql:"SELECT team,SUM(n) AS total,RANK() OVER(ORDER BY SUM(n) DESC) AS r,COUNT(*) OVER() AS teams FROM group_rows GROUP BY team ORDER BY team"},
    {sql:"SELECT region_id,team,DENSE_RANK() OVER w AS r,COUNT(*) OVER w AS c FROM group_rows GROUP BY region_id,team WINDOW w AS (PARTITION BY region_id ORDER BY MAX(n) DESC) ORDER BY team"},
  ]],
  ["window after having",[
    {sql:"SELECT team,SUM(n) AS total,ROW_NUMBER() OVER(ORDER BY team) AS r FROM group_rows GROUP BY team HAVING SUM(n)>? ORDER BY r",params:[6]},
    {sql:"SELECT team,COUNT(*) AS c,COUNT(*) OVER() AS kept FROM group_rows GROUP BY team HAVING c>1 ORDER BY team"},
    {sql:"SELECT id,ROW_NUMBER() OVER(ORDER BY id) AS r FROM group_rows HAVING id>3 ORDER BY id"},
  ]],
  ["unprojected grouping key",[
    {sql:"SELECT COUNT(*) OVER() AS c,SUM(n) AS total FROM group_rows GROUP BY team HAVING team>1 ORDER BY team"},
    {sql:"SELECT SUM(n) AS total,ROW_NUMBER() OVER(ORDER BY team) AS r FROM group_rows GROUP BY team HAVING group_rows.team>2 ORDER BY team"},
  ]],
  ["aggregate window inputs",[
    {sql:"SELECT team,SUM(SUM(n)) OVER() AS total,AVG(SUM(n)) OVER() AS mean,SUM(COUNT(*)) OVER() AS c FROM group_rows GROUP BY team ORDER BY team"},
    {sql:"SELECT team,MAX(SUM(n)) OVER() AS largest,LAG(SUM(n)) OVER(ORDER BY team) AS prev FROM group_rows GROUP BY team ORDER BY team"},
    {sql:"SELECT team,SUM(COUNT(DISTINCT n)) OVER(ORDER BY team) AS running FROM group_rows GROUP BY team ORDER BY team"},
  ]],
  ["implicit group window",[
    {sql:"SELECT SUM(SUM(n)) OVER() AS s,COUNT(*) OVER() AS c FROM group_rows WHERE id=99"},
    {sql:"SELECT COUNT(*) AS c,RANK() OVER(ORDER BY SUM(n)) AS r FROM group_rows"},
  ]],
  ["grouped window bind order",[
    {sql:"SELECT team,COUNT(*) OVER w AS c FROM group_rows WHERE team>? GROUP BY team HAVING COUNT(*)>? WINDOW w AS (ORDER BY team ROWS ? PRECEDING) ORDER BY team",params:[1,0,1]},
    {sql:"SELECT team,RANK() OVER(ORDER BY COUNT(*)) AS r FROM group_rows GROUP BY team HAVING team>1 ORDER BY COUNT(*) DESC,team"},
  ]],
];
const groupedErrors = [
  ["nested grouped aggregate",1111,{sql:"SELECT RANK() OVER(ORDER BY SUM(SUM(n))) AS r FROM group_rows GROUP BY team"}],
  ["nested window specification",3595,{sql:"SELECT RANK() OVER(ORDER BY RANK() OVER(ORDER BY team)) AS r FROM group_rows GROUP BY team"}],
  ["window alias in having",3594,{sql:"SELECT team,RANK() OVER(ORDER BY SUM(n)) AS r FROM group_rows GROUP BY team HAVING r>1"}],
  ["window in having",3593,{sql:"SELECT team FROM group_rows GROUP BY team HAVING RANK() OVER(ORDER BY team)>1"}],
  ["window in where",3593,{sql:"SELECT id FROM group_rows WHERE ROW_NUMBER() OVER(ORDER BY id)>1"}],
  ["ungrouped window ordering",1055,{sql:"SELECT team,RANK() OVER(ORDER BY n) AS r FROM group_rows GROUP BY team"}],
  ["ungrouped window input",1055,{sql:"SELECT team,SUM(n) OVER() AS s FROM group_rows GROUP BY team"}],
  ["implicit group ordering",1140,{sql:"SELECT COUNT(*) AS c,RANK() OVER(ORDER BY n) AS r FROM group_rows"}],
  ["aggregate alias in window",1054,{sql:"SELECT team,SUM(n) AS total,RANK() OVER(ORDER BY total) AS r FROM group_rows GROUP BY team"}],
];
const invalid = [
  ...groupedErrors,
  ...analyticErrors,
  ...rangeErrors,
  ...namedErrors,
  ["negative bound",3586,{sql:boundSql,params:[-1,1]}],
  ["NULL bound",3586,{sql:boundSql,params:[0,null]}],
  ["fractional bound",1210,{sql:boundSql,params:[1.1,0]}],
  ["ignore nulls",1235,{sql:select(["FIRST_VALUE(n) IGNORE NULLS"],frame(""))}],
  ["distinct count window",1235,{sql:select(["COUNT(DISTINCT k)"],frame(""))}],
];
export const windowErrors = [...errors,...invalid.map(([name,code])=>[name,code])];
export const windowCases = [
  ["default range with ties", [
    {sql:"CREATE TABLE frame_rows(id INT PRIMARY KEY,grp INT,k INT,n INT)"},
    {sql:"INSERT INTO frame_rows VALUES (1,1,NULL,9),(2,1,2,NULL),(3,1,2,3),(4,1,5,6),(5,2,5,7)"},
    {sql:select(counts,frame("","k"))},
    {sql:select(counts,"PARTITION BY grp")},
  ]],
  ["range peer boundaries", [
    {sql:select(counts,frame("RANGE BETWEEN CURRENT ROW AND CURRENT ROW","k DESC"))},
    {sql:select(counts,frame("RANGE BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING","k"))},
  ]],
  ["bounded row aggregates", [
    {sql:select([...counts,"SUM(n)","AVG(n)"],frame("ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING"))},
    {sql:select(["SUM(n+1)","COUNT(n+1)"],frame("ROWS BETWEEN 1 PRECEDING AND CURRENT ROW"))},
    {sql:select(counts,frame("ROWS 2 PRECEDING","id DESC")),params:[]},
  ]],
  ["frame endpoint values", [
    {sql:select(values,frame(""))},
    {sql:select(values,frame("ROWS BETWEEN 1 FOLLOWING AND UNBOUNDED FOLLOWING")),params:[]},
    {sql:select(values,frame("ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING"))},
  ]],
  ["empty and clipped frames", [
    {sql:select([...counts,...values,"SUM(n)"],frame("ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING"))},
    {sql:select([...counts,...values],frame("ROWS BETWEEN 2 FOLLOWING AND 1 FOLLOWING"))},
    {sql:select(counts,frame("ROWS BETWEEN 1 PRECEDING AND 2 PRECEDING"))},
  ]],
  ["rebind window offsets", [[1,0],[0,2],["2",1]].map(params=>({sql:boundSql,params}))],
  ...namedCases,
  ...rangeCases,
  ...extraRanges,
  ...analyticCases,
  ...groupedCases,
  ...invalid.map(([name,,step])=>[name,[step]]),
  ...errors.map(([bounds]) => [bounds,[{sql:select(["COUNT(*)"],frame(bounds))}]]),
];
