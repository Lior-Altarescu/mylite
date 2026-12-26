import { readFileSync, writeFileSync } from "node:fs";

const version = process.argv[2] ?? JSON.parse(readFileSync("package.json", "utf8")).version;
if (!/^\d+\.\d+\.\d+(?:-[\w.-]+)?$/.test(version)) {
  throw new Error("Expected a release version");
}
const channel = version.includes("-") && version !== "0.1.0-rc.10" ? "next" : "latest";
const route = ["0.1.0-rc.9", "0.1.0-rc.10"].includes(version) ? "tree" : "releases/tag";
const release = `https://github.com/Lior-Altarescu/mylitedb/${route}/v${version}`;
const notice = `> **[mylitedb ${version}](${release})** · npm \`${channel}\``;
let text = readFileSync("README.md", "utf8");

function replaceOnce(pattern, value) {
  if (Array.from(text.matchAll(pattern)).length !== 1) {
    throw new Error("Missing or duplicate README entry " + pattern);
  }
  text = text.replace(pattern, value);
}

// Leave historical version references and benchmark labels intact.
replaceOnce(/^> \*\*\[mylitedb .*?\*\* · npm `(?:next|latest)`/gm, notice);
replaceOnce(/!\[npm (?:next|latest)\]/g, `![npm ${channel}]`);
replaceOnce(/npm\/v\/mylitedb\/(?:next|latest)\?label=npm%20(?:next|latest)/g,
  `npm/v/mylitedb/${channel}?label=npm%20${channel}`);
for (const flags of ["--save-dev --save-exact", "--save-dev"]) {
  const prefix = "npm install " + flags + " mylitedb@";
  replaceOnce(new RegExp("^" + prefix + "[^\\s]+", "gm"), prefix + version);
}
writeFileSync("README.md", text);
