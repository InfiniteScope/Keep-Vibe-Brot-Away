import assert from "node:assert/strict";
import test from "node:test";
import { processProof } from "../tools/gauntlet-processes.mjs";

// Small synthetic logs exercise the verifier only. Process drills provide
// the actual measurements in separate, freshly created evidence directories.
function sample(windows = true, rounds = 1) {
  const checkpoints = {};
  for (const name of ["cognition.json", "history.json", "queue.json", "stats.json", "cooldown.json", "batch.json",
    "budget.json", "secrets.enc", "settings.json", "decision-log.jsonl", ".kvba-resolution.json",
    "cognition.v2-0123456789abcdef.json", ...(windows ? ["events.log"] : [])]) {
    for (const phase of ["synced", "replaced"]) checkpoints[name + "/" + phase] = 3 * rounds;
  }
  for (const key of ["queue.json/settled", "batch.json/delivered", "next-prompt.md/locked", "next-prompt.md/flushed",
    "vault-note.md/staged", "vault-note.md/linked"]) {
    checkpoints[key] = rounds;
  }
  const total = table => Object.values(table).reduce((a, b) => a + b, 0);
  const interrupted = { snapshot: 2 };
  for (const name of ["mute", "deferred", "insert", "answer", "prompt", "settings", "provider", "budget", "decision-log",
    "vault", ...(windows ? ["turn", "http", "handoff", "immediate"] : [])]) interrupted[name] = 4 * rounds;
  const killed = total(checkpoints);
  interrupted.restart = killed - total(interrupted);
  const winners = rounds === 1 ? 3 : 16, writes = rounds === 1 ? 2 : 16;
  const candidates = winners * 6, prompts = writes * 6, finished = candidates + prompts + 50;
  return { started: killed + finished, finished, killed, checkpoints, interrupted, winners, candidates, prompts,
    granted: writes * 12 + 1, rejected: writes * 12 - 1, migrations: rounds * 2 };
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
    s => { s.candidates--; },
    s => { s.winners++; },
    s => { s.granted++; s.rejected--; },
    s => { delete s.prompts; },
    s => { s.migrations = 0; },
    s => { s.interrupted.restart += s.interrupted.immediate; delete s.interrupted.immediate; },
    s => { s.checkpoints["vault-note.md/linked"]++; delete s.checkpoints["vault-note.md/staged"]; },
    s => {
      const name = "cognition.v2-0123456789abcdef.json/synced";
      s.checkpoints["cognition.json/synced"] += s.checkpoints[name];
      delete s.checkpoints[name];
    },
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
