# mylitedb v0.1.0-rc.6

Install the embedded package with `npm install -D --save-exact mylitedb@0.1.0-rc.6`.

This release removes the previous JavaScript export names. Import `MyLiteDB` from `mylitedb` in Node.js and `initMyLiteDB` from `mylitedb/browser` in a browser. Update constructor calls and TypeScript references to match.

The Rust engine and WebAssembly binaries are unchanged from rc.5. Refer to the [README](README.md) for runnable examples and the [compatibility report](COMPATIBILITY.md) for known gaps.
