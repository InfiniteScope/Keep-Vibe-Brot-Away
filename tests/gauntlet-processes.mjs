import assert from "node:assert/strict";
import test from "node:test";
import { processProof } from "../tools/gauntlet-processes.mjs";

// Small synthetic logs exercise the verifier only. Process drills provide
// the actual measurements in separate, freshly created evidence directories.
function sample(windows = true, rounds = 1) {
  const checkpoints = {};
  for (const name of ["cognition.json", "history.json", "queue.json", "stats.json", "cooldown.json", "batch.json",
    "budget.json", "secrets.enc", "settings.json", "decision-log.jsonl", ".kvba-resolution.json", ...(windows ? ["events.log"] : [])]) {
    for (const phase of ["synced", "replaced"]) checkpoints[name + "/" + phase] = 2 * rounds;
  }
  for (const key of ["queue.json/settled", "batch.json/delivered", "next-prompt.md/locked", "next-prompt.md/flushed"]) {
    checkpoints[key] = rounds;
  }
  const total = table => Object.values(table).reduce((a, b) => a + b, 0);
  const interrupted = { snapshot: 2 };
  for (const name of ["mute", "deferred", "insert", "answer", "prompt", "settings", "provider", "budget", "decision-log",
    ...(windows ? ["turn", "http", "handoff"] : [])]) interrupted[name] = 4 * rounds;
  const killed = total(checkpoints);
  interrupted.restart = killed - total(interrupted);
  return { started: killed + 8, finished: 8, killed, checkpoints, interrupted };
}
const log = data => "running 1 test\r\nkvba-processes " + JSON.stringify(data) + "\r\ntest result: ok.\r\n";

test("accepts the platform's complete worker proof and a four-round stress proof", () => {
  for (const windows of [true, false]) for (const rounds of [1, 4]) {
    const data = sample(windows, rounds);
    assert.deepEqual(processProof(log(data), windows, rounds), data);
  }
  assert.equal(processProof(log(sample(false)), true, 1), null);
  assert.equal(processProof(log(sample()), true, 4), null);
});

test("a successful test line cannot substitute for unique, parseable measurements", () => {
  for (const input of ["test result: ok.", "kvba-processes {invalid}", "kvba-processes {}", log(sample()) + log(sample())]) {
    assert.equal(processProof(input, true, 1), null);
  }
});

test("checks both totals and named recovery coverage", () => {
  for (const mutate of [
    s => { s.finished++; },
    s => { s.interrupted.restart++; },
    s => { s.checkpoints["queue.json/settled"]++; },
    s => { s.started = String(s.started); },
    s => { s.interrupted = null; },
    s => { s.checkpoints = []; },
    s => { s.interrupted.restart += s.interrupted.mute; delete s.interrupted.mute; },
    s => { s.interrupted.handoff--; s.interrupted.restart++; },
    s => { s.checkpoints["queue.json/replaced"] += s.checkpoints["queue.json/synced"]; delete s.checkpoints["queue.json/synced"]; },
  ]) {
    const data = sample();
    mutate(data);
    assert.equal(processProof(log(data), true, 1), null);
  }
});
