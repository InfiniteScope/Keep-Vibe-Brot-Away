<script setup lang="ts">
// 手动练习和自动卡片各自独立，练习期间仍然刷新队列。
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { listen } from "@tauri-apps/api/event";
import { api } from "../lib/api";
import { projectName, useActivity } from "../lib/activity";
import SessionList from "./SessionList.vue";
import PracticeView from "./PracticeView.vue";
import ChangeView from "./ChangeView.vue";
import {
  cardDisplayText,
  cardKindPresentation,
  cardSeverityClass,
  cardSeverityLabel,
  cardShowsReferenceFiles,
} from "../lib/cardPresentation";
import { MAX_PENDING, PROMPT_PENDING_MARK } from "../lib/types";
import type { Card, ChangeReview } from "../lib/types";

const win = getCurrentWindow();
const { stats, activity, now, failed, refreshActivity } = useActivity();
const cards = ref<Card[]>([]);
const queueFailed = ref(false);
const current = ref(0);
const mode = ref<"active" | "popup">("popup");
const practicing = ref(false);
const previewing = ref(false);
const preview = ref<ChangeReview | null>(null);
const previewError = ref("");
const loading = ref(false);
let previewRequest = 0;
const expanded = ref(false);
const customOpen = ref(false);
const customText = ref("");
const working = ref(false);
const toast = ref("");
let toastTimer: ReturnType<typeof setTimeout> | null = null;
let hideTimer: ReturnType<typeof setTimeout> | null = null;
let unlisteners: Array<() => void> = [];

const currentCard = computed(() => cards.value[current.value] ?? null);
const currentInsight = computed(() => currentCard.value?.insight ?? null);
const asking = computed(() => currentCard.value?.type === "awareness" && !currentInsight.value);
watch(() => currentCard.value?.id, () => {
  customText.value = "";
  customOpen.value = false;
});
watch(() => stats.value?.codexProject, (_, old) => {
  if (old !== undefined) showQueue();
});
// 必须是 computed:setup 期的一次性快照永远不会随队列刷新
const shownCards = computed(() => cards.value.slice(0, MAX_PENDING));

function showToast(msg: string) {
  toast.value = msg;
  if (toastTimer) clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (toast.value = ""), 2800);
}

async function refresh() {
  try {
    cards.value = await api.queueListen();
    queueFailed.value = false;
  } catch {
    queueFailed.value = true;
    return;
  }
  if (current.value >= cards.value.length) current.value = Math.max(0, cards.value.length - 1);
}

async function inspectActivity() {
  if (failed.value || queueFailed.value) {
    await Promise.all([refreshActivity(), refresh()]);
    return;
  }
  try {
    await api.settingsOpen("codex");
    await closePanel();
  } catch {
    showToast("无法打开设置，请从托盘重试。");
  }
}

function go(delta: number) {
  const n = cards.value.length;
  if (n < 2) return;
  current.value = (current.value + delta + n) % n;
  customOpen.value = false;
}

async function answer(card: Card, text: string) {
  working.value = true;
  try {
    const updated = await api.queueAnswer(card.id, text);
    if (updated.optimizedPrompt === PROMPT_PENDING_MARK) {
      showToast("正在生成「下一轮优化提示词」:完成后写入剪贴板并归档到 .kvba/next-prompt.md");
    }
  } catch (e) {
    showToast(String(e));
  } finally {
    working.value = false;
    customOpen.value = false;
    customText.value = "";
    await refresh();
  }
}

async function dismiss(card: Card) {
  await api.queueDismiss(card.id).catch(() => void 0);
  await refresh();
}

function showQueue() {
  previewRequest++;
  previewing.value = false;
  preview.value = null;
  loading.value = false;
  practicing.value = false;
  mode.value = "popup";
}

async function showChanges() {
  const request = ++previewRequest;
  previewing.value = true;
  preview.value = null;
  previewError.value = "";
  loading.value = true;
  try {
    const page = await api.reviewWorktree();
    if (request === previewRequest) preview.value = page;
  } catch (e) {
    if (request === previewRequest) previewError.value = String(e);
  } finally {
    if (request === previewRequest) loading.value = false;
  }
}

async function markRead(card: Card) {
  working.value = true;
  try {
    await api.queueMarkRead(card.id);
  } catch (e) {
    showToast(String(e));
  } finally {
    working.value = false;
    await refresh();
  }
}

