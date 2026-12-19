// Feed synthetic hook payloads to the shipping entry point. Never read a
// real session, contact the desktop or execute any of the sample commands.
const { after, test } = require("node:test");
const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

const root = path.resolve(__dirname, "..");
const hook = path.join(root, "adapters/qoder-hook/kvba-qoder-hook.mjs");
const fixture = path.join(root, "adapters/qoder-hook/fixtures/transcript.jsonl");
const staging = path.join(root, ".kvba", "verification");
fs.mkdirSync(staging, { recursive: true });
const dir = fs.mkdtempSync(path.join(staging, "qoder-synthetic-"));
const transcript = path.join(dir, "session.jsonl");
after(() => {
  if (fs.existsSync(transcript)) fs.unlinkSync(transcript);
  fs.rmdirSync(dir);
});

const web = { command: "npm test", dir_path: "/sample/web" };
const desktop = { command: "npm test", dir_path: "/sample/desktop" };
const use = (id, input = web, name = "Bash") => ({
  type: "assistant", sessionId: "demo",
  message: { content: [{ type: "tool_use", id, name, input }] },
});
const result = (id, exitCode, extra = {}) => ({
  type: "user", sessionId: "demo", timestamp: "2026-11-09T12:00:03.000Z",
  message: { content: [{ type: "tool_result", tool_use_id: id }] },
  toolUseResult: { exitCode, stdout: "output-" + id, ...extra },
});

function run(rows, id, input = web, overrides = {}, at) {
  if (rows) fs.writeFileSync(transcript, rows.map(r => typeof r === "string" ? r : JSON.stringify(r)).join("\n"));
  const event = {
    hook_event_name: "PostToolUse", session_id: "demo", cwd: "/sample",
    tool_name: "Bash", tool_input: input, tool_use_id: id,
    transcript_path: rows ? transcript : fixture, ...overrides,
  };
  const args = at === undefined ? [hook] : ["--input-type=module", "--eval",
    `Date.now = () => ${at}; await import(${JSON.stringify(pathToFileURL(hook).href)})`];
  return JSON.parse(execFileSync(process.execPath, args, {
    input: JSON.stringify(event), encoding: "utf8", windowsHide: true,
    env: { ...process.env, KVBA_HOOK_DRY_RUN: "1", KVBA_HOOK_DEBUG: "0",
      KVBA_ENDPOINT: path.join(dir, "absent.json"), QODER_PROJECT_DIR: "/sample" },
  }));
}

function unknown(event) {
  assert.equal(event.execution.exitCode, null);
  assert.equal(event.execution.resultSource, "unknown");
}

test("debug logs only contain fixed labels, even on rejected events and failed deliveries", () => {
  const payload = {
    hook_event_name: "PostToolUse", session_id: "session-canary", cwd: "/project-canary",
    tool_name: "Bash", tool_input: { command: "npm test --token cmd-canary", cwd: "/scope-canary" },
    tool_response: "response-canary",
  };
  const debug = (event, dryRun = true) => {
    // Stub every request, including hello and all retries. No real endpoint or transcript.
    const code = `globalThis.fetch = async () => { throw new Error("network-canary") };
      await import(${JSON.stringify(pathToFileURL(hook).href)})`;
    const child = spawnSync(process.execPath, ["--input-type=module", "--eval", code], {
      input: JSON.stringify(event), encoding: "utf8", windowsHide: true,
      env: { ...process.env, KVBA_HOOK_DRY_RUN: dryRun ? "1" : "0", KVBA_HOOK_DEBUG: "1",
        KVBA_ENDPOINT: transcript, QODER_PROJECT_DIR: "/project-canary" },
    });
    assert.equal(child.status, 0);
    assert.doesNotMatch(child.stderr, /canary/);
    return { output: child.stdout, log: child.stderr.trim().split(/\r?\n/) };
  };
  const normalized = "[kvba-qoder] normalized tool.completed";
  const preview = debug(payload);
  assert.deepEqual(preview.log, [normalized]);
  const event = JSON.parse(preview.output);
  assert.equal(event.execution.command, payload.tool_input.command);
  assert.equal(event.execution.cwd, payload.tool_input.cwd);
  assert.equal(event.excerpt.diffHead, payload.tool_response);
  assert.deepEqual(debug({ hook_event_name: "unknown-canary\ninjected" }),
    { output: "", log: ["[kvba-qoder] skip/unrecognized"] });
  fs.writeFileSync(transcript, JSON.stringify({ port: 1, eventToken: "fake-canary" }));
  assert.deepEqual(debug(payload, false),
    { output: "", log: [normalized, "[kvba-qoder] tool.completed fail/post"] });
});

