<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api } from "../lib/api";
import { useAction, useFocus, useFlash, useWindow, useEvent, useQueue, useSnapshot, useTimer } from "../lib/ui";
import { projectName, useActivity } from "../lib/activity";
import SessionList from "./SessionList.vue";
import PracticeView from "./PracticeView.vue";
import ChangeView from "./ChangeView.vue";
import {
  cardDisplayText, cardKindPresentation, cardSeverityClass, cardSeverityLabel, cardShowsReferenceFiles,
} from "../lib/cardPresentation";
import { MAX_PENDING, PROMPT_PENDING_MARK, type CapsuleState } from "../lib/types";

const { stats, activity, failed, refreshActivity } = useActivity();
const { data: cards, error: queueFailed, refresh } = useQueue();
const { data: preview, error: previewError, loading, reset, refresh: inspect } = useSnapshot(api.reviewWorktree, null);
const [toast, showToast] = useFlash(2800);
const scheduleHide = useTimer();
// Queue refreshes can remove preceding cards or arrive after the notification.
// An absent target has no actions. Never transfer a reply to the next index.
const selectedId = ref<string>();
const current = computed(() => cards.value.findIndex(c => c.id === selectedId.value));
const currentCard = computed(() => cards.value[current.value]);
let navigation = 0;
const mode = ref<CapsuleState>("idle");
const page = ref<"queue" | "practice" | "changes">("queue");
const expanded = ref(false);
const [working, perform] = useAction(showToast);
const shownCards = computed(() => cards.value.slice(0, MAX_PENDING));
const showActivity = computed(() => shownCards.value.length && stats.value?.codexProject);
const currentInsight = computed(() => currentCard.value?.insight ?? null);
const asking = computed(() => currentCard.value?.type === "awareness" && !currentInsight.value);

// Keep drafts only for live cards. Reordering, refreshing or hiding the panel
// must not replace the object captured by an in-flight submission.
type Draft = { key: symbol; projectPath: string; createdAt: number; open: boolean; text: string; saving: boolean };
const drafts = ref(new Map<string, Draft>());
const draft = computed(() => currentCard.value && drafts.value.get(currentCard.value.id));
watch(cards, queue => {
  const live = new Map<string, Draft>();
  for (const { id, projectPath, createdAt, status, review } of queue) {
    if (review || status !== "pending") continue;
    const old = drafts.value.get(id);
    live.set(id, old && old.projectPath === projectPath && old.createdAt === createdAt
      ? old : { key: Symbol(), projectPath, createdAt, open: false, text: "", saving: false });
  }
  drafts.value = live;
}, { flush: "sync" });
function clearAnswer(target: Draft) { target.text = ""; target.open = false; }
// IME input can end while a stale card is being removed. A late event from
// the detached textarea must never look up and edit its replacement.
const editor = ref<HTMLTextAreaElement>();
function editAnswer(event: Event) {
  const field = editor.value, target = draft.value;
  if (field && event.currentTarget === field && target && !target.saving) target.text = field.value;
}
const composing = (event: KeyboardEvent) => event.isComposing || event.keyCode === 229;
function submitShortcut(event: KeyboardEvent) {
  if (composing(event) || event.currentTarget !== editor.value) return;
  event.preventDefault();
  submitCustom();
}
watch(() => stats.value?.codexProject, (next, old) => {
  if (old !== undefined && next !== undefined && mode.value !== "idle") showQueue();
});
watch(mode, m => void api.capsuleSetState(m).catch(() => {}));

async function openHandoff() {
  try { await api.settingsOpen("handoff"); await closePanel(); }
  catch { showToast("无法打开接手页，请从设置的「项目简报」重试。"); }
}

async function inspectActivity() {
  if (failed.value || queueFailed.value) return Promise.all([refreshActivity(), refresh()]);
  try { await api.settingsOpen("codex"); await closePanel(); }
  catch { showToast("无法打开设置，请从托盘重试。"); }
}

const act = perform(async (action: (id: string) => Promise<unknown>) => {
  const id = currentCard.value?.id;
  if (!id) return;
  const origin = draft.value;
  if (origin) origin.saving = true;
  try {
    await action(id);
    if (origin) clearAnswer(origin);
  } finally {
    await refresh();
    if (origin) origin.saving = false;
  }
});

const answer = (text: string) => act(async id => {
  const { optimizedPrompt } = await api.queueAnswer(id, text);
  if (optimizedPrompt === PROMPT_PENDING_MARK) showToast("正在生成「下一轮优化提示词」，完成后写入剪贴板并归档到 .kvba/next-prompt.md");
});

