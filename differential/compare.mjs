import { createHash } from "node:crypto";
import { eventDateFunctions } from "./event-date-functions.mjs";
import { orphanEvents } from "./orphan-events.mjs";
import { eventOwnerPrivileges } from "./event-owner-privileges.mjs";
import { orphanTrigger } from "./orphan-trigger.mjs";
import { orphanNotes } from "./orphan-notes.mjs";
import { orphanRoutines } from "./orphan-routines.mjs";
import { orphanViews } from "./orphan-views.mjs";
import { definerLifecycle } from "./definer-lifecycle.mjs";
import { accountNotes } from "./account-notes.mjs";
import { renameRoutineOwner, renameUsers, renameViewOwner } from "./rename-users.mjs";
import { attributePatches, accountFields, multipleAccounts, passwordChangeMetadata, passwordDefaults, passwordExpiration, passwordLockSettings, passwordPolicyPrivileges, passwordReuseDefaults, passwordReusePolicy, requireCurrentPassword, userMetadata } from "./expiration.mjs";
import {globalZones} from "./global-zones.mjs";
import {eventExecution} from "./event-execution.mjs";
import { columnPrivileges, referencesPrivileges, viewColumnPrivileges, projectedViewPrivileges, arithmeticViewFields, writableViewPrivileges, viewDefinerWrites, viewDefinerReads } from "./column-privileges.mjs";
import { viewSecurity } from "./view-security.mjs";
import { alterRoutines } from "./routine-alter.mjs";
import { routineDates, dateOptions } from "./routine-dates.mjs";
import { routineDecimals } from "./routine-decimals.mjs";
import { routineStrings } from "./routine-strings.mjs";
import { routineIntegers, integerOptions } from "./routine-integers.mjs";
import { procedureResults, procedureOutputs } from "./procedure-results.mjs";
import { routinePrivileges, routineCreators, delegatedDefiners } from "./routine-privileges.mjs";
import { replicationPrivilegeCases } from "./replication-privileges.mjs";
import { limitCases } from "./limits.mjs";
import { serverTls, transportCases } from "./transport.mjs";
import { loadCases } from "./load.mjs";
import { binaryCases } from "./binary.mjs";
import { classicCases } from "./classic.mjs";
import { ownershipCases } from "./ownership.mjs";
import { fieldCases } from "./metadata.mjs";
import { isDeepStrictEqual } from "node:util";
import mysql from "mysql2/promise";
import { MyLiteDBServer } from "mylitedb/server";
import { selectedReleases } from "./releases.mjs";
import { runCases } from "./cases.mjs";

