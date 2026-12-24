// KVBA 前端共享类型(与 Rust 侧 serde camelCase 对齐)

/** 待答队列上限(与 Rust queue::MAX_PENDING 一致) */
export const MAX_PENDING = 3;
/** 优化提示词生成中的占位(与 Rust queue::PROMPT_PENDING_MARK 一致) */
export const PROMPT_PENDING_MARK = "(生成中)";
/** 每日 LLM 调用上限默认值(与 Rust Settings::default 一致) */
export const DEFAULT_DAILY_BUDGET = 80;

export type InsightType = "risk" | "decision" | "test-gap" | "explain" | "question";
export type EvidenceKind = "file" | "line" | "diff" | "test" | "event";
export type RiskLevel = "info" | "P2" | "P1" | "P0";

export interface Evidence { kind: EvidenceKind; ref: string; excerpt: string }

export interface Insight {
  id: string; workUnitId: string; type: InsightType; conclusion: string; evidence: Evidence[];
  importance: string; suggestedAction: string; riskLevel: RiskLevel; confidence: number;
  riskSignals?: ("externalApi" | "errorPath" | "todo")[];
}

type Source = { path: string; detail: string };
export interface ChangeReview {
  fileCount: number; comparedTo: number | null; initial?: boolean; examples?: Source[];
  committed?: { head: string; count: number; at: number };
  focus?: ({ question: string; fact: string; risk: string; check: string } | null)[];
  items: { kind: string; title: string; impact: string; check: string; sources: (Source & { line: number | null })[] }[];
}

export interface Card {
  id: string; type: "review" | "tips" | "awareness"; severity: Exclude<RiskLevel, "P2">;
  text: string; options: string[]; theme: string; projectPath: string; refFiles: string[]; refEventId: string;
  createdAt: number; status: "pending" | "answered" | "dismissed" | "stale" | "read";
  answer: string; optimizedPrompt: string; insight?: Insight; review?: ChangeReview;
}

interface ActivitySettings {
  codexProject: string | null; codexAllSessions: boolean; codexShowNames: boolean; paused: boolean;
}
export interface Settings extends ActivitySettings {
  provider: "openai" | "google" | "anthropic"; model: string; baseUrl: string | null;
  dailyBudget: number; autostart: boolean; p0ReplaceQueue: boolean;
  dockX: number | null; dockY: number | null; capsuleHidden: boolean;
}

export interface DecisionEntry {
  ts: number; level: string; pass: boolean; reason: string;
  branch: string | null; score: number | null; elapsedMs: number; project: string;
}
export interface Facts {
  framework: string; techStack: string[]; dirSummary: string; keyEntryPoints: string[];
  decisions: string[]; awarenessFacts: string[]; generatedAt: number;
}

export interface BudgetInfo { used: number; limit: number; rejected: number; warning: string | null }
export interface EndpointInfo { port: number; helloToken: string; eventToken: string }
export type CapsuleState = "idle" | "active" | "popup";

export interface SessionStatus {
  linked: boolean; projectName?: string; phase: "active" | "quiet" | "ended" | "interrupted";
  startedAt: number; lastActivityAt: number;
}
export interface PracticeSet {
  project: string | null;
  questions: { prompt: string; choices: [string, string, string]; correct: number; explanation: string; source: string; }[];
}

interface Counts {
  cardsCreated: number; answers: number; unsatisfied: number; cardsLlm: number; cardsTemplate: number; cardsEvidence: number;
}
export interface StatsInfo extends Counts, ActivitySettings {
  codexPending: number;
  codexCheck: "checking" | "gitError" | "clean" | "delivered" | "filtered" | "noFinding" | "unchanged" | null;
  codex: {
    phase: SessionStatus["phase"] | "waiting" | "unavailable"; lastActivityAt: number | null;
    sessions: SessionStatus[]; recent: SessionStatus[];
  };
  lastAgent: string | null; lastEventIn: number | null; eventsIngested: number;
  activeProject: string; capsuleState: CapsuleState; batched: number;
  cardWarning: string | null;
  todayAnswerRate: number; total: Counts & { answerRate: number };
}
