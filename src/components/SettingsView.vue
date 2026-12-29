<script setup lang="ts">
// 常驻设置窗口
import BriefingView from "./BriefingView.vue";
import SessionList from "./SessionList.vue";
import PendingLeave from "./PendingLeave.vue";
import { computed, nextTick, onMounted, reactive, ref, watch } from "vue";
import { useAction, useEvent, useFlash, useFocus, useSnapshot, writeClipboard } from "../lib/ui";
import { projectName, timeAgo, useActivity, clock } from "../lib/activity";
import { api } from "../lib/api";
import { cardDisplayText, cardKindPresentation } from "../lib/cardPresentation";
import { DEFAULT_DAILY_BUDGET, PROMPT_PENDING_MARK, type StatsInfo } from "../lib/types";

const tabs = { settings: "设置", briefing: "项目简报", history: "历史", log: "决策日志" };
const switches = { paused: "暂停提问", autostart: "开机自启", p0ReplaceQueue: "P0 可替换队列最旧卡" };
const scopes = { codexAllSessions: "显示其他目录的主会话状态", codexShowNames: "显示这些项目的文件夹名" };
const qqLaunch = ref(location.hash === "#qqbot");
const handoffLaunch = ref(false);
const tab = ref<keyof typeof tabs>(qqLaunch.value ? "briefing" : "settings");
const briefingPanel = ref<InstanceType<typeof BriefingView>>();

const providers = { openai: "OpenAI(兼容)", google: "Google Gemini", anthropic: "Anthropic Claude" };
const keys = reactive<Record<string, string>>(Object.create(null));
const [savedMsg, noteSaved] = useFlash(2400);
const saveProblem = ref("");
const editable = ["provider", "model", "baseUrl", "dailyBudget", "autostart", "p0ReplaceQueue", "paused"] as const;
type Field = typeof editable[number];
let writing: Field[] = [];
let revision = 0;
const committedAt = new Map<Field, number>();
const { data, error: loadError, refresh: loadAll } = useSnapshot(async () => {
  const startedAt = revision;
  const [settings, providers, budget, facts, ep] = await Promise.all([
    api.settingsGet(), api.secretsTest(), api.budgetInfo(), api.factsGet(), api.endpointInfo().catch(() => null),
  ]);
  const endpoint = ep?.port ? `127.0.0.1:${ep.port}` : "未启动";
  return { startedAt, settings: reactive(settings), original: reactive({ ...settings }), providers, budget, facts, endpoint };
}, null, true);
const s = computed(() => data.value?.settings);
const hasDraft = computed(() => {
  const form = data.value;
  return Object.values(keys).some(Boolean) || (form && editable.some(k => form.settings[k] !== form.original[k]));
});
// A focus read can straddle a write, even if only its budget reply was slow.
// Keep both sides of the comparison for those fields. Unrelated fields
// (especially a later tray pause) still receive the fresh snapshot.
watch(data, (fresh, previous) => {
  if (!fresh || !previous) return;
  for (const field of editable) {
    const stale = writing.includes(field) || (committedAt.get(field) ?? 0) > fresh.startedAt;
    if (stale) Object.assign(fresh.original, { [field]: previous.original[field] });
    if (stale || previous.settings[field] !== previous.original[field]) {
      Object.assign(fresh.settings, { [field]: previous.settings[field] });
    }
  }
}, { flush: "sync" });
watch(loadError, message => { if (message) noteSaved("载入失败：" + message); });
const { data: history, refresh: loadHistory, error: historyError, loading: readingHistory } = useSnapshot(api.historyList, [], true);
const { data: decisions, refresh: loadDecisions, error: logError, loading: readingLog } = useSnapshot(api.decisionLogList, [], true);
const { stats, activity, failed, now, refreshActivity } = useActivity();
const codexGroup = ref<HTMLElement>(), projectInput = ref(""), projectError = ref("");
const leave = ref<InstanceType<typeof PendingLeave>>();
const [projectBusy, changeProject] = useAction(message => { projectError.value = message; });
const connect = changeProject(async (...args: Parameters<typeof api.codexSetProject>) => {
  projectError.value = "";
  if (await api.codexSetProject(...args) === false) {
    await leave.value?.refresh();
    return;
  }
  projectInput.value = "";
  await refreshActivity();
});
const retry = changeProject(async () => {
  projectError.value = "";
  await api.codexRetry();
  noteSaved("已请求重试。保持连接会继续自动保存。");
});