async function mute(card: Card) {
  await api.queueMuteTheme(card.id).catch(() => void 0);
  await refresh();
}

async function submitCustom(card: Card) {
  const t = customText.value.trim();
  if (!t) return;
  await answer(card, asking.value ? t : `自定义: ${t}`);
}

async function closePanel() {
  // 收起后回到圆点 = idle;先上报再关窗,避免窗口隐藏后 IPC 排队丢失
  await api.capsuleSetState("idle").catch(() => void 0);
  await api.panelClose().catch(() => void 0);
  previewRequest++;
  previewing.value = false;
  preview.value = null;
  practicing.value = false;
  expanded.value = false;
}

// 胶囊态上报(设置面板「运行状态」的读方):idle 由 closePanel 负责
watch(mode, (m) => void api.capsuleSetState(m).catch(() => void 0), { immediate: true });

function onHeaderPointerDown(e: PointerEvent) {
  // 按住标题栏空白处 → native 拖动窗口(排除按钮/退出是它们自己处理)
  const t = e.target as HTMLElement;
  if (t.closest("button") || t.closest("input") || t.closest("textarea")) return;
  if ((e as PointerEvent).button === 0) {
    win.startDragging().catch(() => void 0);
  }
}

function onKeyEsc(e: KeyboardEvent) {
  if (e.key !== "Escape") return;
  if (practicing.value || previewing.value) showQueue();
  else closePanel();
}

function cancelAutoHide() {
  if (hideTimer) {
    clearTimeout(hideTimer);
    hideTimer = null;
  }
}

async function armAutoHide() {
  if (hideTimer) clearTimeout(hideTimer);
  hideTimer = setTimeout(async () => {
    // 正在输入自定义答复时不收起,避免打断作答
    if (document.activeElement instanceof HTMLTextAreaElement) return;
    if (!document.hasFocus()) {
      await closePanel();
    }
    hideTimer = null;
  }, 400);
}

onMounted(async () => {
  await refresh();

  unlisteners.push(
    await listen<{ mode: string }>("panel:show", async (e) => {
      if (e.payload?.mode === "practice") practicing.value = true;
      mode.value = e.payload?.mode === "active" && !practicing.value ? "active" : "popup";
      await Promise.all([refresh(), refreshActivity()]);
      // active(新卡到达)从队首看起;popup 保留用户当前浏览位置
      if (mode.value === "active") current.value = 0;
      else if (!practicing.value && !previewing.value) {
        const first = cards.value.findIndex(c => c.review?.items.length && c.projectPath === stats.value?.codexProject);
        if (first >= 0) {
          current.value = first;
          mode.value = "active";
        }
      }
    }),
    await listen<Card>("card:new", refresh),
    await listen("card:dismissed", refresh),
    await listen("card:updated", refresh),
  );

  // 失焦自动收起(仅在面板曾获得焦点时可靠;未交互时由 ✕/ESC 兜底)
  unlisteners.push(
    await win.onFocusChanged(({ payload }) => {
      if (!payload) armAutoHide();
    }),
  );
  window.addEventListener("pointerdown", cancelAutoHide, true);
  window.addEventListener("keydown", onKeyEsc, true);
});

onUnmounted(() => {
  unlisteners.forEach((u) => u());
  window.removeEventListener("pointerdown", cancelAutoHide, true);
  window.removeEventListener("keydown", onKeyEsc, true);
  if (hideTimer) clearTimeout(hideTimer);
  if (toastTimer) clearTimeout(toastTimer);
});

</script>

