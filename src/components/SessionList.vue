<script setup lang="ts">
import { computed } from "vue";
import { timeAgo, clock } from "../lib/activity";
import type { SessionStatus } from "../lib/types";

const props = defineProps<{ sessions: SessionStatus[]; recent?: SessionStatus[]; project: string; now: number }>();
const labels = { active: "进行中", quiet: "暂时无更新", ended: "已结束", interrupted: "已中断" };
const rows = computed(() => {
  const counts = new Map<string, number>();
  const sessions = props.sessions.map(s => {
    const name = s.linked ? props.project : s.projectName || "其他目录";
    const number = (counts.get(name) ?? 0) + 1;
    counts.set(name, number);
    return { ...s, name, number };
  });
  return sessions.map(s => counts.get(s.name) === 1 ? { ...s, number: null } : s);
});
</script>

<template>
  <ul v-if="rows.length" class="sessions" aria-label="Codex 主会话">
    <li v-for="(s, i) in rows" :key="i" :class="s.phase">
      <div class="session grow">
        <strong>
          <span :title="s.name">{{ s.name }}</span><span v-if="s.number"> · {{ s.number }}</span>
          <span class="session-scope" :class="{ linked: s.linked }">{{ s.linked ? "当前仓库" : "仅状态" }}</span>
        </strong>
        <small>{{ clock.format(s.startedAt * 1000) }} 开始 · {{ timeAgo(s.lastActivityAt, now) }}{{ s.phase === "ended" ? "结束" : s.phase === "interrupted" ? "中断" : "更新" }}</small>
      </div>
      <span class="phase tight">{{ labels[s.phase] }}</span>
    </li>
  </ul>
  <details v-if="recent?.length" class="recent">
    <summary>近 24 小时已结束或中断 · {{ recent.length }}</summary>
    <SessionList :sessions="recent" :project="project" :now="now" />
  </details>
</template>

<style scoped>
li, strong, .phase { display: flex; }
.sessions {
  width: 100%; max-height: 174px; overflow-y: auto; text-align: left; list-style: none; padding: 0 4px; flex: none;
  font-variant-numeric: tabular-nums;
}
.recent { width: 100%; text-align: left; color: var(--ink); }
.recent summary { cursor: pointer; padding: 4px 6px; font-size: var(--fs-sm); color: var(--subtle); }
.recent summary:hover { color: var(--secondary); }
li { align-items: center; gap: 8px; padding: 9px 2px; }
li + li { border-top: 1px solid var(--divider); }
strong { align-items: baseline; white-space: nowrap; font-size: var(--fs-md); font-weight: 600; }
strong span:first-child { overflow: hidden; text-overflow: ellipsis; }
.session-scope { flex: none; margin-left: 7px; font-size: var(--fs-sm); color: var(--subtle); font-weight: 500; }
.session-scope.linked { color: var(--secondary); }
small, .phase { color: var(--subtle); font-size: var(--fs-sm); }
small { display: block; margin-top: 2px; }
.phase { align-items: center; white-space: nowrap; }
.phase::before { content: ""; width: 7px; height: 7px; border-radius: 50%; background: var(--outline); }
.active .phase { color: var(--secondary); font-weight: 600; }
.active .phase::before { background: currentColor; }
.quiet .phase::before { background: var(--tertiary); }
</style>