async function changeScope(event: Event, names = false) {
  const input = event.target as HTMLInputElement, project = stats.value?.codexProject;
  if (!project) return;
  await connect(project, names || input.checked, names && input.checked);
  input.checked = (names ? stats.value?.codexShowNames : stats.value?.codexAllSessions) ?? false;
}

const refreshTab = () => ({ history: loadHistory, log: loadDecisions, settings: null, briefing: null })[tab.value]?.();
watch(tab, next => {
  if (next === "history") void refreshActivity();
  return refreshTab();
});

// settings_put in settings.rs rejects *after* committing only for this IPC
// warning. Do not infer a successful write from other errors or a later read.
const startupWarning = "设置已保存，系统自启选项未能更新。";
const [saving, submit] = useAction(message => { saveProblem.value = "保存失败：" + message; });
const save = submit(async (test: boolean = false) => {
  if (!data.value) return;
  saveProblem.value = "";
  noteSaved("");
  // The tray can change pause before the focus refresh comes back. Send
  // only fields the user edited, even when saving keys or testing a model.
  const { settings, original } = data.value;
  const fields = editable.filter(k => settings[k] !== original[k]);
  const submitted = Object.fromEntries(fields.map(k => [k, settings[k]] as const));
  const submittedKeys = Object.entries(keys);
  const patch = { ...submitted };
  if ("baseUrl" in patch) patch.baseUrl ||= null;
  if ("dailyBudget" in patch) patch.dailyBudget = Number(patch.dailyBudget) || DEFAULT_DAILY_BUDGET;
  writing = fields;
  try {
    await api.settingsPut(patch);
  } catch (error) {
    if (error !== startupWarning) throw error;
    saveProblem.value = startupWarning + (submittedKeys.some(([, key]) => key) ? "密钥尚未提交，请再次保存。" : "");
  } finally {
    writing = [];
  }
  // A failed key write cannot roll back the settings file. Advance its
  // baseline now, normalizing only inputs the user hasn't edited again.
  revision++;
  const form = data.value;
  if (!form) return;
  for (const field of fields) {
    committedAt.set(field, revision);
    if (form.settings[field] === submitted[field]) Object.assign(form.settings, { [field]: patch[field] });
  }
  Object.assign(form.original, patch);
  if (saveProblem.value) return;
  for (const [name, key] of submittedKeys) {
    if (!key) continue;
    try {
      await api.secretsPut(name, key);
    } catch (error) {
      saveProblem.value = `设置已保存，${name} 密钥保存失败：${String(error)}`;
      return;
    }
    if (keys[name] === key) keys[name] = "";
  }
  noteSaved(test ? "测试中…" : "已保存");
  await loadAll();
  if (test) noteSaved(await api.llmTest().then(text => "✔ " + text, e => "✘ " + String(e)));
});

const copyText = async (text: string) => noteSaved(await writeClipboard(text) ? "已复制" : "复制失败");

function fmtTime(ts: number) {
  const d = new Date(ts * 1000);
  if (!Number.isFinite(d.getTime())) return "时间未知";
  return `${d.getMonth() + 1}-${String(d.getDate()).padStart(2, "0")} ${clock.format(d)}`;
}

function summary(counts?: StatsInfo["total"] | StatsInfo | null) {
  const { cardsCreated = 0, answers = 0, unsatisfied = 0 } = counts ?? {};
  const rate = counts && ("answerRate" in counts ? counts.answerRate : counts.todayAnswerRate);
  return `发卡 ${cardsCreated} · 回答 ${answers} · 不满意 ${unsatisfied}` + (cardsCreated ? ` · 回答率 ${Math.round(rate ?? 0)}%` : "");
}

const capsuleStateLabel = { idle: "圆点(idle)", active: "横幅(active)", popup: "队列面板(popup)" };