<template>
  <div class="panel">
    <!-- 头部:队列信息 + 来一道 + 关闭;按住空白区域可拖动窗口 -->
    <header
      class="panel-head dragzone"
      @pointerdown="onHeaderPointerDown"
    >
      <button v-if="practicing || previewing" class="kvba-btn text pressable back" @click="showQueue">
        <span aria-hidden="true">‹</span> 返回队列
      </button>
      <div v-else class="head-left">
        <span class="logo-mark"></span>
        <span class="queue-info">{{ queueFailed ? "队列未更新" : `队列 ${cards.length}/${MAX_PENDING}` }}</span>
      </div>
      <div class="head-actions">
        <button v-if="!practicing && stats?.codexProject" class="kvba-btn text pressable head-tip" title="查看当前工作区和最近提交的差异" :disabled="working || (loading && previewing)" @click="showChanges">
          {{ previewing ? "刷新" : "看变化" }}
        </button>
        <button v-if="!practicing && !previewing" class="kvba-btn text pressable quiz" title="做一道单选题，选完看解析" @click="practicing = true" :disabled="working">
          来一道题
        </button>
        <button class="kvba-btn text pressable head-close" title="关闭" @click="closePanel">✕</button>
      </div>
    </header>

    <PracticeView v-if="practicing" />
    <template v-else-if="previewing">
      <ChangeView v-if="preview" :page="preview" :project="activity.project" preview />
      <div v-else class="empty" role="status">
        <p>{{ previewError || "正在对比当前仓库的 Git 变更…" }}</p>
        <button v-if="previewError" class="kvba-btn outlined" @click="showChanges">重试</button>
      </div>
    </template>
    <template v-else>
    <button v-if="shownCards.length && stats?.codexProject" class="activity-strip" :class="{ live: activity.active }"
      :aria-expanded="expanded" @click="expanded = !expanded">
      <i aria-hidden="true"></i>
      <span>{{ activity.title }}</span>
      <span class="project-name">{{ expanded ? "收起 ▴" : "详情 ▾" }}</span>
    </button>
    <div v-if="shownCards.length && stats?.codexProject && expanded" class="activity-details">
      <SessionList v-if="activity.sessions.length || activity.recent.length" :sessions="activity.sessions" :recent="activity.recent" :project="activity.project" :now="now" />
      <p v-else>{{ activity.detail }}</p>
    </div>

    <!-- active:当前卡片横幅 -->
    <ChangeView v-if="mode === 'active' && currentCard?.review" :key="currentCard.id" :page="currentCard.review"
      :project="projectName(currentCard.projectPath) || '本地项目'"
      :busy="working" :multiple="cards.length > 1" @read="markRead(currentCard)" @back="showQueue" />
    <section v-else-if="mode === 'active' && currentCard" class="card-view" :key="currentCard.id + '-act'">
      <div class="card-topline">
        <span class="kvba-chip bb-bauhaus">{{ cardKindPresentation(currentCard).label }}</span>
        <span class="kvba-chip" :class="cardSeverityClass(currentCard)">
          {{ cardSeverityLabel(currentCard) }}
        </span>
        <span v-if="!currentInsight && !asking" class="theme-tag">#{{ currentCard.theme }}</span>
      </div>
      <p class="card-text">{{ cardDisplayText(currentCard) }}</p>
      <div v-if="currentInsight" class="insight-detail">
        <p class="insight-scope">{{ currentInsight.importance }}</p>
        <div
          v-for="(e, index) in currentInsight.evidence"
          :key="`${e.kind}:${e.ref}:${index}`"
          class="evidence-row"
        >
          <code>{{ e.ref }}</code>
          <span>{{ e.excerpt }}</span>
        </div>
        <p class="insight-action">建议：{{ currentInsight.suggestedAction }}</p>
        <span class="confidence">置信度 {{ Math.round(currentInsight.confidence * 100) }}%</span>
      </div>
      <div v-if="cardShowsReferenceFiles(currentCard)" class="ref-list">
        <span v-for="f in currentCard.refFiles.slice(0, 3)" :key="f" class="ref-file">{{ f }}</span>
      </div>
      <div class="card-note" v-if="currentCard.status === 'stale'">该卡引用的文件被再次修改,已标记为过时。</div>

      <!-- 操作区 -->
      <div class="actions">
        <template v-if="!customOpen && !asking">
          <button class="kvba-btn primary" :disabled="working" @click="answer(currentCard, '满意')">满意</button>
          <button class="kvba-btn tonal" :disabled="working" @click="answer(currentCard, '不满意')">不满意</button>
          <button class="kvba-btn outlined" :disabled="working" @click="customOpen = true">自定义…</button>
        </template>
        <template v-else>
          <textarea
            v-model="customText"
            class="custom-input"
            rows="2"
            maxlength="120"
            :placeholder="asking ? (currentCard.theme === 'framework-unknown' ? '例如 Vue 3 或 Spring Boot' : '在这里输入你的回答') : '写下你的判断或补充…'"
            :aria-label="asking ? '你的回答' : '自定义反馈'"
            @keydown.ctrl.enter="submitCustom(currentCard)"
          ></textarea>
          <div class="custom-actions">
            <button v-if="!asking" class="kvba-btn text" @click="customOpen = false">取消</button>
            <button class="kvba-btn primary" :disabled="working || !customText.trim()" @click="submitCustom(currentCard)">
              {{ asking ? "提交回答" : "提交" }}
            </button>
          </div>
        </template>
      </div>
      <footer class="card-foot">
        <button class="kvba-btn text foot-btn" @click="dismiss(currentCard)">{{ asking ? "不确定，跳过" : "跳过" }}</button>
        <button class="kvba-btn text foot-btn" @click="mute(currentCard)">不再问这类</button>
        <div class="switch">
          <button v-if="cards.length > 1" class="chev" @click="go(-1)">‹</button>
          <span class="count">{{ current + 1 }}/{{ cards.length }}</span>
          <button v-if="cards.length > 1" class="chev" @click="go(1)">›</button>
        </div>
      </footer>
    </section>

    <!-- popup:队列列表 -->
    <section v-else class="list-view">
      <div v-if="!shownCards.length" class="empty" :class="{ live: activity.active, tracking: activity.sessions.length }">
        <span v-if="activity.sessions.length < 2 && !activity.recent.length" class="empty-mark" aria-hidden="true">
          <svg viewBox="0 0 32 32" width="30" height="30" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round">
            <path d="M5 8l8 8-8 8M17 24h10" />
          </svg>
          <i v-if="activity.active"></i>
        </span>
        <h2 role="status">{{ queueFailed ? "队列读取失败" : activity.title }}</h2>
        <div v-if="!activity.sessions.length && activity.project" class="activity-meta">
          <span class="project-name">{{ activity.project }}</span>
          <span v-if="activity.ago">· {{ activity.ago }}</span>
        </div>
        <SessionList v-if="activity.sessions.length || activity.recent.length" :sessions="activity.sessions" :recent="activity.recent" :project="activity.project" :now="now" />
        <p>{{ queueFailed ? "无法确认当前卡片数量，请重试。" : activity.detail }}</p>
        <button v-if="stats || failed || queueFailed" class="kvba-btn outlined pressable manage" @click="inspectActivity">
          {{ failed || queueFailed ? "重试" : stats?.codexProject ? "管理接入" : "连接 Codex" }}
        </button>
      </div>
      <button
        v-for="(c, i) in shownCards"
        :key="c.id + '-item'"
        class="queue-item pressable"
        @click="current = i; mode = 'active'"
      >
        <span class="q-kind" :class="cardKindPresentation(c).className">
          {{ cardKindPresentation(c).label }}
        </span>
        <span class="q-sev" :class="cardSeverityClass(c)">{{ cardSeverityLabel(c) }}</span>
        <span class="q-text">{{ cardDisplayText(c) }}</span>
      </button>
    </section>
    </template>

    <!-- toast -->
    <Transition name="toast">
      <div v-if="toast" class="toast">{{ toast }}</div>
    </Transition>
  </div>
