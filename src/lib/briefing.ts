import { invoke } from "@tauri-apps/api/core";

export interface Preferences { alias: string; timezone: string; learning: boolean }

export interface QqOptions {
  mode: "off" | "quiet" | "standard" | "live";
  dailyHour: number; quietStart: number; quietEnd: number;
  dialogue: boolean; source: boolean; model: boolean; excerpts: boolean;
}

export interface QqWatch {
  code: string; title: string; status: string; summary: string; updatedAt: string | null; paused: boolean;
}

export type WatchAction = {
  kind: "qqWatch"; revision: string; operation: "add" | "pause" | "resume" | "remove"; value: string;
};

interface Reading { title: string; summary: string; impact: string; nextAction: string; evidenceSummary: string; }

export interface Entry {
  id: string; revision: number; correctionOf: string | null;
  updatedAt: string; date: string; learning: boolean; pending: boolean; rechecked?: boolean; verification: "unknown" | "passed" | "failed";
  sources: string[]; reading: Reading;
}

interface Selection {
  id: string; at: string; category?: string; urgent: boolean; learning: boolean;
  title: string; description: string; reading?: Reading;
}

export interface Briefing {
  key: string; preferences: Preferences; today: string;
  items: Entry[]; selected: Selection[]; next: string | null;
  address: string;
  rss: null | {
    path: string; listening: boolean;
    credentials: { id: string; issued: string; kind: "basic" | "link" | "selected"; lastFetchedAt: string | null }[];
  };
  pages: null | {
    repo: string; site: string; revision: number; sentAt: string | null;
    delivery: { state: "idle" | "publishing" | "queued" | "error"; until?: string; error?: string };
  };
  vault: null | { root: string; folder: string; remaining: number; error: string | null };
  qq: null | {
    destination: string; revision: string; options: QqOptions; excerptsStale: boolean;
    watchRevision: string; watches: QqWatch[];
    state: { online: boolean; error: string | null; receivedAt: string | null; repliedAt: string | null; pushedAt?: string | null };
  };
}

type Output = { selected?: boolean; selectedCount?: number | null; next?: string | null; path: string; count: number; sample: string | null };
export type Code = { text: string; size: number; path: string };

export interface Preview extends Preferences {
  token: string; count: number; rss: Output | null; vault: Output | null;
  pages: (Output & { repo: string; next: string | null }) | null;
  qq: Output | null;
}

type Projects = { linked?: string | null; active: string | null; projects: Record<string, string> };
export type Proposal =
  | { kind: "preferences"; preferences: Preferences }
  | { kind: "rss" }
  | { kind: "readerLink"; origin: string; selected: boolean }
  | { kind: "pages"; repo: string }
  | { kind: "vault"; root: string; folder: string };
export type Action =
  | { kind: "confirm"; token: string }
  | { kind: "qqOptions"; revision: string; options: QqOptions }
  | WatchAction
  | { kind: "revoke"; id: string }
  | { kind: "disableRss" | "disableVault" | "disablePages" | "disableQq" | "retryQq" | "retry" };

export const briefing = {
  projects: () => invoke<Projects>("briefing_projects"),
  view: (key: string) => invoke<Briefing>("briefing_view", { key }),
  pair: (key: string) => invoke<Code>("briefing_pair", { key }),
  preview: (key: string, proposal: Proposal) => invoke<Preview>("briefing_preview", { key, proposal }),
  apply: (key: string, action: Action) => invoke<{ password: string | null; link: Code | null }>("briefing_apply", { key, action }),
  query: (key: string, command: string | null) => invoke<string | null>("briefing_query", { key, command }),
  qqStart: (key: string, port: number, token: string) =>
    invoke<{ ticket: string; code: string; bot: string; ttlSeconds: number }>("briefing_qq", { key, action: { kind: "start", port, token } }),
  qqPoll: (key: string, ticket: string) => invoke<Preview | null>("briefing_qq", { key, action: { kind: "poll", ticket } }),
  qqCancel: (key: string, ticket: string) => invoke<void>("briefing_qq", { key, action: { kind: "cancel", ticket } }),
};
