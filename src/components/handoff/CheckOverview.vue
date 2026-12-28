<script setup lang="ts">
import { computed } from "vue";
import type { Handoff, PassGroup } from "../../lib/handoff";

const props = defineProps<{ data: Handoff; groups: PassGroup[] }>();
const emit = defineEmits<{ reveal: [kind: PassGroup["kind"]]; issue: [id: string] }>();
// Only execution citations describe failures. Static warnings and user
// constraints also occur in pending, but have no failed execution.
const failures = computed(() => props.data.pending.flatMap(issue => issue.evidence
  .filter(e => e.kind === "execution")
  .map(e => ({ id: issue.id, label: e.label, accepted: issue.accepted }))));
const first = computed(() => failures.value.find(f => !f.accepted) ?? failures.value[0]);
</script>

<template>
  <div v-if="first || data.passed.length" class="check-overview" role="group" aria-label="检查范围">
    <button v-if="first" class="result reading-link" @click="emit('issue', first.id)">
      <strong class="failure">{{ failures.length }} 条未通过</strong>
      <span>{{ failures.length > 1 ? "如 " : "" }}{{ first.label }}<span v-if="first.accepted" class="status"> · 已接受风险</span></span>
    </button>
    <template v-for="group in groups" :key="group.kind">
      <button v-if="group.items.length" class="result reading-link" @click="emit('reveal', group.kind)">
        <strong>{{ group.items.length }} 条{{ group.kind === "history" ? "历史通过" : "通过" }}</strong>
        <span>{{ group.items.length > 1 ? "如 " : "" }}{{ group.items[0].label }} · {{ group.items[0].scope || "执行目录未核实" }}<span
          v-if="group.kind === 'history'" class="caution status"> · 需重新核对</span></span>
      </button>
      <div v-if="group.kind === 'current' && group.items.length" class="reading-meta">
        通过仅限对应目录和参数。{{ group.items[0].limit }}
      </div>
    </template>
  </div>
</template>

<style scoped>
.check-overview {
  display: grid; grid-template-columns: auto minmax(0, 1fr); margin-block: 7px;
  column-gap: 10px; font-size: 13px; text-wrap: pretty;
}
.check-overview > * { grid-column: 1 / -1; }
.result {
  display: grid; grid-template-columns: auto minmax(0, 1fr); grid-template-columns: subgrid;
  column-gap: inherit; align-items: baseline;
  width: 100%; text-align: left; line-height: 1.55; overflow-wrap: anywhere;
}
.result strong { font-weight: 600; font-variant-numeric: tabular-nums; }
.status { display: inline-block; }
.failure { color: var(--error); }
button.result { align-content: center; }
button.result strong { text-decoration: underline; text-underline-offset: 3px; }
button.result > span { color: var(--ink); font-weight: 400; }
</style>