</template>

<style scoped>
.panel {
  width: 344px;
  height: 452px;
  padding: 14px;
  display: flex;
  flex-direction: column;
  gap: 10px;
  background: transparent;
}
/* 表面:毛玻璃材质(Apple 材质层级 → 面板更"厚") */
.panel::before {
  content: "";
  position: absolute;
  inset: 0;
  border-radius: var(--r-l);
  background: var(--md-surface);
  box-shadow: var(--shadow-3);
  backdrop-filter: blur(20px) saturate(160%);
  z-index: -1;
}
.panel {
  position: relative;
}

.panel-head {
  display: flex;
  justify-content: space-between;
  align-items: center;
  padding: 2px 4px 0;
}
.head-left {
  display: flex;
  align-items: center;
  gap: 8px;
}
.head-actions {
  display: flex;
  align-items: center;
  gap: 2px;
}
.head-tip, .quiz { padding: 0 9px; }
.head-tip { color: var(--md-primary); font-weight: 600; }
.quiz { font-size: 13px; }
.back { padding: 0 8px; }
.back span { font-size: 22px; line-height: 1; }
.head-close {
  width: 28px;
  height: 28px;
  padding: 0;
  font-size: 12px;
  color: var(--md-on-surface-variant);
  border-radius: var(--r-full);
}
.dragzone {
  cursor: grab;
}
.dragzone:active {
  cursor: grabbing;
}
.logo-mark {
  width: 12px;
  height: 12px;
  border-radius: 3px;
  background: var(--md-primary);
  position: relative;
}
.logo-mark::after {
  content: "";
  position: absolute;
  right: -3px;
  bottom: -3px;
  width: 6px;
  height: 6px;
  background: var(--md-tertiary);
  border-radius: 50%;
}
.queue-info {
  font-weight: 600;
  letter-spacing: 0.04em;
}