onMounted(loadAll);
useEvent("settings:handoff", async () => {
  if (tab.value === "briefing") return briefingPanel.value?.openHandoff();
  qqLaunch.value = false;
  handoffLaunch.value = true;
  tab.value = "briefing";
});
useEvent("settings:qqbot", async () => {
  if (tab.value === "briefing") return briefingPanel.value?.openQq();
  qqLaunch.value = true;
  tab.value = "briefing";
});
watch(tab, value => { if (value !== "briefing") handoffLaunch.value = qqLaunch.value = false; });
useEvent("settings:codex", async () => {
  if (briefingPanel.value?.editing) return;
  tab.value = "settings";
  await nextTick();
  codexGroup.value?.scrollIntoView({ block: "start" });
  codexGroup.value?.focus({ preventScroll: true });
});
// 关闭设置窗口只会隐藏它，再次打开时更新当前内容。
useFocus(focused => focused && Promise.all([loadAll(), refreshActivity(), refreshTab()]));
</script>

<template>
  <div class="settings stack">
    <PendingLeave ref="leave" @resolved="refreshActivity" />
    <nav class="tabs flow compact" role="tablist">
      <button v-for="(label, id) in tabs" :key="id" role="tab" :aria-selected="tab === id"
        class="tab" :class="{ on: tab === id }" @click="tab = id">{{ label }}</button>
    </nav>

    <!-- 设置 -->
    <section v-if="tab === 'settings'" class="pane stack">
      <div class="scroller stack scrolling">
      <div v-if="!s || !data" class="empty">
        {{ loadError || "正在载入设置…" }}
        <button v-if="loadError" class="text" @click="loadAll()">重试</button>
      </div>
      <div v-else class="form-body stack">
      <section class="group codex" ref="codexGroup" tabindex="-1">
        <h2 class="group-title">Codex 本地接入</h2>
        <div v-if="failed" class="row">
          <span class="warn">暂时无法读取活动</span>
          <button class="text" @click="refreshActivity">重试</button>
        </div>
        <template v-else-if="stats?.codexProject">
          <div class="row">
            <strong :class="{ live: activity.active }" role="status">{{ activity.title }}</strong>
            <span v-if="!activity.sessions.length && activity.ago" class="hint">{{ activity.ago }}</span>
            <button class="outlined disconnect push" :disabled="projectBusy" @click="connect(null)">断开</button>
          </div>
          <SessionList v-if="activity.list" v-bind="activity.list" />
          <p>仅在下方仓库检查 Git 变更和生成卡片</p>
          <code class="proj">{{ activity.project }}</code>
          <p v-if="stats.codex.phase === 'unavailable'" class="warn">
            {{ activity.detail }}
            <button v-if="stats.codexPending" class="text" :disabled="projectBusy" @click="retry()">立即重试</button>
          </p>
            <template v-for="(label, field) in scopes" :key="field">
              <label v-if="field === 'codexAllSessions' || stats.codexAllSessions" class="row scope">
                <input type="checkbox" :checked="stats[field]" :disabled="projectBusy" @change="changeScope($event, field === 'codexShowNames')" />
                <span>{{ label }}</span>
              </label>
            </template>
          <p>其他目录不显示完整路径或会话标题，不读对话正文，不生成卡片。断开会停止检测，已保存的记录会保留。</p>
        </template>
        <template v-else-if="stats">
          <p>连接一个 Git 仓库。在本机核对会话目录、回合和时间，跳过对话正文。回合结束后检查仓库变更。</p>
          <form class="row" @submit.prevent="connect(projectInput.trim())">
            <input class="ctrl" v-model="projectInput" aria-label="Git 仓库根目录" placeholder="粘贴 Git 仓库根目录的绝对路径" autocomplete="off" spellcheck="false" />
            <button class="primary" :disabled="!projectInput.trim() || projectBusy">连接</button>
          </form>
        </template>
        <p v-else>正在读取活动…</p>
        <p class="warn" v-if="projectError" role="alert">{{ projectError }}</p>
      </section>
      <section class="group">
        <h2 class="group-title">模型(直连用户自配 API,密钥本地加密)</h2>
          <label class="row"><span>Provider</span>
            <select v-model="s.provider" class="ctrl">
              <option v-for="(label, id) in providers" :key="id" :value="id">{{ label }}</option>
            </select>
          </label>
        <label class="row"><span>模型名</span><input v-model="s.model" class="ctrl" placeholder="如 gpt-4o-mini / gemini-2.0-flash / claude-3-5-haiku" /></label>
        <label class="row"><span>自定义 BaseURL</span><input v-model="s.baseUrl" class="ctrl" placeholder="可填代理或中转地址，留空使用官方服务" /></label>
        <label class="row">
          <span>密钥({{ s.provider }})</span>
          <input v-model="keys[s.provider]" type="password" class="ctrl"
            :placeholder="data.providers.includes(s.provider) ? '已保存(留空=不改)' : '粘贴 API Key'" />
        </label>
        <p class="hint" v-if="data.providers.length">已配置 {{ data.providers.join("、") }}</p>
      </section>

      <section class="group">
        <h2 class="group-title">成本与行为</h2>
        <label class="row">
          <span>每日 LLM 调用上限</span>
          <input v-model.number="s!.dailyBudget" type="number" min="1" step="1" class="ctrl narrow" />
          <span v-if="!data.budget?.warning" class="hint">已用 {{ data.budget?.used ?? 0 }}/{{ data.budget?.limit ?? DEFAULT_DAILY_BUDGET }} 次</span>
        </label>
        <p v-if="data.budget?.warning" class="warn" role="alert">{{ data.budget.warning }}</p>
        <label class="row switch-row" v-for="(title, field) in switches" :key="field">
          <span>{{ title }}</span>
          <input v-model="s![field]" type="checkbox" class="switch" />
          <span class="hint" v-if="field === 'p0ReplaceQueue'">(默认关)</span>
        </label>
      </section>

      <section class="group">
        <h2 class="group-title">运行状态</h2>
        <div class="row"><span>本地端点</span><code>{{ data.endpoint }}</code></div>
        <div class="row">
          <span>事件链路</span>
          <span v-if="!stats">暂不可用</span>
          <span v-else-if="!stats.eventsIngested">本次运行尚无新增事件</span>
          <span v-else>本次运行 {{ stats.eventsIngested }} 条<template v-if="stats.lastEventIn"> · 最近接收于 {{ timeAgo(stats.lastEventIn, now) }}</template></span>
          </div>
        <div class="row"><span>活动项目</span><code class="proj">{{ projectName(stats?.activeProject) || "—" }}</code></div>
        <div class="row">
              <span>胶囊态</span><span>{{ capsuleStateLabel[stats?.capsuleState ?? "idle"] }}</span>
          <span class="hint">卡片已入队却看不见时,先看这里</span>
        </div>
        <div class="row"><span>今日</span><span>{{ summary(stats) }}</span></div>
        <div class="row"><span>出稿来源</span><span>本地证据 {{ stats?.cardsEvidence ?? 0 }} · LLM {{ stats?.cardsLlm ?? 0 }} · 本地模板 {{ stats?.cardsTemplate ?? 0 }}</span></div>
        <div class="row"><span>累计</span><span>{{ summary(stats?.total) }}<template v-if="stats?.batched"> · 攒批待发 {{ stats.batched }}</template></span></div>
        <div class="row"><span>框架事实</span><span>{{ data.facts?.framework || "暂无记录" }}</span></div>
      </section>

      </div>
      </div>
      <div v-if="s && data" class="save-row line">
        <button class="primary" :disabled="saving" @click="save()">保存</button>
        <button class="outlined" :disabled="saving" @click="save(true)">测试连接</button>
        <div class="saved" role="status">
          <span v-if="saveProblem" class="warn">{{ saveProblem }}</span>
          <Transition v-else name="fade"><span v-if="savedMsg">{{ savedMsg }}</span></Transition>
          <span v-if="hasDraft && !saving && !saveProblem" class="hint">有未保存的更改</span>
        </div>
      </div>
    </section>

    <BriefingView v-else-if="tab === 'briefing'" ref="briefingPanel" :open-qq-on-launch="qqLaunch" :open-handoff-on-launch="handoffLaunch" />

    <!-- 历史 -->
    <section v-else-if="tab === 'history'" class="scroller history stack scrolling">
      <p v-if="stats?.cardWarning" class="warn" role="alert">{{ stats.cardWarning }}</p>
      <div v-if="historyError" class="warn" role="alert">
        历史记录读取失败。{{ history.length ? "正在显示上次读取的记录。" : "" }}
        <button class="text" :disabled="readingHistory" @click="loadHistory(); refreshActivity()">重试</button>
      </div>
      <div v-else-if="!history.length && !stats?.cardWarning" class="empty">
        {{ readingHistory ? "正在读取历史记录…" : "还没有历史记录。回答过的卡片会出现在这里。" }}
      </div>
      <div v-for="c in history" :key="c.id" class="h-item">
        <div class="spread">
          <span class="chip bauhaus">{{ cardKindPresentation(c).label }}</span>
          <span class="h-time">{{ fmtTime(c.createdAt) }}</span>
        </div>
        <p class="h-text">{{ cardDisplayText(c) }}</p>
        <template v-if="c.review">
          <p class="h-answer">{{ c.review.items[0]?.impact }}</p>
          <p class="h-answer">验证方法 · {{ c.review.items[0]?.check }}</p>
          <details v-if="c.review.items.length > 1" class="h-answer">
            <summary>另外 {{ c.review.items.length - 1 }} 项变化</summary>
            <div v-for="item in c.review.items.slice(1)" :key="item.title" class="h-text">
                <strong>{{ item.title }}</strong><p>{{ item.impact }}</p><p>验证方法 · {{ item.check }}</p>
            </div>
          </details>
        </template>
        <template v-else>
          <p v-if="c.insight" class="h-answer">建议 · {{ c.insight.suggestedAction }}</p>
          <p class="h-answer">你的答复 · {{ c.status === "dismissed" && c.answer === "不再问这类" ? "暂停此类 1 小时" : c.answer || "—" }}</p>
        </template>
        <div v-if="c.optimizedPrompt && c.optimizedPrompt !== PROMPT_PENDING_MARK" class="h-prompts flow gap">
          <code class="h-prompt">{{ c.optimizedPrompt }}</code>
          <button class="text copy-btn" @click="copyText(c.optimizedPrompt)">复制</button>
        </div>
      </div>
    </section>

    <!-- 决策日志 -->
    <section v-else class="scroller log stack scrolling">
      <div v-if="logError" class="warn" role="alert">
        决策日志读取失败。{{ decisions.length ? "正在显示上次读取的记录。" : "" }}
        <button class="text" :disabled="readingLog" @click="loadDecisions()">重试</button>
      </div>
      <div v-else-if="!decisions.length" class="empty">{{ readingLog ? "正在读取决策日志…" : "暂无门控评估记录。" }}</div>
      <div v-for="(d, i) in decisions" :key="i" class="d-item" :class="{ pass: d.pass }">
        <div class="line gap">
          <span class="d-level">{{ d.level }}</span>
          <span class="d-verdict">{{ d.pass ? "通过" : "拒绝" }}</span>
          <span v-if="d.score !== null" class="d-score push">{{ d.score }} 分</span>
          <span class="d-time">{{ fmtTime(d.ts) }}</span>
        </div>
        <p class="d-reason">{{ d.reason }}</p>
        <p v-if="d.branch" class="d-branch">分支:{{ d.branch }} · 耗时 {{ d.elapsedMs }}ms</p>
      </div>
    </section>
  </div>
