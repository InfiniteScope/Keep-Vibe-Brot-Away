// Local desktop regression run. Never run the entire ignored Rust suite:
// some ignored tests require personal sessions, paired devices or live services.
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { processProof, timerProof } from "./gauntlet-processes.mjs";

const { values } = parseArgs({ options: {
  history: { type: "boolean" }, screenshots: { type: "boolean" }, adapters: { type: "string" }, stress: { type: "boolean" },
  "process-only": { type: "boolean" },
} });
if (values["process-only"] && (values.history || values.screenshots || values.adapters)) {
  throw new Error("--process-only can only be combined with --stress");
}
const root = fileURLToPath(new URL("../", import.meta.url));
const windows = process.platform === "win32";
const adapters = values.adapters && resolve(values.adapters);
const base = join(root, ".kvba/verification");
mkdirSync(base, { recursive: true });
const out = mkdtempSync(join(base, "gauntlet-"));
console.log("Local evidence", out);
const env = { ...process.env, CARGO_TERM_COLOR: "never", GIT_NO_LAZY_FETCH: "1" };
// Ignore any fixture, profile or output overrides left over from manual runs.
for (const key of Object.keys(env)) {
  if (/^KVBA_/i.test(key) && key.toUpperCase() !== "KVBA_BROWSER") delete env[key];
  if (/^GIT_(DIR|WORK_TREE|COMMON_DIR|OBJECT_DIRECTORY|ALTERNATE_OBJECT_DIRECTORIES|INDEX_FILE)$/i.test(key)) delete env[key];
  if (/^(HTTP|HTTPS|ALL)_PROXY$/i.test(key)) delete env[key];
}
env.NO_PROXY = env.no_proxy = "localhost,127.0.0.1,::1";
if (values.screenshots) env.KVBA_UI_EVIDENCE = out;
if (windows) env.KVBA_BROWSER ??= "msedge";

// Keep evidence scoped to this run, including when a child process fails.
// Record revisions and dirty flags, never the list of private local paths.
function source(cwd) {
  const git = (...args) => {
    const p = spawnSync("git", ["--no-optional-locks", ...args], { cwd, env, encoding: "utf8", windowsHide: true });
    return p.status === 0 ? p.stdout.trim() : null;
  };
  const head = git("rev-parse", "--verify", "HEAD");
  const changes = head && git("status", "--porcelain", "--ignore-submodules=all");
  return { head, dirty: changes === null ? null : !!changes };
}
const report = {
  startedAt: new Date().toISOString(), platform: process.platform, arch: process.arch, node: process.version,
  checkout: source(root), adapters: adapters ? source(adapters) : null,
  history: !!values.history, screenshots: !!values.screenshots, stress: !!values.stress, processOnly: !!values["process-only"], steps: [],
};
let complete = false;
process.on("exit", code => {
  report.finishedAt = new Date().toISOString();
  report.passed = code === 0 && complete;
  writeFileSync(join(out, "summary.json"), JSON.stringify(report, null, 2) + "\n");
});

function fail(message) {
  report.error = message;
  console.error(message);
  process.exit(1);
}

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
  const passed = result.status === 0 && (!expect || !!proof);
  const elapsedMs = Date.now() - start;
  report.steps.push({ name, passed, elapsedMs, log: name + ".log", proof: proof?.[0].trim() });
  if (!passed) {
    console.error("FAILED", log);
    console.error(output.trim().split(/\r?\n/).slice(-32).join("\n"));
    fail(result.status === 0 ? name + " did not report a complete test run" : name + " failed");
  }
  console.log("ok", proof?.[0].trim() ?? "", Math.round(elapsedMs / 100) / 10 + "s");
  return output;
}
const node = (name, ...args) => run(name, process.execPath, args);
const test = (name, ...files) => run(name, process.execPath, ["--test", "--test-reporter=tap", ...files],
  /^# pass [1-9]\d*(?=\r?\n# fail 0\r?\n# cancelled 0\r?\n# skipped 0\r?\n# todo 0$)/m);
const manifest = ["--manifest-path", "src-tauri/Cargo.toml"];
const locked = [...manifest, "--locked", "--offline"];
const isolated = (name, ...tests) => run(name, "cargo", [
  "test", ...locked, "--lib", "--", "--ignored", "--exact", "--nocapture", ...tests,
], new RegExp("test result: ok[.] " + tests.length + " passed; 0 failed; 0 ignored;"));

function processDrill(name, testName, verify) {
  const output = isolated(name, "state::process_tests::" + testName);
  const step = report.steps.at(-1);
  const result = verify(output);
  if (!result) {
    step.passed = false;
    fail(name + " did not account for its child processes and recovery results");
  }
  step.processes = result;
  console.log("  Workers", result.started, "finished", result.finished, "killed", result.killed);
}

if (!values["process-only"]) {
  node("vendor", "tools/vendor-codex-local.mjs", "--check");
  test("vendor-tests", "tests/vendor-codex-local.cjs");
  test("gauntlet-tests", "tests/gauntlet-processes.mjs");
  node("versions", "tools/lint-versions.mjs");
  node("ipc", "tools/lint-ipc.mjs");
  test("lint-tests", "tests/lint-versions.mjs", "tests/lint-ipc.mjs");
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
}
processDrill("crash-recovery", "crash_recovery", text => processProof(text, windows, 1));
if (values.stress) {
  processDrill("writer-stress", "stress_writers", text => processProof(text, windows, 4));
  processDrill("timed-restarts", "timed_restarts", timerProof);
}
if (!values["process-only"]) {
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
      report.sampledHead = JSON.parse(readFileSync(env.KVBA_UI_CHECKOUT, "utf8")).head;
      if (!report.sampledHead || report.sampledHead !== report.checkout.head) {
        fail("Handoff checkout does not match the revision at the start of this run");
      }
    }
  }
  test("ui", "tests/capsule.cjs", "tests/handoff-view.cjs");
}
report.screenshotCount = readdirSync(out).filter(name => name.endsWith(".png")).length;
if (values.screenshots && !report.screenshotCount) fail("Requested screenshots missing");
report.finishedCheckout = source(root);
if (report.finishedCheckout.head !== report.checkout.head) fail("Checkout changed during the run");
if (adapters && source(adapters).head !== report.adapters.head) fail("Adapter checkout changed during the run");
complete = true;
console.log("Passed", out);