const [release] = selectedReleases();
const [socketPath, directory] = process.argv.slice(2);
if (!process.env.MYLITEDB_REFERENCE_RELEASE || !socketPath || !directory) throw Error("Run via npm run test:differential");
const options = { multipleStatements: true, dateStrings: true, timezone: "Z" };
const reference = await mysql.createConnection({ ...options, socketPath, user: "root" });
let server, candidate;
try {
  const [[{ version }]] = await reference.query("SELECT VERSION() AS version");
  if (version !== release) throw Error(`Expected MySQL ${release}, got ${version}`);
  await reference.query("CREATE DATABASE ddl_test");
  await reference.query("USE ddl_test");
  server = await MyLiteDBServer.start({
    version: release.slice(0, release.lastIndexOf(".")),
    executable: process.env.MYLITEDB_TEST_BINARY,
    tls: serverTls(directory),
  });
  candidate = await server.connect(options);
  const results = await runCases(reference, candidate, release);
  const largeRepeat = async connection => {
    const [[{ v }], [field]] = await connection.query("SELECT REPEAT('a',67108864) AS v");
    const [[{ n }]] = await connection.query("SELECT 1 AS n");
    return {
      digest: createHash("sha256").update(v).digest("hex"),
      bytes: Buffer.byteLength(v), valueType: typeof v, followup: Number(n),
      type: field.columnType, length: field.columnLength, flags: field.flags,
      decimals: field.decimals, characterSet: field.characterSet,
    };
  };
  results.push({name:"64 MiB text row digest and field metadata",
    expected:await largeRepeat(reference), actual:await largeRepeat(candidate)});
  results.push({name:"global time zone session lifecycle",
    expected:await globalZones(reference,user=>mysql.createConnection({...options,socketPath,user:user??"root",database:"ddl_test"})),
    actual:await globalZones(candidate,user=>server.connect({...options,...(user?{user,password:""}:{})})),
  });
  results.push({name: "event date functions and relative time",
    expected: await eventDateFunctions(reference), actual: await eventDateFunctions(candidate),
  });
  const [orphanRef, orphanCandidate] = await Promise.all([orphanEvents(reference), orphanEvents(candidate)]);
  results.push({name: "scheduled events after owner removal and recovery", expected: orphanRef, actual: orphanCandidate});
  results.push({name: "event owner privilege combinations",
    expected: await eventOwnerPrivileges(reference, user => mysql.createConnection({...options, socketPath, user, database: "ddl_test"})),
    actual: await eventOwnerPrivileges(candidate, user => server.connect({...options, user, password: ""})),
  });
  const [eventReference,eventCandidate] = await Promise.all([eventExecution(reference),eventExecution(candidate)]);
  results.push({name:"scheduled execution, expiry and definer privileges",expected:eventReference,actual:eventCandidate});
  results.push(...await fieldCases(reference, candidate));
  results.push(...await classicCases(reference, candidate));
  results.push(...await binaryCases(reference, candidate));
  results.push(...await loadCases(reference, candidate));
  results.push(...await ownershipCases(reference, candidate,
    (user, connectAttributes) => mysql.createConnection({ socketPath, user, connectAttributes, database: "ddl_test" }),
    (user, connectAttributes) => server.connect({ user, connectAttributes, password: "" }),
  ));
  results.push(...await transportCases(reference, candidate, server, socketPath, directory));
  results.push({name: "password expiration and restricted login reset",
    expected: await passwordExpiration(reference, (user,flags) => mysql.createConnection({socketPath,user,flags})),
    actual: await passwordExpiration(candidate, (user,flags) => server.connect({user,flags,password:"",database:undefined})),
  });
  results.push({name: "current password requirement and optional policy",
    expected: await requireCurrentPassword(reference, user => mysql.createConnection({socketPath,user})),
    actual: await requireCurrentPassword(candidate, user => server.connect({user,password:"",database:undefined})),
  });
  results.push({name: "password reuse global inheritance and bounds",
    expected: await passwordReuseDefaults(reference),
    actual: await passwordReuseDefaults(candidate),
  });
  results.push({name: "password reuse history and policy defaults",
    expected: await passwordReusePolicy(reference),
    actual: await passwordReusePolicy(candidate),
  });
  results.push({name: "password locking settings in account metadata",
    expected: await passwordLockSettings(reference),
    actual: await passwordLockSettings(candidate),
  });
  results.push({name: "user attribute patch semantics and prepared fields",
    expected: await attributePatches(reference),
    actual: await attributePatches(candidate),
  });
  results.push({name: "optional account list warnings and duplicate targets",
    expected: await accountNotes(reference),
    actual: await accountNotes(candidate),
  });
  for (const scenario of [orphanNotes, orphanRoutines, orphanViews, orphanTrigger]) {
    results.push({ name: scenario.name, expected: await scenario(reference), actual: await scenario(candidate) });
  }
  results.push({name: "mixed definer lifecycle warnings",
    expected: await definerLifecycle(reference),
    actual: await definerLifecycle(candidate),
  });
  results.push({name: "rename a view definer account",
    expected: await renameViewOwner(reference),
    actual: await renameViewOwner(candidate),
  });
  results.push({name: "user comments and merged JSON attributes",
    expected: await userMetadata(reference),
    actual: await userMetadata(candidate),
  });
  results.push({name: "atomic multi-account create, alter and drop",
    expected: await multipleAccounts(reference),
    actual: await multipleAccounts(candidate),
  });
  results.push({name: "single and multi-account rename semantics",
    expected: await renameUsers(reference),
    actual: await renameUsers(candidate),
  });
  results.push({name: "rename and drop definer owners for routines",
    expected: await renameRoutineOwner(reference),
    actual: await renameRoutineOwner(candidate),
  });
  results.push({name: "password change timestamp and expiration metadata",
    expected: await passwordChangeMetadata(reference),
    actual: await passwordChangeMetadata(candidate),
  });
  results.push({name: "mysql.user text and prepared field declarations",
    expected: await accountFields(reference, options),
    actual: await accountFields(candidate, options),
  });
  results.push({name: "persisted password policy administration privileges",
    expected: await passwordPolicyPrivileges(reference, user => mysql.createConnection({socketPath, user})),
    actual: await passwordPolicyPrivileges(candidate, user => server.connect({user, password:"", database:undefined})),
  });
  results.push({name: "global password lifetime defaults and display",
    expected: await passwordDefaults(reference),
    actual: await passwordDefaults(candidate),
  });
  results.push(...await limitCases(reference, candidate,
    user => mysql.createConnection({ socketPath, user, database: "ddl_test" }),
    user => server.connect({ user, password: "" }),
  ));
  results.push({name: "text, prepared and batched procedure result sets",
    expected: await procedureResults(reference, flags => mysql.createConnection({ socketPath, user: "root", database: "ddl_test", flags })),
    actual: await procedureResults(candidate, flags => server.connect({ flags })),
  });
  results.push({name: "prepared OUT and INOUT parameters",
    expected: await procedureOutputs(reference, flags => mysql.createConnection({ socketPath, user: "root", database: "ddl_test", flags })),
    actual: await procedureOutputs(candidate, flags => server.connect({ flags })),
  });
  async function integerCases(connection) {
    const db = await connection;
    try { return await routineIntegers(db); } finally { await db.end(); }
  }
  results.push({name: "routine integer conversions, limits and prepared widths",
    expected: await integerCases(mysql.createConnection({ socketPath, user: "root", database: "ddl_test", ...integerOptions })),
    actual: await integerCases(server.connect(integerOptions)),
  });
  results.push({name: "text routine conversions and caller versus creation SQL mode",
    expected: await routineStrings(mysql.createConnection({ socketPath, user: "root", database: "ddl_test", flags: "PS_MULTI_RESULTS" })),
    actual: await routineStrings(server.connect({ flags: "PS_MULTI_RESULTS" })),
  });
  results.push({name: "decimal routine conversions and prepared output metadata",
    expected: await routineDecimals(mysql.createConnection({ socketPath, user: "root", database: "ddl_test", flags: "PS_MULTI_RESULTS" })),
    actual: await routineDecimals(server.connect({ flags: "PS_MULTI_RESULTS" })),
  });
  results.push({name: "temporal routine parameters, fractional precision and time zones",
    expected: await routineDates(mysql.createConnection({ socketPath, user: "root", database: "ddl_test", ...dateOptions })),
    actual: await routineDates(server.connect(dateOptions)),
  });
  results.push({name: "routine grant scope and security context",
    expected: await routinePrivileges(reference, user => mysql.createConnection({ socketPath, user, database: "ddl_test" })),
    actual: await routinePrivileges(candidate, user => server.connect({ user, password: "" })),
  });
  results.push({name: "routine creation, automatic privileges and grant cleanup",
    expected: await routineCreators(reference, user => mysql.createConnection({ socketPath, user, database: "ddl_test" })),
    actual: await routineCreators(candidate, user => server.connect({ user, password: "" })),
  });
  results.push({name: "delegated procedure and trigger definers",
    expected: await delegatedDefiners(reference, user => mysql.createConnection({ socketPath, user, database: "ddl_test" })),
    actual: await delegatedDefiners(candidate, user => server.connect({ user, password: "" })),
  });
  results.push({name: "routine characteristics and ALTER authorization",
    expected: await alterRoutines(reference, user => mysql.createConnection({ socketPath, user, database: "ddl_test" })),
    actual: await alterRoutines(candidate, user => server.connect({ user, password: "" })),
  });
  results.push({name: "view creation, security contexts and metadata visibility",
    expected: await viewSecurity(reference, user => mysql.createConnection({ socketPath, user, database: "ddl_test" })),
    actual: await viewSecurity(candidate, user => server.connect({ user, password: "" })),
  });
  results.push({name: "column grants, visibility and revocation on prepared statements",
    expected: await columnPrivileges(reference, user => mysql.createConnection({ socketPath, user, database: "ddl_test" })),
    actual: await columnPrivileges(candidate, user => server.connect({ user, password: "" })),
  });
  results.push({name: "view column grants and filtered metadata",
    expected: await viewColumnPrivileges(reference, user => mysql.createConnection({ socketPath, user, database: "ddl_test" })),
    actual: await viewColumnPrivileges(candidate, user => server.connect({ user, password: "" })),
  });
  results.push({name: "nested, joined and numeric view column grants",
    expected: await projectedViewPrivileges(reference, user => mysql.createConnection({ socketPath, user, database: "ddl_test" })),
    actual: await projectedViewPrivileges(candidate, user => server.connect({ user, password: "" })),
  });
  results.push({name: "arithmetic and nullability metadata on an empty left join view",
    expected: await arithmeticViewFields(reference),
    actual: await arithmeticViewFields(candidate),
  });
  results.push({name: "column grants for aliased writes through definer views",
    expected: await writableViewPrivileges(reference, user => mysql.createConnection({ socketPath, user, database: "ddl_test" })),
    actual: await writableViewPrivileges(candidate, user => server.connect({ user, password: "" })),
  });
  results.push({name: "view definer column grants on underlying writes",
    expected: await viewDefinerWrites(reference, user => mysql.createConnection({ socketPath, user, database: "ddl_test" })),
    actual: await viewDefinerWrites(candidate, user => server.connect({ user, password: "" })),
  });
  results.push({name: "view definer read dependencies after partial revocation",
    expected: await viewDefinerReads(reference, user => mysql.createConnection({ socketPath, user, database: "ddl_test" })),
    actual: await viewDefinerReads(candidate, user => server.connect({ user, password: "" })),
  });
  results.push({name: "REFERENCES grants for foreign keys and inline syntax",
    expected: await referencesPrivileges(reference, user => mysql.createConnection({ socketPath, user, database: "ddl_test" })),
    actual: await referencesPrivileges(candidate, user => server.connect({ user, password: "" })),
  });
  results.push(...await replicationPrivilegeCases(reference, candidate,
    user => mysql.createConnection({ socketPath, user, database: "ddl_test" }),
    user => server.connect({ user, password: "" }),
  ));
  const failures = results.filter(({ expected, actual }) => !isDeepStrictEqual(expected, actual));
  for (const failure of failures) console.error(JSON.stringify({ release, ...failure }));
  console.log(release, results.length - failures.length, "/", results.length, "SQL scenarios matched");
  if (failures.length || !results.length) process.exitCode = 1;
} finally {
  await Promise.allSettled([candidate?.end(), reference.end()]);
  await server?.stop();
}
