<script setup lang="ts">
import { computed, nextTick, ref, watch } from "vue";
import type { QqWatch, WatchAction } from "../lib/briefing";
import { useFlash } from "../lib/ui";

const props = defineProps<{
  revision: string; watches: QqWatch[]; disabled: boolean; dialogue: boolean; push: boolean;
  stamp: (at: string) => string;
}>();
const emit = defineEmits<{ apply: [action: WatchAction, finish: (error?: string) => void] }>();
const panel = ref<HTMLElement>();
const draft = ref(""), removing = ref("");
const full = computed(() => props.watches.length >= 12);
const tooLong = computed(() => [...draft.value.trim()].length > 120);
const example = computed(() => props.watches[0]?.code || "G181");
const editing = computed(() => !!(draft.value.trim() || removing.value));
const failure = ref<{ code: string; message: string }>();
const [notice, flash] = useFlash(3500);
defineExpose({ editing });

// The list can also change in QQ. Retain the unsent phrase, but never
// transfer a destructive confirmation to a different snapshot.
watch(() => props.revision, () => {
  if (removing.value) flash("关注列表已更新，请重新确认。");
  removing.value = "";
  if (failure.value?.code) failure.value = undefined;
});

function confirmRemoval(code: string) {
  flash("");
  failure.value = undefined;
  removing.value = code;
}

function change(operation: WatchAction["operation"], value: string) {
  if (props.disabled || !value || (operation === "add" && (full.value || tooLong.value))) return;
  if (operation === "remove" && removing.value !== value) return;
  failure.value = undefined;
  flash("");
  emit("apply", { kind: "qqWatch", operation, value, revision: props.revision }, error => {
    if (error) {
      failure.value = { code: operation === "add" ? "" : value, message: error };
      void nextTick(() => panel.value?.querySelector(".failure")?.scrollIntoView({ block: "center" }));
      return;
    }
    if (operation === "add") draft.value = "";
    removing.value = "";
    flash({ add: "已保存关注", pause: "已暂停关注", resume: "已恢复关注", remove: "已取消关注" }[operation]);
  });
}
</script>

<template>
  <section ref="panel" aria-label="关注列表" class="watches">
    <header class="spread gap">
      <h3>关注列表 <span>{{ watches.length }} / 12</span></h3>
      <span role="status">{{ notice }}</span>
    </header>
    <form class="line gap" @submit.prevent="change('add', draft.trim())">
      <input v-model="draft" type="search" class="grow" aria-label="关注内容" aria-describedby="watch-hint"
        placeholder="例如 离线运行、支付重试" autocomplete="off" spellcheck="false" :disabled="disabled"
        @input="failure = undefined" />
      <button class="tonal" :disabled="disabled || full || tooLong || !draft.trim()">添加关注</button>
    </form>
    <p v-if="tooLong" role="alert">请将关注内容缩短到 120 字以内。</p>
    <p v-else-if="failure?.code === ''" class="failure" role="alert">{{ failure.message }}</p>
    <p v-if="full" class="paused">已满 12 项，取消一项后可继续添加。</p>
    <p id="watch-hint">输入短语或一句话。只保存分类、关联标识和进展，不保存问题原文。</p>
    <p>{{ push ? "提醒遵循主动推送设置。" : "推送已关，本机仍可更新和查询。" }}恢复关注不补发。</p>
    <details>
      <summary>在 QQ 私聊中管理关注</summary>
      <p v-if="!dialogue">先开启「连续追问」并保存 QQ 设置。</p>
      <p>发「关注列表」查看全部，发「关注 {{ example }}」查看进展。追问时可发「帮我记住这个问题」。不再关注时发「取消关注 {{ example }}」。</p>
    </details>
    <ul>
      <li v-for="item in watches" :key="item.code" :aria-label="item.code + ' ' + item.title">
        <div class="line gap">
          <code>{{ item.code }}</code>
          <strong class="grow">{{ item.title }}</strong>
          <b v-if="item.paused" class="paused">已暂停</b>
        </div>
        <div class="spread meta">
          <span>{{ item.status }}</span>
          <time v-if="item.updatedAt" :datetime="item.updatedAt">{{ stamp(item.updatedAt) }}</time>
          <span v-else>暂无更新</span>
        </div>
        <p v-if="item.summary" class="summary">{{ item.summary }}</p>
        <p v-if="failure?.code === item.code" class="failure" role="alert">{{ failure.message }}</p>
        <template v-if="removing === item.code">
          <p>确认取消关注「{{ item.title }}」？</p>
          <div class="line gap confirm">
            <button class="primary" :disabled="disabled" @click="change('remove', item.code)">确认取消关注</button>
            <button class="text" :disabled="disabled" @click="confirmRemoval('')">保留关注</button>
          </div>
        </template>
        <div v-else class="line actions">
          <button :disabled="disabled" @click="change(item.paused ? 'resume' : 'pause', item.code)">
            {{ item.paused ? "恢复关注" : "暂停关注" }}
          </button>
          <button :disabled="disabled" @click="confirmRemoval(item.code)">取消关注</button>
        </div>
      </li>
    </ul>
  </section>
</template>

<style scoped>
.watches { scroll-margin-top: 12px; padding-bottom: 12px; margin-bottom: 12px; border-bottom: 1px solid var(--divider); font-size: 13px; }
h3, strong { font-size: 14px; font-weight: 600; }
h3 span, .meta, p { color: var(--muted); }
h3 span, time { font-size: 12px; font-weight: 400; font-variant-numeric: tabular-nums; }
h3 span { margin-left: 6px; }
h3 { flex: none; }
[role="status"] { text-align: right; }
form { margin: 8px 0; }
input { height: 36px; font: inherit; color: var(--ink); background: var(--surface); border: 1px solid var(--outline); border-radius: var(--r-s); padding: 0 8px; }
input::placeholder { color: var(--muted); }
p { margin-top: 4px; text-wrap: pretty; }
summary { width: fit-content; cursor: pointer; padding: 5px 0; }
li { list-style: none; padding: 10px 0 4px; border-top: 1px solid var(--divider); }
li, details p { user-select: text; }
code { padding: 0 6px; font: 600 13px/22px Consolas, monospace; color: var(--on-secondary-container); background: var(--secondary-container); border-radius: var(--r-xs); }
.meta { flex-wrap: wrap; gap: 2px 8px; margin-top: 5px; }
.summary { color: var(--ink); white-space: pre-line; }
.confirm { margin-top: 6px; }
.actions { gap: 18px; }
.actions button { font-weight: 600; min-height: 34px; }
.actions button:hover, summary:hover { text-decoration: underline; }
.actions button:first-child, [role="status"], summary { color: var(--secondary); }
.actions button:last-child, [role="alert"] { color: var(--error); }
.paused { color: var(--tertiary); }
</style>
