<script setup lang="ts">
import { computed } from "vue";
import { isWorkflow, type Capability, type Handoff } from "../../lib/handoff";
import MoreRows from "./MoreRows.vue";
import Citations from "./Citations.vue";

const props = defineProps<{ data: Handoff; disabled: boolean }>();
const emit = defineEmits<{ merge: [id: string] }>();
const sections = computed(() => [
  { secondary: false, entries: props.data.capabilities.filter(isWorkflow)
    .sort((a,b) => Number(b.id === props.data.reading?.flow) - Number(a.id === props.data.reading?.flow)) },
  { secondary: true, entries: props.data.capabilities.filter(cap => !isWorkflow(cap)) },
]);
const links = computed(() => props.data.decisions.filter(d => d.active && d.kind === "link"));
const checks = computed(() => new Map(props.data.passed.map(p => [p.id, p])));
const forCapability = (cap: Capability) => links.value.filter(d => d.capabilityId === cap.id && d.subject !== null);
function status(cap: Capability) {
  if (props.data.reading?.current === false) return "上次记录";
  if (cap.facets.conflict) return "说明有分歧";
  if (cap.needsReview) return "需核对";
  if (forCapability(cap).some(d => !d.stale && checks.value.get(d.subject ?? "")?.stale === false)) {
    return "已关联通过记录";
  }
  if (cap.evidence.some(e => e.kind === "implementation")) return isWorkflow(cap) ? "有入口声明" : "已定位代码";
  if (cap.evidence.some(e => e.kind === "test")) return "有测试定义";
  if (cap.evidence.some(e => e.kind === "manifest" || e.kind === "document")) return isWorkflow(cap) ? "文档说明" : "有声明";
  return "";
}
function showPurpose(cap: Capability) {
  if (!cap.purpose || cap.purpose === props.data.purpose || cap.facets.conflict) return false;
  if (!isWorkflow(cap)) return true;
  return !(cap.output && (cap.input || cap.facets.trigger));
}
function extra(cap: Capability) {
  return Object.entries(cap.facets).filter(([name]) => !["conflict", "implementation", "test", "trigger"].includes(name));
}
</script>

<template>
  <section class="reading-section">
    <h3>能力与边界</h3>
    <p v-if="data.reading?.current === false" class="reading-note">已保留上次采集的线索，可能与现在的行为不同。</p>
    <p v-else-if="!sections[0]?.entries.length" class="reading-note">
      {{ data.linked ? "还缺少能说明用户如何使用项目的依据。" : "连接此仓库后，可以从文档和实现中核对能力。" }}
    </p>
    <component v-for="group in sections" :key="String(group.secondary)" :is="group.secondary ? 'details' : 'div'"
      v-show="group.entries.length" :class="{ supplement: group.secondary }">
      <summary v-if="group.secondary">技术入口与项目说明（{{ group.entries.length }}）</summary>
      <MoreRows :key="data.version" :items="group.entries" :limit="group.secondary ? group.entries.length : 2" label="能力" v-slot="{ item: cap }">
        <article :key="cap.id" class="reading-entry">
          <div class="reading-row">
            <h4>{{ cap.name }}</h4>
            <span class="reading-meta" :class="{ caution: cap.needsReview || cap.facets.conflict }">{{ status(cap) }}</span>
          </div>
          <p v-if="cap.facets.conflict" class="caution">{{ cap.facets.conflict }}</p>
          <p v-if="showPurpose(cap)">{{ cap.purpose }}</p>
          <dl v-if="!group.secondary && !cap.facets.conflict && (cap.input || cap.output || cap.facets.trigger)" class="io">
            <template v-if="cap.input"><dt>输入</dt><dd>{{ cap.input }}</dd></template>
            <template v-if="cap.facets.trigger && cap.input !== cap.facets.trigger"><dt>操作</dt><dd>{{ cap.facets.trigger }}</dd></template>
            <template v-if="cap.output"><dt>预期</dt><dd>{{ cap.output }}</dd></template>
          </dl>
          <p v-if="cap.boundary && !cap.facets.conflict && !(showPurpose(cap) && cap.purpose.includes(cap.boundary))" class="reading-note">
            <strong>边界</strong>{{ cap.boundary }}
          </p>
          <p v-for="link in forCapability(cap)" :key="link.id" class="reading-note">
            <strong>{{ checks.get(link.subject ?? "")?.label || "原检查" }}</strong>{{ link.reason }}
            <span v-if="link.stale" class="caution">（需重新核对）</span>
          </p>
          <div class="reading-options">
            <Citations :items="cap.evidence" :workflow="!group.secondary" />
            <details v-if="group.secondary || (!showPurpose(cap) && cap.purpose && !cap.facets.conflict) || cap.dependencies.length || extra(cap).length || cap.next || data.capabilities.length > 1">
              <summary>{{ group.secondary ? "输入与输出" : "更多信息" }}</summary>
              <p v-if="!group.secondary && !showPurpose(cap) && !cap.facets.conflict && cap.purpose">{{ cap.purpose }}</p>
              <dl>
                <template v-if="group.secondary && cap.input"><dt>输入</dt><dd>{{ cap.input }}</dd></template>
                <template v-if="group.secondary && cap.output"><dt>输出</dt><dd>{{ cap.output }}</dd></template>
                <template v-if="cap.dependencies.length"><dt>依赖</dt><dd>{{ cap.dependencies.join("、") }}</dd></template>
              </dl>
              <ul v-if="extra(cap).length">
                <li v-for="[name, value] in extra(cap)" :key="name">{{ value }}</li>
              </ul>
              <p v-if="cap.next"><strong>核对方法</strong>{{ cap.next }}</p>
              <button v-if="data.capabilities.length > 1" class="reading-link" :disabled="disabled" @click="emit('merge', cap.id)">合并线索</button>
            </details>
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
.io { grid-template-columns: 32px minmax(0,1fr); align-items: baseline; }
.io dt { color: var(--secondary); font-size: 13px; font-weight: 600; }
ul { padding-left: 16px; margin: 6px 0; }
</style>
