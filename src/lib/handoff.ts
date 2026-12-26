import { invoke } from "@tauri-apps/api/core";

export type Period = "checkpoint" | "month";

export interface Citation {
  kind: string;
  path: string;
  line: number | null;
  label: string;
}

export interface Capability {
  id: string;
  name: string;
  purpose: string;
  input: string;
  output: string;
  boundary: string;
  next: string;
  dependencies: string[];
  evidence: Citation[];
  facets: Record<string, string>;
  needsReview: boolean;
}

export interface Change {
  kind: "added" | "removed" | "changed" | "resolved" | "review";
  title: string;
  detail: string;
  evidence: Citation[];
}

export interface Issue {
  id: string;
  title: string;
  detail: string;
  next: string;
  at: number;
  accepted: boolean;
  evidence: Citation[];
}

export interface Passed {
  id: string;
  label: string;
  scope?: string;
  limit?: string;
  at: number;
  detail: string;
  stale: boolean;
}

export interface PassGroup {
  kind: "current" | "history";
  items: Passed[];
}

// Never infer the directory or the type of check from a translated detail.
// Older projections without a scope remain readable as historical evidence.
export function currentPass(data: Handoff, pass: Passed) {
  return data.linked && data.reading?.current !== false && !!data.head && !data.dirty
    && pass.stale === false && !!pass.scope?.trim();
}

export function groupPasses(data: Handoff): PassGroup[] {
  const current: Passed[] = [], history: Passed[] = [];
  for (const pass of data.passed) (currentPass(data, pass) ? current : history).push(pass);
  const groups: PassGroup[] = [];
  if (current.length || !history.length) groups.push({ kind: "current", items: current });
  if (history.length) groups.push({ kind: "history", items: history });
  return groups;
}

export interface Observation {
  id: string;
  title: string;
  detail: string;
  scope: string;
  at: number;
  channel: string;
  evidence: Citation[];
}

export interface Scenario {
  question: string;
  fact: string;
  risk: string;
  check: string;
}

export interface DecisionInput {
  kind: "goal" | "constraint" | "decision" | "accept" | "link" | "merge" | "withdraw";
  text: string;
  reason: string;
  cost: string;
  capabilityId: string | null;
  subject: string | null;
  supersedes: string | null;
}

export interface Decision extends DecisionInput {
  id: string;
  at: number;
  version: number;
  active: boolean;
  expired?: boolean;
  stale: boolean;
}

export interface WorkHistory {
  count: number;
  note: string;
  brief?: string;
  highlights?: { text: string; commits: string[] }[];
  groups: {
    title: string;
    detail: string;
    commits: { id: string; at: number; subject: string; paths: string[] }[];
  }[];
}

export type Destination = "relationships" | "checks" | "decisions" | "changes" | "capabilities" | "coverage";
export interface Reading {
  current: boolean;
  checks: number;
  disputed?: boolean;
  flow: string | null;
  target: Destination;
  recent: string;
  net: string;
  rationale:
    | { source: "commit"; text: string; commit: string }
    | { source: "user"; id: string; text: string; reason: string; cost: string }
    | null;
}

export const isWorkflow = (cap: Capability) => cap.id.startsWith("flow-");

export interface ProjectRoute {
  title: string;
  channel: "diagram" | "http" | "ipc";
  group: number;
  nodeIds?: number[];
  steps: string[];
  messages: string[];
  evidence: Citation[];
}

export interface Tradeoff {
  title: string;
  decision: string;
  reason: string;
  cost: string;
  alternative: string;
  accepted: boolean;
  evidence: Citation[];
}

export interface ProjectContext {
  routes: ProjectRoute[];
  choices: Tradeoff[];
  notes?: { subject: string; source: Citation }[];
}

export interface Handoff {
  context?: ProjectContext;
  reading?: Reading;
  history?: WorkHistory | null;
  projectKey: string;
  version: number;
  saved: boolean;
  updatedAt: number;
  acknowledgedVersion: number | null;
  acknowledgedAt: number | null;
  name: string;
  purpose: string;
  head: string | null;
  dirty: boolean;
  linked: boolean;
  coverage: string[];
  next: string;
  comparison: { label: string; since: number | null; complete: boolean };
  capabilities: Capability[];
  changes: Change[];
  decisions: Decision[];
  pending: Issue[];
  passed: Passed[];
  observations: Observation[];
  scenarios: Scenario[];
}

export const handoff = {
  read: (projectKey: string, period: Period) =>
    invoke<Handoff>("project_handoff", { projectKey, period }),
  acknowledge: (projectKey: string, period: Period, version: number) =>
    invoke<Handoff>("acknowledge_handoff", { projectKey, period, version }),
  record: (projectKey: string, period: Period, version: number, entry: DecisionInput) =>
    invoke<Handoff>("record_project_decision", { projectKey, period, version, entry }),
};

export const kinds = {
  goal: "目标", constraint: "约束", decision: "决策", accept: "接受风险", link: "关联检查", merge: "合并线索", withdraw: "撤回记录",
};

const local = new Intl.DateTimeFormat("zh-CN", {
  year: "numeric", month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit", hour12: false,
});
export const when = (at: number) => local.format(at * 1000);