function submitCustom() {
  const text = draft.value?.text.trim();
  if (text) return answer(asking.value ? text : `自定义: ${text}`);
}

function openCard(id: string) {
  navigation++;
  selectedId.value = id;
  mode.value = "active";
}
function go(delta: number) {
  const count = cards.value.length;
  if (current.value >= 0) openCard(cards.value[(current.value + delta + count) % count].id);
}
function resetPanel(next: CapsuleState, target: "queue" | "changes" = "queue") {
  navigation++;
  reset();
  page.value = target;
  mode.value = next;
}
const showQueue = () => resetPanel("popup");
function showChanges() { resetPanel(mode.value, "changes"); return inspect(); }
async function closePanel() {
  resetPanel("idle");
  expanded.value = false;
  await api.panelClose().catch(() => {});
}

function onHeaderPointerDown(e: PointerEvent) {
  if (e.button === 0 && !(e.target as HTMLElement).closest("button,input,textarea"))
    getCurrentWindow().startDragging().catch(() => {});
}

useWindow("keydown", e => {
  if (e.key === "Escape" && !composing(e)) page.value === "queue" ? closePanel() : showQueue();
}, true);
useWindow("pointerdown", () => scheduleHide(), true);
useFocus(focused => {
  if (focused) return scheduleHide();
  scheduleHide(() => {
    if (!document.hasFocus() && !(document.activeElement instanceof HTMLTextAreaElement)) void closePanel();
  }, 400);
});

useEvent<{ mode: string; cardId?: string | null }>("panel:show", async ({ mode: next, cardId }) => {
  const request = ++navigation;
  const editing = mode.value === "active" && (draft.value?.open || draft.value?.text || document.activeElement instanceof HTMLTextAreaElement);
  if (next === "active" && (page.value !== "queue" || editing || working.value)) {
    await Promise.all([refresh(), refreshActivity()]);
    return;
  }
  if (next === "practice") page.value = "practice";
  if (next === "active" && cardId) openCard(cardId);
  else mode.value = "popup";
  await Promise.all([refresh(), refreshActivity()]);
  if (request !== navigation || page.value !== "queue" || queueFailed.value) return;
  const first = next === "active" ? cards.value[0]
    : cards.value.find(c => c.review?.items.length && c.projectPath === stats.value?.codexProject);
  if (first) openCard(first.id);
});
</script>

