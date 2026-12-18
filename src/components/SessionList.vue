<script setup lang="ts">
import { computed } from "vue";
import { timeAgo } from "../lib/activity";
import type { SessionStatus } from "../lib/types";

const props = defineProps<{ sessions: SessionStatus[]; recent?: SessionStatus[]; project: string; now: number }>();
const labels = { active: "进行中", quiet: "暂时无更新", ended: "已结束", interrupted: "已中断" };
const time = new Intl.DateTimeFormat("zh-CN", { hour: "2-digit", minute: "2-digit", hour12: false });
const rows = computed(() => {
  const names = props.sessions.map(s => s.linked ? props.project : s.projectName || "其他目录");
  const counts = new Map<string, number>();
  const seen = new Map<string, number>();
  for (const name of names) counts.set(name, (counts.get(name) ?? 0) + 1);
  return props.sessions.map((s, i) => {
    const name = names[i];
    const ordinal = (seen.get(name) ?? 0) + 1;
    seen.set(name, ordinal);
    return { ...s, name, number: counts.get(name)! > 1 ? ordinal : null };
  });
});
</script>

<template>
  <ul v-if="rows.length" class="sessions" aria-label="Codex 主会话">
    <li v-for="(s, i) in rows" :key="i" :class="s.phase">
      <div class="session">
        <strong><span :title="s.name">{{ s.name }}</span><span v-if="s.number"> · {{ s.number }}</span></strong>
        <small><template v-if="!s.linked && s.projectName">仅状态 · </template>{{ time.format(s.startedAt * 1000) }} 开始 · {{ timeAgo(s.lastActivityAt, now) }}{{ s.phase === "ended" ? "结束" : s.phase === "interrupted" ? "中断" : "更新" }}</small>
      </div>
      <span class="phase">{{ labels[s.phase] }}</span>
    </li>
  </ul>
  <details v-if="recent?.length" class="recent">
    <summary>近 24 小时已结束或中断 · {{ recent.length }}</summary>
    <SessionList :sessions="recent" :project="project" :now="now" />
  </details>
</template>

<style scoped>
.sessions {
  width: 100%;
  max-height: 174px;
  overflow-y: auto;
  text-align: left;
  list-style: none;
  padding: 0 4px;
  flex: none;
  font-variant-numeric: tabular-nums;
}
.recent {
  width: 100%;
  text-align: left;
  color: var(--md-on-surface);
}
.recent summary {
  cursor: pointer;
  padding: 4px 6px;
  font-size: var(--fs-sm);
  color: var(--md-on-surface-variant);
}
.recent summary:hover { color: var(--md-secondary); }
li {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 9px 2px;
}
li + li { border-top: 1px solid var(--md-outline-variant); }
.session { flex: 1; min-width: 0; }
strong { display: flex; white-space: nowrap; font-size: var(--fs-md); font-weight: 600; }
strong span:first-child { overflow: hidden; text-overflow: ellipsis; }
small, .phase { color: var(--md-on-surface-variant); font-size: var(--fs-sm); }
small { display: block; margin-top: 2px; }
.phase { display: flex; align-items: center; gap: 6px; white-space: nowrap; }
.phase::before { content: ""; width: 7px; height: 7px; border-radius: 50%; background: var(--md-outline); }
.active .phase { color: var(--md-secondary); font-weight: 600; }
.active .phase::before { background: currentColor; }
.quiet .phase::before { background: var(--md-tertiary); }
</style>
