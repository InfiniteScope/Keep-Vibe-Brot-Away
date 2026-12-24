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
  const { started, finished, killed, checkpoints, interrupted, candidates, winners, prompts, granted, rejected, migrations } = counts;
  const balanced = table => table && typeof table === "object" && !Array.isArray(table)
    && Object.values(table).every(positive) && Object.values(table).reduce((a, b) => a + b, 0) === killed;
  if (![started, finished, killed].every(positive) || started !== finished + killed
      || !balanced(checkpoints) || !balanced(interrupted)) return null;

  // A crash loop alone can produce the expected file checkpoints without
  // ever racing competing writers. Verify the separate contention results.
  const races = rounds === 1 ? 3 : 16;
  const writes = rounds === 1 ? 2 : 16;
  if (![1, 4].includes(rounds) || candidates !== races * 6 || winners !== races
      || prompts !== writes * 6 || granted !== writes * 12 + 1 || rejected !== writes * 12 - 1
      || finished < candidates + prompts + 6 || migrations !== rounds * 2) return null;
  for (const phase of ["synced", "replaced"]) {
    const backups = Object.entries(checkpoints)
      .filter(([name]) => /^cognition\.v2-[0-9a-f]{16}\.json\/(synced|replaced)$/.test(name) && name.endsWith("/" + phase))
      .reduce((sum, [, n]) => sum + n, 0);
    if (backups < rounds) return null;
  }

  const files = ["cognition.json", "queue.json", "history.json", "budget.json", ".kvba-resolution.json",
    "batch.json", "cooldown.json", "stats.json", "secrets.enc", "settings.json", "decision-log.jsonl"];
  const minimum = { restart: 1, answer: 1, mute: 1, insert: 1, prompt: 2, provider: 2,
    settings: 2, deferred: 1, budget: 2, "decision-log": 2, vault: 2 };
  if (windows) {
    files.push("events.log");
    Object.assign(minimum, { http: 1, turn: 4, handoff: 4, immediate: 1 });
  }
  const extra = ["next-prompt.md/locked", "next-prompt.md/flushed", "queue.json/settled", "batch.json/delivered",
    "vault-note.md/staged", "vault-note.md/linked"];
  return interrupted.snapshot >= 2
    && Object.entries(minimum).every(([id, min]) => interrupted[id] >= rounds * min)
    && files.every(file => ["synced", "replaced"].every(phase => checkpoints[file + "/" + phase] >= rounds))
    && extra.every(key => checkpoints[key] >= rounds) ? counts : null;
}
