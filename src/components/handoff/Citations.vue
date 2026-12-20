<script setup lang="ts">
import type { Citation } from "../../lib/handoff";

defineProps<{ items: Citation[]; workflow?: boolean }>();
const labels: Record<string, string> = {
  document: "文档声明", manifest: "清单声明", implementation: "实现位置", test: "测试定义",
  workspace: "工作区", commit: "提交记录", execution: "实际执行",
};
</script>

<template>
  <details v-if="items.length" class="citations">
    <summary>查看依据（{{ items.length }}）</summary>
    <ul>
      <li v-for="(source, index) in items" :key="index">
        <span>{{ workflow && source.kind === "implementation" ? "入口位置" : labels[source.kind] ?? "本地依据" }}</span>{{ source.label }}
        <code v-if="source.path" dir="ltr">{{ source.path }}{{ source.line ? ":" + source.line : "" }}</code>
      </li>
    </ul>
  </details>
</template>

<style scoped>
.citations li { list-style: none; padding: 4px 0 4px 10px; border-inline-start: 2px solid var(--divider); }
.citations li + li { margin-top: 4px; }
.citations span { margin-right: 7px; color: var(--muted); }
.citations code {
  display: block; color: var(--ink); font: 12px/1.65 "Cascadia Mono", Consolas, monospace;
  unicode-bidi: isolate; overflow-wrap: anywhere; user-select: all;
}
</style>
