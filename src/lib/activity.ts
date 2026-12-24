import { computed, onMounted, onUnmounted, ref } from "vue";
import { useEvent, useSnapshot } from "./ui";
import { api } from "./api";
import type { StatsInfo } from "./types";

export const clock = new Intl.DateTimeFormat("zh-CN", { hour: "2-digit", minute: "2-digit", hour12: false });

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

export const projectName = (path?: string | null) => path?.split(/[/\\]/).filter(Boolean).pop() ?? "";

function describe(stats: StatsInfo | null, now: number, failed: boolean) {
  let title = failed ? "暂时无法读取活动" : "正在检查活动";
  let detail = failed ? "点击重试，或重新打开面板。" : "";
  const codex = stats?.codexProject ? stats.codex : undefined;
  const sessions = codex?.sessions ?? [], recent = codex?.recent ?? [];
  const path = codex ? stats?.codexProject : stats?.eventsIngested && stats.lastEventIn ? stats.activeProject : "";
  const last = codex ? codex.lastActivityAt : stats?.eventsIngested && stats.lastEventIn;
  const count = sessions.filter(s => s.phase === "active").length;
  const active = count > 0 || codex?.phase === "active";
  if (codex) {
    const { phase } = codex;
    const external = sessions.some(s => !s.linked);
    [title, detail] = phases[phase];
    if (sessions.length > 1 && count < sessions.length) title = `Codex · ${sessions.length} 个会话 · ${count} 个进行中`;
    else if (count) title = `Codex · ${count} 个会话进行中`;
    else if (external) title = phases[sessions[0].phase][0];
    if (phase === "ended" && stats?.codexCheck) detail = checks[stats.codexCheck];
    if (external && phase === "active") detail = "当前仓库的回合结束后会检查 Git 变更。其他目录只显示状态。";
    if (external && phase === "waiting") detail = "当前仓库还没有新回合。其他目录只显示状态，不会生成卡片。";
  } else if (stats && last) {
    const names: Record<string, string> = { "claude-code": "Claude Code", opencode: "opencode", codex: "Codex", qoder: "Qoder" };
    title = `已收到 ${names[stats.lastAgent ?? ""] ?? "Agent"} 事件`;
    detail = "目前没有待看卡片。回合结束后，符合条件的洞察会进入队列。";
  } else if (stats) {
    title = "等待 Agent 活动";
    detail = "还没有收到项目事件。使用 Codex 时，可以在这里连接一个本机仓库。";
  }
  if (codex && stats?.codexPending) {
    title = `${stats.codexPending} 条 Codex 事件尚未保存`;
    detail = "请检查仓库和 KVBA 数据目录。保持连接会自动重试，断开或退出会丢失这些事件。";
  } else if (stats?.paused) detail = "提问已暂停。KVBA 会继续记录活动，恢复提问后才会投递新卡片。";
  const project = projectName(path), list = sessions.length || recent.length ? { sessions, recent, project, now } : null;
  return { title, detail, active, sessions, recent, project, list, ago: last ? timeAgo(last, now) : "" };
}

// The three webviews live as long as the process. Refresh on actual changes
// without refetching an in-progress settings form or polling the filesystem.
export function useActivity() {
  const { data: stats, error, refresh } = useSnapshot(api.statsInfo, null);
  const failed = computed(() => !!error.value);
  const now = ref(Date.now() / 1000);
  const activity = computed(() => describe(stats.value, now.value, failed.value));
  const tick = () => { now.value = Date.now() / 1000; };
  const refreshActivity = () => refresh().then(tick);
  const timer = setInterval(tick, 5000);
  useEvent("activity:changed", refreshActivity);
  onMounted(refreshActivity);
  onUnmounted(() => clearInterval(timer));
  return { stats, activity, failed, now, refreshActivity };
}
