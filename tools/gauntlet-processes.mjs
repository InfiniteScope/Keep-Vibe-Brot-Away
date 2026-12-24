// A zero exit code alone does not tell us which recovery path ran.
// Require independent accounting by operation and by publication boundary.
const positive = n => Number.isSafeInteger(n) && n > 0;

export function processProof(output, windows, rounds) {
  const lines = [...output.matchAll(/^kvba-processes (\{.*\})$/gm)];
  if (lines.length !== 1 || !positive(rounds)) return null;
  let counts;
  try {
    counts = JSON.parse(lines[0][1]);
  } catch {
    return null;
  }
  const { started, finished, killed, checkpoints, interrupted } = counts;
  const balanced = table => table && typeof table === "object" && !Array.isArray(table)
    && Object.values(table).every(positive) && Object.values(table).reduce((a, b) => a + b, 0) === killed;
  if (![started, finished, killed].every(positive) || started !== finished + killed
      || !balanced(checkpoints) || !balanced(interrupted)) return null;

  const files = ["cognition.json", "queue.json", "history.json", "budget.json", ".kvba-resolution.json",
    "batch.json", "cooldown.json", "stats.json", "secrets.enc", "settings.json", "decision-log.jsonl"];
  const minimum = { restart: 1, answer: 1, mute: 1, insert: 1, prompt: 2, provider: 2,
    settings: 2, deferred: 1, budget: 2, "decision-log": 2 };
  if (windows) {
    files.push("events.log");
    Object.assign(minimum, { http: 1, turn: 4, handoff: 4 });
  }
  const extra = ["next-prompt.md/locked", "next-prompt.md/flushed", "queue.json/settled", "batch.json/delivered"];
  return interrupted.snapshot >= 2
    && Object.entries(minimum).every(([id, min]) => interrupted[id] >= rounds * min)
    && files.every(file => ["synced", "replaced"].every(phase => checkpoints[file + "/" + phase] >= rounds))
    && extra.every(key => checkpoints[key] >= rounds) ? counts : null;
}
