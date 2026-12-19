<script setup lang="ts">
import { onBeforeUnmount, shallowRef, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { Handoff } from "../../lib/handoff";

type Preview = { input: string; provider: string; token: string };
type Analysis = { summary: string; why: string; attention: string; refs: string[] };
type State =
  | { step: "idle" | "loading" }
  | { step: "preview" | "sending"; preview: Preview }
  | { step: "done"; result: Analysis; provider: string }
  | { step: "error"; message: string };

const props = defineProps<{ data: Handoff }>();
const state = shallowRef<State>({ step: "idle" });
let generation = 0;
function clear() {
  generation++;
  state.value = { step: "idle" };
}
// A refreshed reading period can replace the data without changing the version.
watch(() => props.data, clear, { flush: "sync" });
onBeforeUnmount(clear);

async function prepare() {
  if (state.value.step !== "idle" && state.value.step !== "error") return;
  const { projectKey, version } = props.data;
  const ticket = ++generation;
  state.value = { step: "loading" };
  try {
    const preview = await invoke<Preview>("preview_handoff_analysis", { projectKey, version });
    if (ticket !== generation) return;
    if (!preview.input.trim() || !preview.provider.trim() || !preview.token.trim()) throw new Error();
    state.value = { step: "preview", preview };
  } catch {
    if (ticket === generation) state.value = {
      step: "error", message: "无法生成本地预览。请检查模型服务设置或刷新项目记录后重试。",
    };
  }
}

async function send() {
  if (state.value.step !== "preview") return;
  const { preview } = state.value;
  const { projectKey, version } = props.data;
  const ticket = ++generation;
  state.value = { step: "sending", preview };
  try {
    const result = await invoke<Analysis>("analyze_handoff", { projectKey, version, token: preview.token });
    if (ticket === generation) state.value = { step: "done", result, provider: preview.provider };
  } catch {
    if (ticket === generation) state.value = {
      step: "error", message: "未能取得解读。仍可离线阅读本地记录，重试前请重新预览。",
    };
  }
}
</script>

<template>
  <details class="semantic-brief">
    <summary>模型解读 <span class="reading-meta">可选</span></summary>
    <template v-if="state.step === 'done'">
      <article role="status">
        <h4>模型推测 · {{ state.provider }}</h4>
        <p class="reading-note">以下内容仅供核对。你的决策和实际执行结果以本地记录为准。</p>
        <p>{{ state.result.summary }}</p>
        <h4>判断依据</h4>
        <p>{{ state.result.why }}</p>
        <h4>需留意</h4>
        <p>{{ state.result.attention }}</p>
        <template v-if="state.result.refs.length">
          <h4>参考来源</h4>
          <ul><li v-for="(title, index) in state.result.refs" :key="index">{{ title }}</li></ul>
        </template>
      </article>
      <button type="button" class="reading-link" @click="clear">清除解读</button>
    </template>
    <template v-else-if="state.step === 'preview' || state.step === 'sending'">
      <p>模型服务：<strong>{{ state.preview.provider }}</strong></p>
      <p class="reading-note">请核对以下 JSON 是否含有敏感信息。点击「发送并解读」会将它交给上述服务处理。</p>
      <pre tabindex="0" aria-label="待发送的 JSON" dir="ltr">{{ state.preview.input }}</pre>
      <p v-if="state.step === 'sending'" role="status">正在请求模型解读…</p>
      <div v-else class="reading-options">
        <button type="button" class="tonal" @click="send">发送并解读</button>
        <button type="button" class="reading-link" @click="clear">取消</button>
      </div>
    </template>
    <template v-else>
      <p class="reading-note">本地预览不会发送数据。跳过解读也可以离线阅读和记录决策。</p>
      <p v-if="state.step === 'error'" class="warning" role="alert">{{ state.message }}</p>
      <p v-if="state.step === 'loading'" role="status">正在生成本地预览…</p>
      <button v-else type="button" class="reading-link" @click="prepare">本地预览</button>
    </template>
  </details>
</template>

<style scoped>
.semantic-brief { min-width: 0; margin-block: 6px; overflow-wrap: anywhere; }
summary span { margin-inline-start: 5px; font-weight: 400; }
pre {
  margin-block: 8px; padding: 10px; max-height: 32vh; overflow: auto; white-space: pre-wrap;
  overflow-wrap: anywhere; border: 1px solid var(--divider); border-radius: var(--r-s);
  font: 12px/1.6 "Cascadia Mono", Consolas, monospace; user-select: text;
}
h4 { margin-top: 8px; }
article p { white-space: pre-wrap; margin-top: 3px; }
ul { padding-inline-start: 18px; }
</style>
