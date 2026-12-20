import type { Citation, Decision, ProjectRoute, Tradeoff } from "./handoff";

export type Topic = "diagram" | "choice" | "code";
export type Choice = Tradeoff & { personal?: Decision };

export function availableChoices(records: Decision[], choices: Tradeoff[]): Choice[] {
  const personal = records.filter(d => d.active && !d.stale && (d.kind === "decision" || d.kind === "constraint"));
  return [
    ...personal.map(d => ({
      title: d.text, decision: d.text, reason: d.reason, cost: d.cost, alternative: "",
      accepted: false, personal: d, evidence: [],
    })),
    ...choices,
  ];
}

export function sourceLines(evidence: Citation[]) {
  const lines = [...new Set(evidence.map(e => e.line).filter((n): n is number => n !== null))].sort((a,b) => a-b);
  const runs: number[][] = [];
  for (const n of lines) {
    const last = runs[runs.length - 1];
    if (last && last[1] + 1 === n) last[1] = n;
    else runs.push([n,n]);
  }
  return runs.map(([a,b]) => a === b ? String(a) : a + "–" + b).join(", ");
}

// Follow an explicit fork (same prefix) or join (same suffix). Older
// snapshots can show their paths, but labels alone cannot link two nodes.
export function branches(paths: ProjectRoute[], current: ProjectRoute, step: number, delta: 1 | -1) {
  const found = new Map<string, {index: number; at: number; name: string; message: string}>();
  const ids = current.nodeIds;
  if (!ids?.[step + delta]) return [];
  const incoming = delta < 0;
  const first = incoming ? step : 0;
  const last = incoming ? ids.length - 1 : step;
  paths.forEach((path, index) => {
    if (!path.nodeIds || path === current || path.group !== current.group
      || path.evidence[0]?.path !== current.evidence[0]?.path) return;
    const shift = incoming ? path.steps.length - ids.length : 0;
    const at = step + shift + delta;
    if (!path.nodeIds[at]) return;
    for (let i = first; i <= last; i++) {
      if (ids[i] !== path.nodeIds[i + shift] || current.steps[i] !== path.steps[i + shift]
        || (i < last && current.messages[i] !== path.messages[i + shift])) return;
    }
    const edge = incoming ? step - 1 : step;
    const label = path.steps[at], message = path.messages[edge + shift];
    if (path.nodeIds[at] === ids[step + delta] && message === current.messages[edge]) return;
    const name = label === current.steps[step + delta] && message === current.messages[edge]
      ? label + "（路径 " + (index + 1) + "）" : label;
    const key = JSON.stringify([message, path.nodeIds[at]]);
    if (!found.has(key)) found.set(key, {index, at, name, message});
  });
  return [...found.values()];
}

// A shared identifier is a reading aid only. Avoid joining on isolated,
// generic words or fragments of identifiers. Never consult file paths.
export function sharedTerms(label: string, choice: Choice): string | undefined {
  const text = [choice.decision, choice.reason, choice.cost].join("\n").toLowerCase();
  const terms = label.replaceAll("[]","").split(/\s+[+/]\s+|[、（）()]/).map(s => s.trim());
  const identifiers = label.match(/\b[A-Za-z][A-Za-z0-9_.-]{3,}\b/g) ?? [];
  for (const token of identifiers) {
    if (/[a-z][A-Z]|[_.]/.test(token)) terms.push(token);
  }
  for (const term of terms) {
    if (/^\p{Script=Han}{3,}$/u.test(term) && text.includes(term)) return term;
    if (term.length < 4 || !/^[\w.-]+(?: [\w.-]+)*$/.test(term) || !/[ ._-]|[a-z][A-Z]/.test(term)) continue;
    const pattern = term.replaceAll(".", "\\.");
    if (new RegExp("(?:^|[^a-z0-9_])" + pattern + "(?:$|[^a-z0-9_])", "i").test(text)) return term;
  }
}