</template>

<style scoped>
.tab, .row, .ctrl, .h-text, .d-reason { font-size: var(--fs-md); }
.tab, .hint, .empty, .h-time, .d-score, .d-time, .d-branch { color: var(--subtle); }
.tab.on, .saved, .d-level { color: var(--primary); }
.group, .codex .ctrl, .ctrl { min-width: 0; }
.disconnect, .group-title, .hint, .empty, .h-time, .h-answer, .copy-btn, .d-level, .d-verdict, .d-score, .d-time, .d-branch {
  font-size: var(--fs-sm);
}
.settings { height: 100vh; background: var(--surface); }
.tabs { padding: 10px 14px 0; border-bottom: 1px solid var(--divider); }
.tab {
  padding: 8px 16px; font-weight: 500; border-bottom: 2px solid transparent;
  transition: color var(--dur-2) var(--ease-out), border-color var(--dur-2) var(--ease-out);
}
@media (max-width: 380px) {
  .tab { padding-inline: 7px; }
}
.tab:hover { color: var(--ink); }
.tab.on { color: var(--primary); font-weight: 600; border-bottom-color: var(--primary); }
.pane { flex: 1; min-height: 0; }
.scroller { min-height: 0; padding: 14px; gap: 14px; }
.form-body { gap: 14px; }
.group { border: 1px solid var(--divider); border-radius: var(--r-l); padding: 12px 16px 14px; background: var(--surface); }
.codex { scroll-margin-top: 14px; }
.codex p, .codex .proj { display: block; font-size: var(--fs-sm); line-height: 1.6; margin-top: 6px; }
.codex .row { margin-top: 6px; }
.codex .live { color: var(--secondary); }
.codex .scope { margin-top: 12px; cursor: pointer; }
.scope input { width: 16px; height: 16px; accent-color: var(--secondary); }
.disconnect { height: 30px; }
.group-title { color: var(--subtle); font-weight: 600; letter-spacing: 0.02em; }
.row { gap: 10px; margin-top: 10px; }
.row > span:first-child { flex: 0 0 clamp(102px, 24vw, 136px); color: var(--subtle); }
.ctrl {
  flex: 1; height: 36px; padding: 0 10px; border: 1px solid var(--outline); border-radius: var(--r-xs);
  background: var(--surface); color: var(--ink); font-family: var(--font);
  transition: border-color var(--dur-2) ease, box-shadow var(--dur-2) ease;
}
.ctrl:hover { border-color: var(--ink); }
.ctrl:focus-visible { outline: none; border-color: var(--primary); box-shadow: 0 0 0 1px var(--primary); }
.ctrl.narrow { flex: 0 0 80px; }
.switch-row input.switch {
  appearance: none;
  flex: 0 0 auto;
  width: 40px;
  height: 22px;
  border-radius: var(--r-full);
  background: var(--divider);
  border: 1px solid var(--outline);
  position: relative;
  cursor: pointer;
  transition: background-color var(--dur-2) ease, border-color var(--dur-2) ease;
}
.switch-row input.switch::after {
  content: "";
  position: absolute;
  top: 2px;
  left: 2px;
  width: 16px;
  height: 16px;
  border-radius: 50%;
  background: var(--surface);
  box-shadow: var(--shadow-1);
  transition: transform var(--dur-2) var(--ease-out);
}
.switch-row input.switch:checked {
  background: var(--primary);
  border-color: var(--primary);
}
.switch-row input.switch:checked::after {
  transform: translateX(18px);
}
.warn { color: var(--error); }
.proj { word-break: break-all; }
code { font-family: "Cascadia Code", Consolas, monospace; font-size: 12px; }
.save-row { flex: 0 0 auto; gap: 12px; padding: 12px 14px; background: var(--surface); border-top: 1px solid var(--divider); }
.save-row button { flex-shrink: 0; }
.saved { display: grid; min-width: 0; overflow-wrap: anywhere; font-weight: 500; }
.fade-enter-active, .fade-leave-active { transition: opacity var(--dur-2) ease; }
.fade-enter-from, .fade-leave-to { opacity: 0; }

/* 历史 */
.empty { padding: 32px 12px; text-align: center; }
.h-item { border: 1px solid var(--divider); border-radius: var(--r-m); padding: 10px 12px; }
.h-text { margin-top: 6px; }
.h-answer { margin-top: 4px; color: var(--secondary); }
.h-prompts { align-items: stretch; margin-top: 8px; }
.h-prompt {
  flex: 1; padding: 6px 8px; background: var(--tint); border-radius: var(--r-xs); font-size: 11px; white-space: pre-wrap;
  word-break: break-all;
}
.copy-btn { flex: 0 0 auto; height: auto; }

/* 决策日志 */
.d-item { border-left: 3px solid var(--error); padding: 6px 10px; background: var(--tint); border-radius: var(--r-xs); }
.d-item.pass { border-left-color: var(--secondary); }
.d-level { font-weight: 700; }
.d-verdict { font-weight: 600; }
.d-reason { margin-top: 4px; }
.d-branch { margin-top: 2px; }
</style>
