import { invoke } from "@tauri-apps/api/core";

export interface Preferences { alias: string; timezone: string; learning: boolean }

interface Reading { title: string; summary: string; impact: string; nextAction: string; evidenceSummary: string; }

export interface Entry {
  id: string; revision: number; correctionOf: string | null;
  updatedAt: string; date: string; learning: boolean; pending: boolean; verification: "unknown" | "passed" | "failed";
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
}

type Output = { selected?: boolean; selectedCount?: number | null; next?: string | null; path: string; count: number; sample: string | null };
export type Code = { text: string; size: number; path: string };

export interface Preview extends Preferences {
  token: string; count: number; rss: Output | null; vault: Output | null;
  pages: (Output & { repo: string; next: string | null }) | null;
}

type Projects = { active: string | null; projects: Record<string, string> };
export type Proposal =
  | { kind: "preferences"; preferences: Preferences }
  | { kind: "rss" }
  | { kind: "readerLink"; origin: string; selected: boolean }
  | { kind: "pages"; repo: string }
  | { kind: "vault"; root: string; folder: string };
export type Action =
  | { kind: "confirm"; token: string }
  | { kind: "revoke"; id: string }
  | { kind: "disableRss" | "disableVault" | "disablePages" | "retry" };

export const briefing = {
  projects: () => invoke<Projects>("briefing_projects"),
  view: (key: string) => invoke<Briefing>("briefing_view", { key }),
  pair: (key: string) => invoke<Code>("briefing_pair", { key }),
  preview: (key: string, proposal: Proposal) => invoke<Preview>("briefing_preview", { key, proposal }),
  apply: (key: string, action: Action) => invoke<{ password: string | null; link: Code | null }>("briefing_apply", { key, action }),
  query: (key: string, command: string | null) => invoke<string | null>("briefing_query", { key, command }),
};
