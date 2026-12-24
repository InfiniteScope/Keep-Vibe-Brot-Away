// A zero exit code alone does not tell us which recovery path ran.
// Require independent accounting by operation and by publication boundary.
const positive = n => Number.isSafeInteger(n) && n > 0;

function record(output, marker) {
  const lines = output.split(/\r?\n/).filter(line => line.startsWith(marker));
  if (lines.length !== 1) return null;
  try {
    const data = JSON.parse(lines[0].slice(marker.length));
    return data && typeof data === "object" && !Array.isArray(data) ? data : null;
  } catch {
    return null;
  }
}

export function timerProof(output) {
  const data = record(output, "kvba-timers ");
  if (!data) return null;
  const { started, finished, killed, acknowledged, recovered, committed, journals, temporaries,
    receipts, acknowledgedInserts, acknowledgedAnswers } = data;
  const possible = n => Number.isSafeInteger(n) && n >= 0 && n <= killed;
  if (killed !== 96 || finished !== 1 || started !== killed + finished
      || ![acknowledgedInserts, acknowledgedAnswers, recovered, journals].every(positive)
      || ![recovered, journals, temporaries].every(possible)
      || typeof receipts !== "string" || receipts.length !== committed || /[^ar]/.test(receipts)) return null;

  // The external witness alternates inserts and answers. A run where
  // every answer was interrupted has no proof of answer acknowledgement.
  const counts = [0, 0];
  for (let i = 0; i < receipts.length; i++) {
    if (receipts[i] === "a") counts[i % 2]++;
  }
  return counts[0] === acknowledgedInserts && counts[1] === acknowledgedAnswers
    && acknowledged === counts[0] + counts[1] && committed === acknowledged + recovered ? data : null;
}

export function processProof(output, windows, rounds) {
  const counts = record(output, "kvba-processes ");
  if (!counts || !positive(rounds)) return null;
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
      || migrations !== rounds * 2) return null;

  // Every interruption is followed by a successful append. Only initial
  // publication has a hard-link boundary. The rest cover both file states.
  const cuts = ["locked", "partial", "staged", "flushed"].map(phase => checkpoints["next-prompt.md/" + phase]);
  const linked = checkpoints["next-prompt.md/linked"];
  if (!cuts.every(n => n === 2 * rounds) || linked !== rounds
      || interrupted.prompt !== cuts.reduce((sum, n) => sum + n, linked)
      || counts.prompt_retries !== interrupted.prompt || counts.prompt_waiters !== 2 * rounds
      || finished < candidates + prompts + 6 + interrupted.prompt) return null;
  for (const phase of ["synced", "replaced"]) {
    const backups = Object.entries(checkpoints)
      .filter(([name]) => /^cognition\.v2-[0-9a-f]{16}\.json\/(synced|replaced)$/.test(name) && name.endsWith("/" + phase))
      .reduce((sum, [, n]) => sum + n, 0);
    if (backups < rounds) return null;
  }

  const files = ["cognition.json", "queue.json", "history.json", "budget.json", ".kvba-resolution.json",
    "batch.json", "cooldown.json", "stats.json", "secrets.enc", "settings.json", "decision-log.jsonl"];
  const minimum = { restart: 1, answer: 1, mute: 1, insert: 1, provider: 2,
    settings: 2, deferred: 1, budget: 2, "decision-log": 2, vault: 2 };
  if (windows) {
    files.push("events.log");
    Object.assign(minimum, { http: 1, turn: 4, handoff: 4, immediate: 1 });
  } else {
    // The Unix no-replace operation has an extra two-name commit point.
    if (!(interrupted.snapshot >= 3 && checkpoints["cognition.json/linked"] === 1)
        || !Object.keys(checkpoints).some(key => /^settings\.invalid-[0-9a-f]{16}\.json\/linked$/.test(key))) return null;
  }
  const extra = ["queue.json/settled", "batch.json/delivered", "vault-note.md/staged", "vault-note.md/linked"];
  return interrupted.snapshot >= 2
    && Object.entries(minimum).every(([id, min]) => interrupted[id] >= rounds * min)
    && files.every(file => ["synced", "replaced"].every(phase => checkpoints[file + "/" + phase] >= rounds))
    && extra.every(key => checkpoints[key] >= rounds) ? counts : null;
}