<template>
  <div class="panel stack">
    <!-- 头部:队列信息 + 来一道 + 关闭;按住空白区域可拖动窗口 -->
    <header class="panel-head dragzone spread" @pointerdown="onHeaderPointerDown">
      <button v-if="page !== 'queue'" class="text pressable back" @click="showQueue"><span aria-hidden="true">‹</span> 返回队列</button>
      <div v-else class="line gap">
        <svg class="logo-mark" viewBox="0 0 16 16" aria-hidden="true">
          <circle cx="8" cy="8" r="6.4" fill="var(--primary)" />
          <rect x="2.2" y="2.2" width="3" height="3" fill="var(--secondary)" />
          <rect x="4" y="9.6" width="8" height="1.8" fill="var(--ink)" />
        </svg>
        <span class="queue-info">{{ queueFailed ? "队列未更新" : `队列 ${cards.length}/${MAX_PENDING}` }}</span>
      </div>
      <div class="head-actions line">
        <button v-if="page !== 'practice' && (stats?.codexProject || stats?.activeProject)" class="text pressable handoff-link" title="查看已接入项目的简报，不中断运行中的会话" :disabled="working" @click="openHandoff">接手</button>
        <button v-if="page !== 'practice' && stats?.codexProject" class="text pressable head-tip" title="查看当前工作区和最近提交的差异" :disabled="working || (loading && page === 'changes')" @click="showChanges">
          {{ page === 'changes' ? "刷新" : "看变化" }}
        </button>
        <button v-if="page === 'queue'" class="text pressable quiz" title="做一道单选题，选完看解析"
          @click="page = 'practice'" :disabled="working">来一道题</button>
        <button class="text pressable head-close" aria-label="关闭" title="关闭" @click="closePanel">
          <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
            <path d="M4 4l8 8M12 4l-8 8" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" />
          </svg>
        </button>
      </div>
    </header>

    <PracticeView v-if="page === 'practice'" />
    <template v-else-if="page === 'changes'">
      <ChangeView v-if="preview" :page="preview" :project="activity.project" preview />
      <div v-else class="empty stack" role="status">
        <p>{{ previewError || "正在对比当前仓库的 Git 变更…" }}</p>
        <button v-if="previewError" class="outlined" @click="showChanges">重试</button>
      </div>
    </template>
    <template v-else>
    <button v-if="showActivity" class="activity-strip line tight" :class="{ live: activity.active }"
      :aria-expanded="expanded" @click="expanded = !expanded">
      <i aria-hidden="true"></i>
      <span>{{ activity.title }}</span>
      <span class="project-name clip push">{{ expanded ? "收起 ▴" : "详情 ▾" }}</span>
    </button>
    <div v-if="showActivity && expanded" class="activity-details">
      <SessionList v-if="activity.list" v-bind="activity.list" />
      <p v-else>{{ activity.detail }}</p>
    </div>

    <!-- active:当前卡片横幅 -->
    <ChangeView v-if="mode === 'active' && currentCard?.review" :key="currentCard.id" :page="currentCard.review"
      :project="projectName(currentCard.projectPath) || '本地项目'"
      :busy="working" :multiple="cards.length > 1" @read="act(api.queueMarkRead)" @back="showQueue" />
    <section v-else-if="mode === 'active' && currentCard" class="card-view stack scrolling" :key="currentCard.id + '-act'">
      <div class="line tight">
        <span class="chip bauhaus">{{ cardKindPresentation(currentCard).label }}</span>
        <span class="chip" :class="cardSeverityClass(currentCard)">{{ cardSeverityLabel(currentCard) }}</span>
        <span v-if="!currentInsight && !asking" class="theme-tag push">#{{ currentCard.theme }}</span>
      </div>
      <p class="card-text">{{ cardDisplayText(currentCard) }}</p>
      <div v-if="currentInsight" class="insight-detail stack">
        <p class="insight-scope">{{ currentInsight.importance }}</p>
        <div class="evidence-row grid" v-for="(e, i) in currentInsight.evidence" :key="`${e.kind}:${e.ref}:${i}`">
              <code>{{ e.ref }}</code><span>{{ e.excerpt }}</span>
        </div>
        <p class="insight-action">建议：{{ currentInsight.suggestedAction }}</p>
        <span class="confidence">置信度 {{ Math.round(currentInsight.confidence * 100) }}%</span>
      </div>
      <div v-if="cardShowsReferenceFiles(currentCard)" class="ref-list flow compact">
        <span v-for="f in currentCard.refFiles.slice(0, 3)" :key="f" class="ref-file">{{ f }}</span>
      </div>
      <div class="card-note" v-if="currentCard.status === 'stale'">该卡引用的文件被再次修改,已标记为过时。</div>

      <!-- 操作区 -->
      <div v-if="draft" class="actions flow gap">
        <p class="answer-note">提交后可在「设置 → 历史」查看答复。</p>
        <template v-if="!draft.open && !asking">
          <button class="primary" :disabled="working" @click="answer('满意')">满意</button>
          <button class="tonal" :disabled="working" @click="answer('不满意')">不满意</button>
          <button class="outlined" :disabled="draft.saving" @click="draft.open = true">自定义…</button>
        </template>
        <template v-else>
          <textarea ref="editor" :key="draft.key" :value="draft.text" :readonly="draft.saving" class="custom-input" rows="2" maxlength="120"
            @input="editAnswer" @compositionend="editAnswer"
            :placeholder="asking ? (currentCard.theme === 'framework-unknown' ? '例如 Vue 3 或 Spring Boot' : '在这里输入你的回答') : '写下你的判断或补充…'"
            :aria-label="asking ? '你的回答' : '自定义反馈'" @keydown.ctrl.enter="submitShortcut" />
          <div class="flow push tight">
            <button v-if="!asking" class="text" :disabled="draft.saving" @click="clearAnswer(draft)">取消</button>
            <button class="primary" :disabled="working || !draft.text.trim()" @click="submitCustom">{{ asking ? "提交回答" : "提交" }}</button>
          </div>
        </template>
      </div>
      <footer class="line compact">
        <button v-if="draft" class="text foot-btn" :disabled="working" @click="act(api.queueDismiss)">{{ asking ? "不确定，跳过" : "跳过" }}</button>
        <button v-if="draft" class="text foot-btn" :disabled="working" @click="act(api.queueMuteTheme)">暂停此类 1 小时</button>
        <div class="switch line push tight">
          <button v-if="cards.length > 1" class="chev" aria-label="上一张" @click="go(-1)">
            <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
              <path d="M10 3.5L5.5 8l4.5 4.5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" />
            </svg>
          </button>
          <span class="count">{{ current + 1 }}/{{ cards.length }}</span>
          <button v-if="cards.length > 1" class="chev" aria-label="下一张" @click="go(1)">
            <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
              <path d="M6 3.5L10.5 8 6 12.5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" />
            </svg>
          </button>
        </div>
      </footer>
    </section>

    <!-- popup:队列列表 -->
    <section v-else class="stack scrolling gap">
      <div v-if="!shownCards.length" class="empty stack" :class="{ live: activity.active, tracking: activity.sessions.length }">
        <span v-if="activity.sessions.length < 2 && !activity.recent.length" class="empty-mark grid" aria-hidden="true">
          <svg viewBox="0 0 32 32" width="30" height="30" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round">
            <path d="M5 8l8 8-8 8M17 24h10" />
          </svg>
          <i v-if="activity.active"></i>
        </span>
        <h2 role="status">{{ queueFailed ? "队列读取失败" : activity.title }}</h2>
        <div v-if="!activity.sessions.length && activity.project" class="activity-meta line tight">
          <span class="project-name clip">{{ activity.project }}</span>
          <span v-if="activity.ago">· {{ activity.ago }}</span>
        </div>
        <SessionList v-if="activity.list" v-bind="activity.list" />
        <p>{{ queueFailed ? "无法确认当前卡片数量，请重试。" : activity.detail }}</p>
        <button v-if="stats || failed || queueFailed" class="outlined pressable manage" @click="inspectActivity">
          {{ failed || queueFailed ? "重试" : stats?.codexProject ? "管理接入" : "连接 Codex" }}
        </button>
      </div>
      <button v-for="c in shownCards" :key="c.id" class="queue-item pressable grid gap" @click="openCard(c.id)">
        <span class="q-kind" :class="cardKindPresentation(c).className">{{ cardKindPresentation(c).label }}</span>
        <span class="q-sev" :class="cardSeverityClass(c)">{{ cardSeverityLabel(c) }}</span>
        <span class="q-text">{{ cardDisplayText(c) }}</span>
      </button>
    </section>
    </template>

    <!-- toast -->
    <Transition name="toast"><div v-if="toast" class="toast">{{ toast }}</div></Transition>
  </div>
