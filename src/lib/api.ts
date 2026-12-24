// 命令封装(统一 camelCase 参数 → Rust snake_case)
import { invoke } from "@tauri-apps/api/core";
import type { BudgetInfo, Card, ChangeReview, DecisionEntry, EndpointInfo, Facts, PracticeSet, Settings, StatsInfo } from "./types";

type SettingsPatch = Partial<Pick<Settings, "provider" | "baseUrl" | "model" | "dailyBudget" | "autostart" | "p0ReplaceQueue" | "paused">>;
type LeavePrompt = { id: string; count: number; action: "exit" | "disconnect" | "switch" };
const read = <T = void>(command: string) => () => invoke<T>(command);
const cardAction = (command: string) => (cardId: string) => invoke<void>(command, { cardId });

export const api = {
  settingsGet: read<Settings>("settings_get"),
  settingsPut: (patch: SettingsPatch) => invoke<void>("settings_put", { patch }),
  codexSetProject: (project: string | null, showAll = false, showNames = false) => invoke<boolean>("codex_set_project", { project, showAll, showNames }),
  codexLeavePrompt: read<LeavePrompt | null>("codex_leave_prompt"),
  codexResolveLeave: (id: string, discard: boolean) => invoke<void>("codex_resolve_leave", { id, discard }),
  codexRetry: read("codex_retry"),
  queueListen: read<Card[]>("queue_listen"),
  queueAnswer: (cardId: string, answer: string) => invoke<Card>("queue_answer", { cardId, answer }),
  queueMarkRead: cardAction("queue_mark_read"), queueDismiss: cardAction("queue_dismiss"),
  queueMuteTheme: cardAction("queue_mute_theme"),
  practiceQuestions: read<PracticeSet>("practice_questions"), reviewWorktree: read<ChangeReview>("review_worktree"),
  historyList: read<Card[]>("history_list"), decisionLogList: read<DecisionEntry[]>("decision_log_list"),
  factsGet: read<Facts | null>("facts_get"), endpointInfo: read<EndpointInfo>("endpoint_info"),
  budgetInfo: read<BudgetInfo>("budget_info"), llmTest: read<string>("llm_test_connection"),
  statsInfo: read<StatsInfo>("stats_info"),
  secretsPut: (provider: string, key: string) => invoke<void>("secrets_put", { provider, key }),
  secretsTest: read<string[]>("secrets_test"),
  dockSnap: (x: number, y: number) => invoke<[number, number]>("dock_snap", { x, y }),
  panelOpen: (mode: "active" | "popup" | "practice") => invoke<void>("panel_open", { mode }),
  panelClose: read("panel_close"), quitApp: read("quit_app"),
  capsuleHide: read("capsule_hide"), capsuleShow: read("capsule_show"),
  settingsOpen: (section?: "codex" | "handoff") => invoke<void>("settings_open", { section }),
  capsuleSetState: (capsuleState: "idle" | "active" | "popup") => invoke<void>("capsule_set_state", { capsuleState }),
};
