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

// Only branches of the same diagram with the same path up to this point
// can stand beside one another. Never connect across diagrams by label.
export function branches(paths: ProjectRoute[], current: ProjectRoute, step: number) {
  const found = new Map<string, {index: number; name: string; message: string}>();
  if (step >= current.steps.length-1) return [];
  paths.forEach((path, index) => {
    if (path.group !== current.group || path.evidence[0]?.path !== current.evidence[0]?.path
      || !path.steps[step+1] || !current.steps.slice(0, step+1).every((s,i) => s === path.steps[i])
      || !current.messages.slice(0, step).every((s,i) => s === path.messages[i])) return;
    const name = path.steps[step+1], message = path.messages[step];
    if (name === current.steps[step+1] && message === current.messages[step]) return;
    const key = JSON.stringify([message, name]);
    if (!found.has(key)) found.set(key, {index, name, message});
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
