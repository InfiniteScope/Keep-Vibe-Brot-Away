// Run explicitly when changing either of the files mirrored across repositories.
const { readFileSync } = require("node:fs");
const { resolve } = require("node:path");
const { strictEqual } = require("node:assert");
const desktop = resolve(__dirname, "..");
const adapters = resolve(process.argv[2] || resolve(desktop, "../kvba-adapters"));
const read = path => readFileSync(path, "utf8").replace(/\r\n/g, "\n");

for (const [source, copy] of [
  [resolve(desktop, "shared/agent.rs"), resolve(adapters, "shared/agent.rs")],
  [resolve(adapters, "adapters/opencode-plugin/kvba-plugin.ts"), resolve(desktop, ".opencode/plugins/kvba-plugin.ts")],
]) {
  strictEqual(read(copy), read(source), `Update ${copy} from ${source}`);
  console.log("OK", copy);
}
