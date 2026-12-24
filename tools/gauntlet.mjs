// Local desktop regression run. Never run the entire ignored Rust suite:
// some ignored tests require personal sessions, paired devices or live services.
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const { values } = parseArgs({ options: {
  history: { type: "boolean" }, screenshots: { type: "boolean" }, adapters: { type: "string" },
} });
const root = fileURLToPath(new URL("../", import.meta.url));
const windows = process.platform === "win32";
const adapters = values.adapters && resolve(values.adapters);
const base = join(root, ".kvba/verification");
mkdirSync(base, { recursive: true });
const out = mkdtempSync(join(base, "gauntlet-"));
console.log("Local evidence", out);
const env = { ...process.env, CARGO_TERM_COLOR: "never" };
// Ignore any fixture, profile or output overrides left over from manual runs.
for (const key of Object.keys(env)) {
  if (/^KVBA_/i.test(key) && key.toUpperCase() !== "KVBA_BROWSER") delete env[key];
}
if (values.screenshots) env.KVBA_UI_EVIDENCE = out;
if (windows) env.KVBA_BROWSER ??= "msedge";

function run(name, command, args, expect) {
  const log = join(out, name + ".log");
  const start = Date.now();
  process.stdout.write(name + " … ");
  const result = spawnSync(command, args, {
    cwd: root, env, encoding: "utf8", windowsHide: true, maxBuffer: 16 * 1024 * 1024,
  });
  const output = [result.stdout, result.stderr, result.error?.message].filter(Boolean).join("\n");
  writeFileSync(log, output);
  const proof = expect?.exec(output);
  if (result.status !== 0 || (expect && !proof)) {
    console.error("FAILED", log);
    console.error(output.trim().split(/\r?\n/).slice(-32).join("\n"));
    if (result.status === 0) console.error("Expected test results missing", expect);
    process.exit(1);
  }
  console.log("ok", proof?.[0].trim() ?? "", Math.round((Date.now() - start) / 100) / 10 + "s");
}
const node = (name, ...args) => run(name, process.execPath, args);
const test = (name, ...files) => run(name, process.execPath, ["--test", "--test-reporter=tap", ...files], /^# pass [1-9]\d*/m);
const manifest = ["--manifest-path", "src-tauri/Cargo.toml"];
const locked = [...manifest, "--locked", "--offline"];
const isolated = (name, ...tests) => run(name, "cargo", [
  "test", ...locked, "--lib", "--", "--ignored", "--exact", "--nocapture", ...tests,
], new RegExp("test result: ok[.] " + tests.length + " passed;"));

node("vendor", "tools/vendor-codex-local.mjs", "--check");
test("vendor-tests", "tests/vendor-codex-local.cjs");
if (adapters) {
  node("vendor-source", "tools/vendor-codex-local.mjs", "--check", adapters);
  node("shared", "tests/check-adapters.cjs", adapters);
}
node("types", "node_modules/vue-tsc/bin/vue-tsc.js", "--noEmit");
node("build", "node_modules/vite/bin/vite.js", "build");
run("fmt", "cargo", ["fmt", ...manifest, "--all", "--check"]);
run("clippy", "cargo", ["clippy", ...locked, "--all-targets", "--", "-D", "warnings"]);
run("rust", "cargo", ["test", ...locked], /test result: ok\. [1-9]\d* passed;/);
isolated("scale", "project_state::tests::scale::measure_handoff_round_trips");
if (windows) {
  isolated("cards", "codex::tests::windows_repository_to_card");
  isolated("manual-review", "codex::tests::windows_preview_only_changes");
  isolated("same-second", "workflow::tests::windows_two_turns_in_same_second");
  isolated("handoff", "project_state::tests::windows::windows_handoff_round_trip");
  isolated("preview", "project_state::orientation::loopback::windows_preview_round_trip");
  isolated("rss", "briefing::tests::windows_ingest_to_rss");
  if (adapters) {
    env.KVBA_TEST_QODER_HOOK = join(adapters, "adapters/qoder-hook/kvba-qoder-hook.mjs");
    isolated("qoder", "project_state::tests::qoder::windows_qoder_check_round_trip");
  }
} else {
  console.log("Skipping Windows-only Tauri integrations");
}
if (values.history) {
  env.KVBA_TEST_HANDOFF_DIR = out;
  isolated("replay", "briefing::tests::replay_repository_history", "workunit::review::tests::replay_change_cards",
    "project_state::baseline::replay::replay_handoff_baselines");
  isolated("fixture", "project_state::tests::export_handoff_ui_fixture");
  env.KVBA_TEST_HANDOFF = join(out, "sample.json");
  if (windows) {
    env.KVBA_EXPORT_LOCAL_HANDOFF = "1";
    isolated("checkout", "project_state::tests::windows::windows_handoff_checkout");
    env.KVBA_UI_CHECKOUT = join(out, "view.json");
  }
}
test("ui", "tests/capsule.cjs", "tests/handoff-view.cjs");
console.log("Passed", out);
