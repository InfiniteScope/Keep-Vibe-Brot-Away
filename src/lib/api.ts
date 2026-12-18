// 命令封装(统一 camelCase 参数 → Rust snake_case)
import { invoke } from "@tauri-apps/api/core";
import type {
  BudgetInfo,
  Card,
  ChangeReview,
  DecisionEntry,
  EndpointInfo,
  Facts,
  PracticeSet,
  Settings,
  StatsInfo,
} from "./types";

export const api = {
  settingsGet: () => invoke<Settings>("settings_get"),
  settingsPut: (patch: Partial<Settings>) => invoke<void>("settings_put", { patch }),
  codexSetProject: (project: string | null, showAll = false, showNames = false) =>
    invoke<void>("codex_set_project", { project, showAll, showNames }),
  queueListen: () => invoke<Card[]>("queue_listen"),
  queueAnswer: (cardId: string, answer: string) =>
    invoke<Card>("queue_answer", { cardId, answer }),
  queueDismiss: (cardId: string) => invoke<void>("queue_dismiss", { cardId }),
  queueMuteTheme: (cardId: string) => invoke<void>("queue_mute_theme", { cardId }),
  practiceQuestions: () => invoke<PracticeSet>("practice_questions"),
  reviewWorktree: () => invoke<ChangeReview>("review_worktree"),
  queueMarkRead: (cardId: string) => invoke<void>("queue_mark_read", { cardId }),
  decisionLogList: () => invoke<DecisionEntry[]>("decision_log_list"),
  historyList: () => invoke<Card[]>("history_list"),
  factsGet: () => invoke<Facts | null>("facts_get"),
  endpointInfo: () => invoke<EndpointInfo>("endpoint_info"),
  budgetInfo: () => invoke<BudgetInfo>("budget_info"),
  llmTest: () => invoke<string>("llm_test_connection"),
  statsInfo: () => invoke<StatsInfo>("stats_info"),
  secretsPut: (provider: string, key: string) =>
    invoke<void>("secrets_put", { provider, key }),
  secretsTest: () => invoke<string[]>("secrets_test"),
  dockSnap: (x: number, y: number) => invoke<[number, number]>("dock_snap", { x, y }),
  panelOpen: (mode: "active" | "popup" | "practice") => invoke<void>("panel_open", { mode }),
  panelClose: () => invoke<void>("panel_close"),
  capsuleHide: () => invoke<void>("capsule_hide"),
  capsuleShow: () => invoke<void>("capsule_show"),
  settingsOpen: (section?: "codex") => invoke<void>("settings_open", { section }),
  capsuleSetState: (capsuleState: "idle" | "active" | "popup") =>
    invoke<void>("capsule_set_state", { capsuleState }),
  quitApp: () => invoke<void>("quit_app"),
};
