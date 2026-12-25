import { withServer } from "mylitedb/testing";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { selectedReleases } from "./releases.mjs";

const [release] = selectedReleases();
const python = process.env.MYLITEDB_PYTHON;
const script = fileURLToPath(new URL("./python-drivers.py", import.meta.url));
async function probe(command,args,options) {
  const {stdout} = await promisify(execFile)(command, args, {
    env: {...process.env, DRIVER_OPTIONS: JSON.stringify(options)}, timeout: 30000,
  });
  return JSON.parse(stdout);
}
const socket = process.argv[2];
const go = process.argv[3];
if ((!python && !go) || !socket || !process.env.MYLITEDB_REFERENCE_RELEASE)
  throw Error("Run via test:differential with MYLITEDB_PYTHON or MYLITEDB_GO set");
async function compare(label, command, args) {
  const expected = await probe(command,args,{unix_socket:socket,user:"root"});
  await withServer(async server=>{
    const {host,port,user,password}=server.connectionOptions;
    const actual=await probe(command,args,{host,port,user,password});
    assert.deepEqual(actual,expected);
    console.log(release, label, "matched", Object.keys(actual).join(", "));
  },{version:release.slice(0,release.lastIndexOf(".")),executable:process.env.MYLITEDB_TEST_BINARY});
}
if (python) await compare("PyMySQL and SQLAlchemy", python, [script]);
if (go) await compare("Go database/sql and GORM", go, []);
