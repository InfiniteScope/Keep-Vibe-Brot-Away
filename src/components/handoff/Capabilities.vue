<script setup lang="ts">
import { computed } from "vue";
import { isWorkflow, type Capability, type Handoff } from "../../lib/handoff";
import MoreRows from "./MoreRows.vue";
import Citations from "./Citations.vue";

const props = defineProps<{ data: Handoff; disabled: boolean }>();
const emit = defineEmits<{ merge: [id: string] }>();
const sections = computed(() => [
  { secondary: false, entries: props.data.capabilities.filter(isWorkflow) },
  { secondary: true, entries: props.data.capabilities.filter(cap => !isWorkflow(cap)) },
]);
const links = computed(() => props.data.decisions.filter(d => d.active && d.kind === "link"));
const checks = computed(() => new Map(props.data.passed.map(p => [p.id, p])));
const forCapability = (cap: Capability) => links.value.filter(d => d.capabilityId === cap.id && d.subject !== null);
function status(cap: Capability) {
  if (cap.needsReview) return "需核对";
  if (forCapability(cap).some(d => !d.stale && checks.value.get(d.subject ?? "")?.stale === false)) {
    return "已关联通过记录";
  }
  if (cap.evidence.some(e => e.kind === "implementation")) return "已定位实现";
  if (cap.evidence.some(e => e.kind === "manifest" || e.kind === "document")) return "有声明";
  if (cap.evidence.some(e => e.kind === "test")) return "有测试定义";
  return "";
}
</script>

<template>
  <section class="reading-section">
    <h3>能力与边界</h3>
    <p v-if="!sections[0]?.entries.length" class="reading-note">
      {{ data.linked ? "还缺少能说明用户如何使用项目的依据。" : "连接此仓库后，可以从文档和实现中核对能力。" }}
    </p>
    <component v-for="group in sections" :key="String(group.secondary)" :is="group.secondary ? 'details' : 'div'"
      v-show="group.entries.length" :class="{ supplement: group.secondary }">
      <summary v-if="group.secondary">技术入口与项目说明（{{ group.entries.length }}）</summary>
      <MoreRows :items="group.entries" :limit="group.secondary ? group.entries.length : 2" label="能力" v-slot="{ item: cap }">
        <article :key="cap.id" class="reading-entry">
          <div class="reading-row">
            <h4>{{ cap.name }}</h4>
            <span class="reading-meta" :class="{ caution: cap.needsReview }">{{ status(cap) }}</span>
          </div>
          <p v-if="cap.purpose && cap.purpose !== data.purpose">{{ cap.purpose }}</p>
          <p v-if="cap.boundary" class="reading-note"><strong>边界</strong>{{ cap.boundary }}</p>
          <p v-for="link in forCapability(cap)" :key="link.id" class="reading-note">
            <strong>{{ checks.get(link.subject ?? "")?.label || "原检查" }}</strong>{{ link.reason }}
            <span v-if="link.stale" class="caution">（需重新核对）</span>
          </p>
          <div class="reading-options">
            <details>
              <summary>输入与输出</summary>
              <dl>
                <dt>输入</dt><dd>{{ cap.input || "待核对" }}</dd>
                <dt>输出</dt><dd>{{ cap.output || "待核对" }}</dd>
                <template v-if="cap.dependencies.length"><dt>依赖</dt><dd>{{ cap.dependencies.join("、") }}</dd></template>
              </dl>
              <ul v-if="Object.keys(cap.facets).length">
                <li v-for="(value, name) in cap.facets" :key="name">{{ value }}</li>
              </ul>
              <p v-if="cap.next"><strong>核对方法</strong>{{ cap.next }}</p>
              <button v-if="data.capabilities.length > 1" class="reading-link" :disabled="disabled" @click="emit('merge', cap.id)">合并线索</button>
            </details>
            <Citations :items="cap.evidence" />
          </div>
        </article>
      </MoreRows>
    </component>
  </section>
</template>

<style scoped>
strong { color: var(--ink); margin-right: 7px; }
dl { display: grid; grid-template-columns: auto minmax(0,1fr); gap: 4px 12px; margin: 5px 0; }
dt { color: var(--muted); }
ul { padding-left: 16px; margin: 6px 0; }
</style>