const both = [use("A"), use("B", desktop), result("A", 1), result("B", 0)];
test("explicit call IDs keep simultaneous executions and excerpts separate", () => {
  const a = run(both, "A");
  const b = run(both, "B", desktop);
  assert.equal(a.execution.exitCode, 1);
  assert.equal(a.excerpt.hasErrorPath, true);
  assert.equal(a.execution.cwd, web.dir_path);
  assert.equal(a.execution.outputRef, transcript + "#A");
  assert.equal(a.execution.outputExcerpt, "output-A");
  assert.equal(b.execution.exitCode, 0);
  assert.equal(b.execution.cwd, desktop.dir_path);
  assert.equal(b.execution.outputRef, transcript + "#B");
  assert.notEqual(a.id, b.id);
});

test("an explicit ID cannot borrow another call, argument, directory or session", () => {
  for (const event of [
    run(both, "absent"), run(both, "B"), run(both, "A", { ...web, command: "npm test -- unit" }),
    run([use("A"), result("B", 0)], "A"), run(both, "A", web, { session_id: "other" }),
    run([use("A"), { ...result("A", 0), sessionId: "other" }], "A"),
    run([use("A", web, "Write"), result("A", 0)], "A"),
    run([use("A"), result("A", 0)], "A", { ...web, cwd: desktop.dir_path }),
  ]) {
    unknown(event);
    assert.equal(event.execution.outputRef, "");
    assert.equal(event.execution.outputExcerpt, "");
  }
});

test("only unique, ordered calls can back a structured result", () => {
  const combined = result("A", 0);
  combined.message.content.push({type: "tool_result", tool_use_id: "B"});
  for (const rows of [
    [use("A"), use("B"), combined], [use("A"), use("A"), result("A", 0)],
    [result("A", 0), use("A")], [use("A"), result("A", 1), result("A", 0)],
  ]) unknown(run(rows, "A"));
});

test("mixed-session transcripts need both records attributed to the same session", () => {
  const foreignUse = { ...use("A"), sessionId: "other" };
  const foreignResult = { ...result("A", 0), sessionId: "other" };
  const bothSessions = [use("A"), result("A", 1), foreignUse, foreignResult];
  assert.equal(run(bothSessions, "A").execution.exitCode, 1);
  assert.equal(run(bothSessions, "A", web, {session_id: "other"}).execution.exitCode, 0);
  unknown(run([use("A"), foreignUse, { ...result("A", 0), sessionId: undefined }], "A"));
  unknown(run([foreignUse, { ...use("A"), sessionId: undefined }, result("A", 0)], "A"));
});

test("legacy hooks may use a unique command and directory, never the latest result", () => {
  assert.equal(run(both).execution.exitCode, 1);
  assert.equal(run(both, undefined, desktop).execution.exitCode, 0);
  unknown(run([use("A"), result("A", 1), use("C"), result("C", 0)]));
  unknown(run([use("A"), result("A", 0), use("pending")]));
  unknown(run([use("A"), result("A", 0), '{"type":"assistant"']));
  unknown(run(both, undefined, { command: "npm test" }));
  unknown(run(both, undefined, { ...web, command: "npm test -- integration" }));
});