</template>

<style scoped>
.head-tip, .evidence-row code, .chev { color: var(--primary); }
.head-tip, .queue-info, .sev-p0, .empty h2, .q-kind, .q-sev.sev-p1 { font-weight: 600; }
.head-close, .theme-tag, .ref-file, .foot-btn, .count { color: var(--subtle); }
.sev-p1, .q-kind.review, .q-sev.sev-p1 { color: var(--on-error-container); }
.theme-tag, .card-note, .insight-detail, .custom-input, .foot-btn, .count, .empty, .manage, .activity-details, .q-kind, .q-sev, .toast {
  font-size: var(--fs-sm);
}
.panel { width: 344px; height: 452px; padding: 14px; gap: 10px; background: transparent; position: relative; }

/* 表面:毛玻璃材质(Apple 材质层级 → 面板更"厚") */
.panel::before {
  content: ""; position: absolute; inset: 0; border-radius: var(--r-l); background: var(--surface);
  box-shadow: var(--shadow-3); backdrop-filter: blur(20px) saturate(160%); z-index: -1;
}
.panel-head { padding: 2px 4px 0; }
.head-actions { gap: 2px; }
.head-tip, .quiz, .handoff-link { padding: 0 6px; font-size: 13px; }
.handoff-link { font-weight: 650; color: var(--primary); }
.back { padding: 0 8px; }
.back span { font-size: 22px; line-height: 1; }
.head-close { width: 28px; height: 28px; padding: 0; font-size: 12px; border-radius: var(--r-full); }
.dragzone { cursor: grab; }
.dragzone:active { cursor: grabbing; }
.logo-mark { width: 16px; height: 16px; flex: 0 0 auto; }
.head-close, .chev { display: inline-flex; align-items: center; justify-content: center; }
.queue-info { letter-spacing: 0.04em; }