/* 卡片 */
.card-view {
  flex: 1;
  display: flex;
  flex-direction: column;
  overflow-y: auto;
  gap: 10px;
  padding: 14px 12px 8px;
  border-radius: var(--r-m);
  background: var(--md-surface-variant);
  transition:
    opacity var(--dur-2) var(--ease-out),
    transform var(--dur-2) var(--ease-out);
}
.card-topline {
  display: flex;
  align-items: center;
  gap: 6px;
}
.sev-p0 {
  background: var(--md-error);
  color: #fff;
  font-weight: 600;
}
.sev-info {
  background: var(--md-outline-variant);
}
.sev-p2 {
  background: var(--md-tertiary-container);
  color: var(--on-tertiary-container);
}
.sev-p1 {
  background: var(--md-error-container);
  color: var(--md-on-error-container);
}
.theme-tag {
  margin-left: auto;
  font-size: var(--fs-sm);
  color: var(--md-on-surface-variant);
}
.card-text {
  font-size: var(--fs-lg);
  line-height: 1.55;
}
.ref-list {
  display: flex;
  flex-wrap: wrap;
  gap: 4px;
}
.ref-file {
  font-family: "Cascadia Code", Consolas, monospace;
  font-size: 11px;
  padding: 2px 6px;
  border-radius: var(--r-xs);
  background: var(--md-surface);
  color: var(--md-on-surface-variant);
  border: 1px solid var(--md-outline-variant);
}
.card-note {
  font-size: var(--fs-sm);
  color: var(--md-tertiary);
}
.insight-detail {
  display: flex;
  flex-direction: column;
  gap: 5px;
  padding: 8px;
  border: 1px solid var(--md-outline-variant);
  border-radius: var(--r-xs);
  background: var(--md-surface);
  font-size: var(--fs-sm);
}
.insight-scope,
.insight-action {
  line-height: 1.4;
}
.evidence-row {
  display: grid;
  gap: 2px;
  min-width: 0;
}
.evidence-row code {
  overflow: hidden;
  color: var(--md-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}
.evidence-row span,
.confidence {
  color: var(--md-on-surface-variant);
}

.actions {
  margin-top: auto;
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
}
.custom-input {
  flex: 1 0 100%;
  min-width: 0;
  min-height: 44px;
  border: 1px solid var(--md-outline);
  border-radius: var(--r-xs);
  padding: 8px;
  font-family: var(--font);
  font-size: var(--fs-sm);
  background: var(--md-surface);
  color: var(--md-on-surface);
  resize: none;
}
.custom-actions {
  display: flex;
  gap: 6px;
  margin-left: auto;
}

.card-foot {
  display: flex;
  align-items: center;
  gap: 4px;
}
.foot-btn {
  font-size: var(--fs-sm);
  color: var(--md-on-surface-variant);
  height: 30px;
}
.switch {
  margin-left: auto;
  display: flex;
  align-items: center;
  gap: 6px;
}
.chev {
  width: 26px;
  height: 26px;
  border-radius: 50%;
  font-size: 16px;
  line-height: 1;
  color: var(--md-primary);
  transition:
    transform var(--dur-1) var(--ease-out),
    background-color var(--dur-2) ease;
}
.chev:hover {
  background: var(--md-primary-container);
}
.chev:active {
  transform: scale(0.92);
}
.count {
  font-size: var(--fs-sm);
  color: var(--md-on-surface-variant);
  min-width: 28px;
  text-align: center;
}

/* 列表 */
.list-view {
  flex: 1;
  display: flex;
  flex-direction: column;
  gap: 8px;
  overflow-y: auto;
}
.empty {
  flex: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 9px;
  padding: 12px 18px 26px;
  text-align: center;
  font-size: var(--fs-sm);
}
.empty h2 {
  font-size: 18px;
  line-height: 1.4;
  font-weight: 600;
}
.empty p {
  max-width: 244px;
  line-height: 1.75;
  margin-top: 3px;
  text-wrap: pretty;
  color: color-mix(in srgb, var(--md-on-surface) 72%, var(--md-surface));
}
.manage {
  margin-top: 9px;
  height: 32px;
  font-size: var(--fs-sm);
}
.activity-meta,
.activity-strip {
  display: flex;
  align-items: center;
  gap: 6px;
  max-width: 100%;
  font-size: var(--fs-sm);
  white-space: nowrap;
}
.activity-strip {
  padding: 0 5px 3px;
}
.activity-details {
  font-size: var(--fs-sm);
  padding: 0 4px;
  max-height: 45%;
  overflow-y: auto;
  flex: none;
}
.empty.tracking { padding: 4px 8px 14px; }
.empty:has(.recent[open]) { gap: 4px; padding-block: 2px; }
.empty:has(.recent[open]) > p { display: none; }
.empty:has(.recent[open]) .manage { margin-top: 2px; }
.empty:has(.recent[open]) :deep(.recent .sessions) { max-height: 134px; }
.activity-strip .project-name {
  margin-left: auto;
  text-align: right;
}
.project-name {
  overflow: hidden;
  text-overflow: ellipsis;
}
.live .activity-meta,
.activity-strip.live {
  color: var(--md-secondary);
}
.empty-mark {
  width: 54px;
  height: 54px;
  border-radius: var(--r-l);
  display: grid;
  place-items: center;
  background: var(--md-surface-variant);
  color: var(--md-on-surface);
  position: relative;
  margin-bottom: 8px;
}
.live .empty-mark {
  background: var(--md-secondary-container);
  color: var(--md-secondary);
}
.activity-strip i,
.empty-mark i {
  width: 7px;
  height: 7px;
  flex: none;
  border-radius: 50%;
  background: var(--md-outline);
}
.live i { background: var(--md-secondary); }
.empty-mark i {
  position: absolute;
  right: -3px;
  bottom: -3px;
  width: 16px;
  height: 16px;
  border: 3px solid var(--md-surface);
}
.queue-item {
  display: grid;
  grid-template-columns: auto auto 1fr;
  gap: 8px;
  align-items: start;
  padding: 10px 12px;
  border-radius: var(--r-m);
  background: var(--md-surface);
  box-shadow: var(--shadow-1);
  text-align: left;
  transition:
    box-shadow var(--dur-2) ease,
    transform var(--dur-1) var(--ease-out);
}
.queue-item:active {
  transform: scale(0.98);
}
.q-kind {
  font-size: var(--fs-sm);
  font-weight: 600;
  padding: 1px 6px;
  border-radius: var(--r-xs);
}
.q-kind.review {
  background: var(--md-error-container);
  color: var(--md-on-error-container);
}
.q-kind.tips {
  background: var(--md-secondary-container);
  color: var(--on-secondary-container);
}
.q-kind.awareness {
  background: var(--md-tertiary-container);
  color: var(--on-tertiary-container);
}
.q-sev {
  font-size: var(--fs-sm);
  background: transparent;
}
.q-sev.sev-p0 {
  color: var(--md-error);
  font-weight: 700;
}
.q-sev.sev-p1 {
  color: var(--md-on-error-container);
  font-weight: 600;
}
.q-sev.sev-p2 {
  color: var(--md-tertiary);
}
.q-text {
  font-size: var(--fs-md);
  line-height: 1.4;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}

/* toast */
.toast {
  position: absolute;
  left: 16px;
  right: 16px;
  bottom: 14px;
  padding: 10px 14px;
  border-radius: var(--r-m);
  background: var(--bb-ink);
  color: var(--md-surface);
  font-size: var(--fs-sm);
  line-height: 1.5;
  box-shadow: var(--shadow-3);
}
.toast-enter-active,
.toast-leave-active {
  transition:
    opacity var(--dur-2) var(--ease-out),
    transform var(--dur-2) var(--ease-out);
}
.toast-enter-from,
.toast-leave-to {
  opacity: 0;
  transform: translateY(8px);
}
</style>
