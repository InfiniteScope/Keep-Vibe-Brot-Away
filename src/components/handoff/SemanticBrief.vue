<script setup lang="ts">
import { nextTick, onBeforeUnmount, ref, shallowRef, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { Handoff } from "../../lib/handoff";

type Preview = { input: string; provider: string; token: string; ready: boolean };
const headings = { current: "使用方式", route: "业务流程", tradeoff: "设计取舍", recent: "近期方向", reason: "选择的理由", verify: "建议核对" };
type Source = { id: number; origin: string; text: string };
type Analysis = { sections: { kind: keyof typeof headings; text: string; refs: Source[] }[] };
type State =
  | { step: "idle" | "loading" }
  | { step: "preview" | "sending"; preview: Preview }
  | { step: "done"; result: Analysis; provider: string }
  | { step: "error"; message: string };

const props = defineProps<{ data: Handoff; disabled: boolean }>();
const state = shallowRef<State>({ step: "idle" });
const includeDocs = ref(false);
const open = ref(false);
const local = ref(true);
const modes = ref<HTMLElement>();
let generation = 0;
function clear() {
  generation++;
  local.value = true;
  includeDocs.value = false;
  state.value = { step: "idle" };
}
watch(() => props.data, () => {
  clear();
  open.value = false;
}, { flush: "sync" });
onBeforeUnmount(clear);

function failure(ticket: number, error: unknown) {
  if (ticket !== generation) return;
  // The backend returns static, user-facing errors. Never display provider bodies.
  const message = typeof error === "string" && error.length < 100 && !error.includes("\n")
    ? error : "暂时无法解读。可以继续看本地摘要，稍后再试。";
  state.value = { step: "error", message };
}
function args() {
  return { projectKey: props.data.projectKey, version: props.data.version, includeDocs: includeDocs.value };
}
async function prepare() {
  if (props.disabled || (state.value.step !== "idle" && state.value.step !== "error")) return;
  const ticket = ++generation;
  state.value = { step: "loading" };
  try {
    const preview = await invoke<Preview>("preview_handoff_analysis", args());
    if (ticket !== generation) return;
    if (!preview.input.trim() || !preview.provider.trim() || !preview.token.trim()) throw new Error();
    state.value = { step: "preview", preview };
  } catch (error) { failure(ticket, error); }
}

async function send() {
  if (props.disabled || state.value.step !== "preview" || !state.value.preview.ready) return;
  const { preview } = state.value;
  const ticket = ++generation;
  state.value = { step: "sending", preview };
  try {
    const result = await invoke<Analysis>("analyze_handoff", { ...args(), token: preview.token });
    if (ticket !== generation) return;
    state.value = { step: "done", result, provider: preview.provider };
    local.value = false;
    const reveal = open.value;
    open.value = false;
    await nextTick();
    if (reveal && ticket === generation) {
      modes.value?.scrollIntoView({ block: "start" });
      modes.value?.querySelector<HTMLButtonElement>("button[aria-pressed=true]")?.focus({ preventScroll: true });
    }
  } catch (error) { failure(ticket, error); }
}
</script>

<template>
  <section class="semantic-brief" aria-label="项目摘要">
    <div v-if="state.step === 'done'" ref="modes" class="reading-options mode" role="group" aria-label="摘要来源">
      <button class="reading-link" :aria-pressed="local" @click="local = true">本地摘要</button>
      <button class="reading-link" :aria-pressed="!local" @click="local = false">模型解读</button>
      <button class="reading-link push" @click="clear">清除解读</button>
    </div>
    <div v-if="state.step === 'done' && !local" class="interpretation" role="status">
      <p class="reading-meta">{{ state.provider }} 的推测，仅供核对。阅读位置和决策保持不变。</p>
      <article v-for="part in state.result.sections" :key="part.kind">
        <h4>{{ headings[part.kind] }}</h4>
        <p>{{ part.text }}</p>
        <details>
          <summary>这段的依据（{{ part.refs.length }}）</summary>
          <blockquote v-for="source in part.refs" :key="source.id">
            <cite>{{ source.origin }}</cite>
            <p>{{ source.text }}</p>
          </blockquote>
        </details>
      </article>
    </div>
    <slot v-else />
    <slot name="priority" :interpreted="state.step === 'done' && !local" />
    <details v-if="data.linked && data.saved && data.reading?.current !== false && state.step !== 'done'"
      class="analysis-control" :open="open" @toggle="open = ($event.target as HTMLDetailsElement).open">
      <summary>模型解读 <span class="reading-meta">可选</span></summary>
      <template v-if="state.step === 'preview' || state.step === 'sending'">
        <p>将发送给 <strong>{{ state.preview.provider }}</strong></p>
        <p class="reading-note">请先核对下面的资料。只有点「发送并解读」才会提交给模型服务。</p>
        <pre tabindex="0" aria-label="待发送的 JSON" dir="ltr">{{ state.preview.input }}</pre>
        <p v-if="state.step === 'sending'" role="status">正在请求解读…</p>
        <template v-else>
          <p v-if="!state.preview.ready" class="reading-note">请在设置里填写模型名称后重新预览。</p>
          <div class="reading-options">
            <button v-if="state.preview.ready" class="tonal" :disabled="disabled" @click="send">发送并解读</button>
            <button class="reading-link" @click="clear">取消</button>
          </div>
        </template>
      </template>
      <template v-else>
        <p class="reading-note">用项目自述、操作说明和提交标题整理一份带出处的交接说明。个人目标、个人决策、代码调用和执行日志留在本机。</p>
        <label><input type="checkbox" v-model="includeDocs" :disabled="state.step === 'loading'" /> 另附文档中的业务流程、设计取舍和原文摘录（共最多 8 条）</label>
        <p v-if="state.step === 'error'" class="warning" role="alert">{{ state.message }}</p>
        <p v-if="state.step === 'loading'" role="status">正在核对本地材料…</p>
        <button v-else class="reading-link" :disabled="disabled" @click="prepare">本地预览</button>
      </template>
    </details>
  </section>
</template>

<style scoped>
.semantic-brief { min-width: 0; overflow-wrap: anywhere; }
.mode { margin-block: 8px; }
.mode button[aria-pressed="true"] { color: var(--ink); box-shadow: inset 0 -2px var(--ink); }
.interpretation article { margin-top: 9px; }
.interpretation p { margin-top: 3px; }
.interpretation blockquote { padding-inline-start: 10px; margin-block: 6px; border-inline-start: 2px solid var(--divider); }
.interpretation cite { font-style: normal; color: var(--secondary); }
.analysis-control { margin-top: 6px; }
summary span { margin-inline-start: 6px; font-weight: 400; }
label { display: flex; align-items: center; gap: 7px; margin-block: 7px; }
input { accent-color: var(--secondary); }
pre {
  margin-block: 8px; padding: 10px; max-height: 32vh; overflow: auto; white-space: pre-wrap;
  overflow-wrap: anywhere; border: 1px solid var(--divider); border-radius: var(--r-s);
  font: 12px/1.6 "Cascadia Mono", Consolas, monospace; user-select: text;
}
</style>