test("a partial transcript cannot establish a unique legacy match", () => {
  const prefix = { type: "other", data: "x".repeat(512 * 1024) };
  const rows = [use("X"), result("X", 1), prefix, use("A"), result("A", 0)];
  unknown(run(rows));
  unknown(run(rows, "X"));
  assert.equal(run(rows, "A").execution.exitCode, 0);
});

test("conflicting result metadata cannot override the original invocation", () => {
  for (const fields of [
    { cwd: desktop.dir_path }, { command: "npm test --also" },
    { toolUseId: "other" }, { session_id: "other" }, { kind: "write" },
  ]) unknown(run([use("A"), result("A", 0, fields)], "A"));
  unknown(run([use("A"), use("A", desktop), result("A", 0)]));
  unknown(run([use("A"), result("A", 0)], undefined, web, { toolUseId: "missing" }));
  unknown(run([use("A"), result("A", 0)], "A", web, { toolUseId: "B" }));
  const alias = { cmd: web.command, cwd: web.dir_path };
  const ev = run([use("A", alias, "run_in_terminal"), result("A", 1, { kind: "bash" })], "A");
  assert.equal(ev.execution.exitCode, 1);
});

test("the CI transcript remains usable without inventing an execution directory", () => {
  const ev = run(null, undefined, { command: "cargo test" }, { session_id: "ci" });
  assert.equal(ev.execution.id, "call-1");
  assert.equal(ev.execution.exitCode, 1);
  assert.equal(ev.execution.resultSource, "transcript");
  assert.equal(ev.projectPath, "/sample");
  assert.equal(ev.execution.cwd, "");
  unknown(run(null, undefined, { command: "cargo test", dir_path: "/sample" }));
  const fromCall = run(both, "A", { command: "npm test" });
  assert.equal(fromCall.execution.cwd, web.dir_path);
  assert.equal(fromCall.execution.exitCode, 1);
});

test("interruptions, signals and incomplete process metadata never create a pass", () => {
  for (const extra of [{ interrupted: true }, { signal: "SIGTERM" }, { processStarted: false }]) {
    const ev = run([use("A"), result("A", 0, extra)], "A");
    unknown(ev);
    assert.equal(ev.excerpt.hasErrorPath, true);
  }
  for (const code of ["0", null, 0.5, 2 ** 31]) unknown(run([use("A"), result("A", code)], "A"));
  unknown(run(both, "B", desktop, { hook_event_name: "PostToolUseFailure" }));
});

test("tool identities use the complete call ID, command and directory", () => {
  const now = 1797667200000;
  const common = "a".repeat(128);
  const a = run([], common + "A", web, {}, now);
  const b = run([], common + "B", web, {}, now);
  assert.notEqual(a.id, b.id);
  assert.equal(a.id, run([], common + "A", web, {}, now + 3000).id);
  assert.notEqual(a.id, run([], common + "A", web, { session_id: "different" }, now).id);
  const legacy = [web, desktop, {command:"npm test " + common + "A"}, {command:"npm test " + common + "B"}]
    .map(input => run([], undefined, input, {}, now));
  assert.equal(new Set(legacy.map(e => e.id)).size, 4);
  assert.equal(new Set(legacy.map(e => e.execution.id)).size, 4);
});

test("Stop identifies independent turns and replayed delivery without relying on the clock", () => {
  const now = 1797667200000;
  const stop = (rows, details, at = now) => run(rows, undefined, {}, { hook_event_name: "Stop", ...details }, at).id;
  const first = stop([], { turn_id: "one" });
  assert.equal(first, stop([], { turn_id: "one" }, now + 2000));
  assert.notEqual(first, stop([], { turn_id: "two" }));
  assert.notEqual(first, stop([], { turn_id: "one", session_id: "other" }));
  assert.notEqual(first, stop([], { turn_id: "one", hook_event_name: "SubagentStop" }));
  const end = { type: "assistant", sessionId: "demo", uuid: "done", message: { content: [] } };
  assert.equal(stop([end]), stop([end], {}, now + 2000));
  assert.notEqual(stop([end]), stop([{ ...end, uuid: "other" }]));
  assert.notEqual(stop([]), stop([]));
});
