<script setup lang="ts">
import { computed } from "vue";
import { kinds, when, type Decision, type DecisionInput, type Handoff } from "../../lib/handoff";
import MoreRows from "./MoreRows.vue";

const props = defineProps<{ data: Handoff; disabled: boolean }>();
const emit = defineEmits<{ update: [item: Decision]; withdraw: [item: Decision]; create: [] }>();

const current = computed(() => props.data.decisions.filter(d => d.active));
const older = computed(() => props.data.decisions.filter(d => !d.active));
const historyLabel = computed(() => older.value.some(d => d.expired) ? "历史记录与失效原因" :
  older.value.some(d => d.kind === "withdraw") ? "历史记录与撤回理由" : "已替代的记录");
const sections = computed(() => [{ rows: current.value, past: false }, { rows: older.value, past: true }]);
const editable = (kind: DecisionInput["kind"]) => ["decision", "goal", "constraint"].includes(kind);
const capability = (id: string | null) => props.data.capabilities.find(c => c.id === id)?.name;
function summary(item: Decision) {
  if (item.text) return item.text;
  const scope = capability(item.capabilityId);
  if (item.kind === "accept") return props.data.pending.find(r => r.id === item.subject)?.title ?? "当时接受了这项风险";
  if (item.kind === "link") {
    const result = props.data.passed.find(r => r.id === item.subject);
    return (result?.label ?? "先前通过的检查") + "关联到「" + (scope || "原能力") + "」";
  }
  if (item.kind === "merge") return "已将相关线索并入「" + (scope || "原能力") + "」";
  return kinds[item.kind];
}
function previous(id: string) {
  const entry = props.data.decisions.find(d => d.id === id);
  return entry ? "替代了第 " + entry.version + " 版的记录" : "替代了较早的记录";
}
</script>

<template>
  <section class="reading-section">
    <div class="reading-row">
      <h3>目标与决策</h3>
      <button class="reading-link" :disabled="disabled" @click="emit('create')">记录决策</button>
    </div>
    <p v-if="!current.length" class="reading-note">原因未记录。可在这里写下目标、约束和选择它们的理由。</p>
    <template v-for="{ rows, past } in sections" :key="String(past)">
      <component v-if="rows.length" :is="past ? 'details' : 'div'">
        <summary v-if="past">{{ historyLabel }}（{{ rows.length }}）</summary>
        <MoreRows :items="rows" :limit="3" label="记录" v-slot="{ item }">
          <article class="reading-entry">
            <div class="reading-row">
              <span class="kind">{{ kinds[item.kind] }}<template v-if="(editable(item.kind) || item.kind === 'link') && item.capabilityId"> · {{ capability(item.capabilityId) || "原能力" }}</template></span>
              <span v-if="item.stale" class="caution">需重新核对</span>
            </div>
            <h4>{{ summary(item) }}</h4>
            <p v-if="item.expired" class="reading-note">当时的风险已解除或证据已变化。这条判断不再生效。</p>
            <p v-if="item.reason"><b>理由</b>{{ item.reason }}</p>
            <p v-else class="reading-note">原因未记录。</p>
            <p v-if="item.cost"><b>代价</b>{{ item.cost }}</p>
            <div class="reading-row">
              <span class="reading-meta">你于 {{ when(item.at) }} 确认<span v-if="item.supersedes && item.kind !== 'withdraw'">，{{ previous(item.supersedes) }}</span></span>
              <div v-if="!past" class="reading-options">
                <button v-if="editable(item.kind)" class="reading-link" :disabled="disabled" @click="emit('update', item)">更新记录</button>
                <button class="reading-link" :disabled="disabled" @click="emit('withdraw', item)">撤回记录</button>
              </div>
            </div>
          </article>
        </MoreRows>
      </component>
    </template>
  </section>
</template>

<style scoped>
.kind { color: var(--secondary); font-weight: 600; font-size: 13px; }
h4, p { white-space: pre-line; }
b { margin-right: 8px; font-size: 13px; }
</style>
