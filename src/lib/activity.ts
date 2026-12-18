import { computed, onMounted, onUnmounted, ref } from "vue";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import type { StatsInfo } from "./types";

export function timeAgo(ts: number, now: number) {
  const age = Math.max(0, Math.floor(now - ts));
  if (age < 10) return "刚刚";
  if (age < 60) return `${age} 秒前`;
  if (age < 3600) return `${Math.floor(age / 60)} 分钟前`;
  if (age < 86400) return `${Math.floor(age / 3600)} 小时前`;
  return `${Math.floor(age / 86400)} 天前`;
}

const phases = {
  active: ["Codex 正在工作", "当前仓库的回合结束后，KVBA 会检查 Git 变更，把值得关注的内容放进队列。"],
  quiet: ["正在等 Codex 更新", "已有一段时间没有新记录。收到回合结束信号后才会检查变更。"],
  waiting: ["等待 Codex 回合", "在这个仓库中给 Codex 发一条任务，进行中的回合会自动显示。"],
  ended: ["Codex 回合已结束", "当前没有待看卡片。只有符合投递条件的变更才会进入队列。"],
  interrupted: ["Codex 回合已中断", "这个回合不会生成卡片。下次开始任务时会自动恢复检测。"],
  unavailable: ["无法检测 Codex", "请检查仓库目录和本机 Codex 会话目录是否可用。"],
} as const;

const checks = {
  checking: "正在检查这个仓库的 Git 变更。",
  gitError: "已收到结束信号，但读取 Git 变更失败。请检查仓库路径和 Git 是否可用。",
  clean: "回合结束时，Git 工作区没有可见变更。这一轮没有生成卡片。",
  delivered: "本轮已投递过卡片。已处理的卡片可以在设置的「历史」中查看。",
  noFinding: "工作区有改动，暂时没有足够的依据说明行为变化。",
  unchanged: "和上次记录相比，没有识别到新的行为变化。",
  filtered: "已检测到变更，本轮没有投递新卡片。重复内容、冷却或暂停提问都可能影响投递。",
};

export function projectName(path?: string | null) {
  return path?.split(/[/\\]/).filter(Boolean).pop() ?? "";
}

function describe(stats: StatsInfo | null, now: number, failed: boolean) {
  let title = failed ? "暂时无法读取活动" : "正在检查活动";
  let detail = failed ? "点击重试，或重新打开面板。" : "";
  let path = "";
  let last: number | null = null;
  let active = false;
  const sessions = stats?.codexProject ? stats.codex.sessions ?? [] : [];
  const recent = stats?.codexProject ? stats.codex.recent ?? [] : [];
  const activeCount = sessions.filter(s => s.phase === "active").length;
  const external = sessions.some(s => !s.linked);
  if (stats?.codexProject) {
    path = stats.codexProject;
    last = stats.codex.lastActivityAt;
    const phase = stats.codex.phase;
    [title, detail] = phases[phase];
    active = activeCount > 0 || phase === "active";
    if (phase === "ended" && stats.codexCheck) detail = checks[stats.codexCheck];
    if (sessions.length) {
      if (sessions.length > 1 && activeCount < sessions.length) {
        title = `Codex · ${sessions.length} 个会话 · ${activeCount} 个进行中`;
      } else if (activeCount) {
        title = `Codex · ${activeCount} 个会话进行中`;
      } else if (external) {
        title = phases[sessions[0].phase][0];
      }
      if (external && (phase === "waiting" || phase === "active")) {
        detail = phase === "active"
          ? "当前仓库的回合结束后会检查 Git 变更。其他目录只显示状态。"
          : "当前仓库还没有新回合。其他目录只显示状态，不会生成卡片。";
      }
    }
  } else if (stats?.eventsIngested && stats.lastEventIn) {
    path = stats.activeProject;
    last = stats.lastEventIn;
    const names: Record<string, string> = { "claude-code": "Claude Code", opencode: "opencode", codex: "Codex", trae: "Trae" };
    title = `已收到 ${names[stats.lastAgent ?? ""] ?? "Agent"} 事件`;
    detail = "目前没有待看卡片。回合结束后，符合条件的洞察会进入队列。";
  } else if (stats) {
    title = "等待 Agent 活动";
    detail = "还没有收到项目事件。使用 Codex 时，可以在这里连接一个本机仓库。";
  }
  if (stats?.paused) detail = "提问已暂停。KVBA 会继续记录活动，恢复提问后才会投递新卡片。";
  return { title, detail, active, sessions, recent, project: projectName(path), ago: last ? timeAgo(last, now) : "" };
}

// The three webviews live as long as the process. Refresh on actual changes
// without refetching an in-progress settings form or polling the filesystem.
export function useActivity() {
  const stats = ref<StatsInfo | null>(null);
  const failed = ref(false);
  const now = ref(Date.now() / 1000);
  const activity = computed(() => describe(stats.value, now.value, failed.value));
  let timer: ReturnType<typeof setInterval> | undefined;
  let unlisten: (() => void) | undefined;
  let version = 0;
  let disposed = false;
  async function refreshActivity() {
    const request = ++version;
    const snapshot = await api.statsInfo().catch(() => null);
    if (disposed || request !== version) return;
    now.value = Date.now() / 1000;
    failed.value = !snapshot;
    stats.value = snapshot;
  }
  onMounted(async () => {
    timer = setInterval(() => { now.value = Date.now() / 1000; }, 5000);
    const off = await listen("activity:changed", refreshActivity).catch(() => undefined);
    if (disposed) return off?.();
    unlisten = off;
    await refreshActivity();
  });
  onUnmounted(() => {
    disposed = true;
    clearInterval(timer);
    unlisten?.();
  });
  return { stats, activity, failed, now, refreshActivity };
}
