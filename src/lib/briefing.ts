import { invoke } from "@tauri-apps/api/core";

export interface Preferences {
  alias: string;
  timezone: string;
  learning: boolean;
}

export interface Entry {
  id: string;
  revision: number;
  updatedAt: string;
  date: string;
  learning: boolean;
  pending: boolean;
  verification: "unknown" | "passed" | "failed";
  correctionOf: string | null;
  sources: string[];
  reading: {
    title: string;
    summary: string;
    impact: string;
    nextAction: string;
    evidenceSummary: string;
  };
}

export interface Briefing {
  key: string;
  preferences: Preferences;
  today: string;
  items: Entry[];
  address: string;
  rss: null | {
    path: string;
    listening: boolean;
    credentials: { id: string; issued: string }[];
  };
  vault: null | { root: string; folder: string; remaining: number; error: string | null };
}

type Output = { path: string; count: number; sample: string | null };

export interface Preview extends Preferences {
  token: string;
  count: number;
  rss: Output | null;
  vault: Output | null;
}

type Projects = { active: string | null; projects: Record<string, string> };
export type Proposal =
  | { kind: "preferences"; preferences: Preferences }
  | { kind: "rss" }
  | { kind: "vault"; root: string; folder: string };
export type Action =
  | { kind: "confirm"; token: string }
  | { kind: "revoke"; id: string }
  | { kind: "disableRss" | "disableVault" | "retry" };

export const briefing = {
  projects: () => invoke<Projects>("briefing_projects"),
  view: (key: string) => invoke<Briefing>("briefing_view", { key }),
  preview: (key: string, proposal: Proposal) =>
    invoke<Preview>("briefing_preview", { key, proposal }),
  apply: (key: string, action: Action) =>
    invoke<{ password: string | null }>("briefing_apply", { key, action }),
  query: (key: string, command: string | null) =>
    invoke<string | null>("briefing_query", { key, command }),
};
