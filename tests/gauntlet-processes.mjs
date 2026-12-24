import assert from "node:assert/strict";
import test from "node:test";
import { processProof, timerProof } from "../tools/gauntlet-processes.mjs";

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
  if (!windows) {
    checkpoints["cognition.json/linked"] = 1;
    checkpoints["settings.invalid-0ab123456789abcd.json/linked"] = 1;
  }
  const interrupted = { snapshot: windows ? 2 : 3 };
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

test("timed restarts require a final reader and reconcile each acknowledged or recovered operation", () => {
  const good = { started: 97, finished: 1, killed: 96, acknowledged: 87, recovered: 13, committed: 100, journals: 23, temporaries: 44,
    acknowledgedInserts: 44, acknowledgedAnswers: 43, receipts: "a".repeat(87) + "r".repeat(13) };
  const row = data => "kvba-timers " + JSON.stringify(data) + "\r\n";
  assert.deepEqual(timerProof(row(good)), good);
  for (const invalid of [
    "", row(null), row([]), row(good) + row(good), row(good) + "kvba-timers {",
    ...[{ started: 96 }, { finished: 0 }, { killed: 95 }, { recovered: -1 }, { acknowledged: "87" },
      { acknowledged: 0, committed: 13 }, { committed: 99 }, { journals: 97 }, { temporaries: null },
      { receipts: "a".repeat(86) + "x" + "r".repeat(13) }, { receipts: null }, { journals: 0 },
      { acknowledgedInserts: 43, acknowledgedAnswers: 44 },
      { receipts: "ar", committed: 2, recovered: 1, acknowledged: 1, acknowledgedInserts: 1, acknowledgedAnswers: 0 },
      { receipts: "ra", committed: 2, recovered: 1, acknowledged: 1, acknowledgedInserts: 0, acknowledgedAnswers: 1 },
      { receipts: "aa", committed: 2, recovered: 0, acknowledged: 2, acknowledgedInserts: 1, acknowledgedAnswers: 1 },
    ].map(changes => row({ ...good, ...changes })),
  ]) assert.equal(timerProof(invalid), null);
  const odd = { ...good, receipts: "aar", committed: 3, recovered: 1, acknowledged: 2, acknowledgedInserts: 1, acknowledgedAnswers: 1 };
  assert.deepEqual(timerProof(row(odd)), odd);
});

test("accepts the platform's complete worker proof and a four-round stress proof", () => {
  for (const windows of [true, false]) for (const rounds of [1, 4]) {
    const data = sample(windows, rounds);
    assert.deepEqual(processProof(log(data), windows, rounds), data);
  }
  assert.equal(processProof(log(sample(false)), true, 1), null);
  assert.equal(processProof(log(sample()), true, 4), null);
});

test("Unix first publications interrupt the two-name phase for snapshots and settings backups", () => {
  for (const key of ["settings.invalid-0ab123456789abcd.json/linked", "cognition.json/linked"]) {
    const data = sample(false);
    data.checkpoints["cognition.json/synced"]++;
    delete data.checkpoints[key];
    assert.equal(processProof(log(data), false, 1), null);
  }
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
