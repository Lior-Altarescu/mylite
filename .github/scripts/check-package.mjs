// Inspect the actual npm payload, including native and WebAssembly binaries.
// Never include matching text in Actions logs.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";

const file = process.argv[2];
const entries = execFileSync("tar", ["-tzf", file], {encoding:"utf8"}).trimEnd().split("\n");
const forbidden = /(^|\/)(\.env(?:\..*)?|\.npmrc|\.git|id_rsa|id_ed25519|[^/]+\.(?:key|pem|crt|p12|pfx|log|sqlite|db))$/i;
const signatures = [
  /-----BEGIN (?:[A-Z0-9 ]*PRIVATE KEY|CERTIFICATE)-----/,
  /(?:gh[pousr]_[A-Za-z0-9]{32,}|github_pat_[A-Za-z0-9_]{30,}|npm_[A-Za-z0-9]{30,}|(?:AKIA|ASIA)[A-Z0-9]{16})/,
  /(?:_authToken\s*=|authorization:\s*(?:basic|bearer)\s+)[\w/+.-]{10,}/i,
  /(?:https?|mysql):\/\/[^/:\s]+:[^/@\s]+@/i,
  /\/home\/agent\/|\/workspace\/mylitedb\/|\/Users\/[^/]+\/(?:\.cargo|projects)\//,
];
for (const entry of entries) {
  if (!entry.startsWith("package/") || entry.split("/").includes("..") || forbidden.test(entry))
    throw Error("Unexpected or sensitive archive path");
}
const dir = mkdtempSync(join(tmpdir(), "mylitedb-pack-"));
try {
  execFileSync("tar", ["-xzf", file, "-C", dir]);
  for (const entry of entries) {
    const data = readFileSync(join(dir, entry)).toString("latin1");
    if (signatures.some(pattern => pattern.test(data)))
      throw Error("Potential sensitive content in " + entry);
  }
  console.log("Checked", entries.length, "package files");
} finally {
  rmSync(dir, {recursive:true, force:true});
}