/* 卡片 */
.card-view { gap: 10px; padding: 14px 12px 8px; border-radius: var(--r-m); background: var(--tint); }
.sev-p0 { background: var(--error); color: #fff; }
.sev-info { background: var(--divider); }
.q-kind.awareness, .sev-p2 { background: var(--tertiary-container); color: var(--on-tertiary-container); }
.q-kind.review, .sev-p1 { background: var(--error-container); }
.card-text { font-size: var(--fs-lg); line-height: 1.55; }
.ref-list { flex-wrap: wrap; }
.ref-file {
  font-family: "Cascadia Code", Consolas, monospace; font-size: 11px; padding: 2px 6px; border-radius: var(--r-xs);
  background: var(--surface); border: 1px solid var(--divider);
}
.card-note { color: var(--tertiary); }
.insight-detail { gap: 5px; padding: 8px; border: 1px solid var(--divider); border-radius: var(--r-xs); background: var(--surface); }
.insight-scope, .insight-action { line-height: 1.4; }
.evidence-row { gap: 2px; min-width: 0; }
.evidence-row code { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.evidence-row span, .confidence { color: var(--subtle); }
.actions { margin-top: auto; flex-wrap: wrap; }
.answer-note { width: 100%; font-size: var(--fs-sm); color: var(--subtle); }
.custom-input {
  flex: 1 0 100%; min-width: 0; min-height: 44px; border: 1px solid var(--outline); border-radius: var(--r-xs); padding: 8px;
  font-family: var(--font); background: var(--surface); color: var(--ink); resize: none;
}
.foot-btn { height: 30px; padding: 0 6px; white-space: nowrap; }
.chev {
  width: 26px; height: 26px; border-radius: 50%; font-size: 16px; line-height: 1;
  transition: transform var(--dur-1) var(--ease-out), background-color var(--dur-2) ease;
}
.chev:hover { background: var(--primary-container); }
.chev:active { transform: scale(0.92); }
.count { min-width: 28px; text-align: center; }

/* 列表 */
.empty { align-items: center; flex: 1; justify-content: center; gap: 9px; padding: 12px 18px 26px; text-align: center; }
.empty h2 { font-size: 18px; line-height: 1.4; }
.empty p {
  max-width: 244px; line-height: 1.75; margin-top: 3px; text-wrap: pretty;
  color: color-mix(in srgb, var(--ink) 72%, var(--surface));
}
.manage { margin-top: 9px; height: 32px; }
.activity-meta, .activity-strip { max-width: 100%; font-size: var(--fs-sm); white-space: nowrap; }
.activity-strip { padding: 0 5px 3px; }
.activity-details { padding: 0 4px; max-height: 45%; overflow-y: auto; flex: none; }
.empty.tracking { padding: 4px 8px 14px; }
.empty:has(.recent[open]) { gap: 4px; padding-block: 2px; }
.empty:has(.recent[open]) > p { display: none; }
.empty:has(.recent[open]) .manage { margin-top: 2px; }
.empty:has(.recent[open]) :deep(.recent .sessions) { max-height: 134px; }
.activity-strip .project-name { text-align: right; }
.live .activity-meta, .activity-strip.live { color: var(--secondary); }
.empty-mark {
  width: 54px; height: 54px; border-radius: var(--r-l); place-items: center; background: var(--primary-container); color: var(--ink);
  position: relative; margin-bottom: 8px;
}
.live .empty-mark { background: var(--secondary-container); color: var(--secondary); }
.activity-strip i, .empty-mark i { width: 7px; height: 7px; flex: none; border-radius: 50%; background: var(--outline); }
.live i { background: var(--secondary); }
.empty-mark i { position: absolute; right: -3px; bottom: -3px; width: 16px; height: 16px; border: 3px solid var(--surface); }
.queue-item {
  grid-template-columns: auto auto 1fr; align-items: start; padding: 10px 12px; border-radius: var(--r-m);
  background: var(--surface); box-shadow: var(--shadow-1); text-align: left;
  transition: box-shadow var(--dur-2) ease, transform var(--dur-1) var(--ease-out);
}
@media (hover: hover) { .queue-item:hover { box-shadow: var(--shadow-2); } }
.queue-item:active { transform: scale(0.98); }
.q-kind { padding: 1px 6px; border-radius: var(--r-xs); }
.q-kind.tips { background: var(--secondary-container); color: var(--on-secondary-container); }
.q-sev { background: transparent; }
.q-sev.sev-p0 { color: var(--error); font-weight: 700; }
.q-sev.sev-p2 { color: var(--tertiary); }
.q-text {
  font-size: var(--fs-md); line-height: 1.4; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical;
  overflow: hidden;
}

/* toast */
.toast {
  position: absolute; left: 16px; right: 16px; bottom: 14px; padding: 10px 14px; border-radius: var(--r-m);
  background: var(--ink); color: var(--surface); line-height: 1.5; box-shadow: var(--shadow-3);
}
.card-view, .toast-enter-active, .toast-leave-active {
  transition: opacity var(--dur-2) var(--ease-out), transform var(--dur-2) var(--ease-out);
}
.toast-enter-from, .toast-leave-to { opacity: 0; transform: translateY(8px); }
</style>
