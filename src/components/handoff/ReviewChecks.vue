<script setup lang="ts">
import { computed, nextTick, ref } from "vue";
import { when, type Handoff, type PassGroup } from "../../lib/handoff";
import Citations from "./Citations.vue";
import MoreRows from "./MoreRows.vue";

const props = defineProps<{ data: Handoff; disabled: boolean; groups: PassGroup[] }>();
const emit = defineEmits<{ accept: [id: string]; link: [id: string] }>();
const issues = computed(() => [...props.data.pending].sort((a,b) => Number(a.accepted) - Number(b.accepted)));
const issueList = ref<HTMLElement>();
const expanded = ref(false);
const issueLimit = 3;
async function revealIssue(id: string) {
  if (issues.value.findIndex(item => item.id === id) >= issueLimit) {
    expanded.value = true;
    await nextTick();
  }
  const headings = issueList.value?.querySelectorAll<HTMLElement>("[data-issue]");
  const heading = Array.from(headings ?? []).find(el => el.dataset.issue === id);
  heading?.focus({ preventScroll: true });
  heading?.scrollIntoView({ block: "start" });
}
const subject = (id: string) => props.data.decisions.find(d => d.kind === "accept" && d.active && d.subject === id)?.reason;
const records = ref<HTMLDetailsElement[]>([]);
function reveal(kind: PassGroup["kind"]) {
  const target = records.value.find(el => el.dataset.group === kind);
  if (!target) return;
  target.open = true;
  const summary = target.querySelector("summary");
  summary?.focus({ preventScroll: true });
  summary?.scrollIntoView({ block: "start" });
}
defineExpose({ reveal, revealIssue });
const query = ref("");
const matches = computed(() => {
  const keyword = query.value.trim().toLowerCase();
  if (!keyword) return props.data.observations;
  return props.data.observations.filter(item => [
    item.title, item.detail, item.channel, item.scope, ...item.evidence.flatMap(e => [e.path, e.label]),
  ].some(s => s.toLowerCase().includes(keyword)));
});
</script>

<template>
  <section ref="issueList" class="reading-section">
    <h3>仍待确认</h3>
    <p v-if="!issues.length" class="reading-note">{{ groups.some(g => g.kind === "current" && g.items.length)
      ? "没有记录到未解决的问题。已通过的检查只适用于当时的执行范围。"
      : "尚未记录到未解决的问题，也没有适用于当前版本的检查结果。" }}</p>
    <MoreRows :items="issues" :limit="issueLimit" v-model:expanded="expanded" label="未决事项" v-slot="{ item }">
      <article :key="item.id" class="reading-entry">
        <div class="reading-row">
          <h4 :data-issue="item.id" tabindex="-1">{{ item.title }}</h4>
          <span v-if="item.accepted" class="reading-meta">已接受当前风险</span>
        </div>
        <p>{{ item.detail }}</p>
        <p v-if="item.accepted && subject(item.id)"><b>接受理由</b>{{ subject(item.id) }}</p>
        <p v-if="item.next" class="reading-note"><b>核对方法</b>{{ item.next }}</p>
        <div class="reading-options">
          <time v-if="item.at" class="reading-meta">{{ when(item.at) }}</time>
          <Citations :items="item.evidence" />
          <button v-if="!item.accepted" class="reading-link" :disabled="disabled" @click="emit('accept', item.id)">接受当前风险</button>
        </div>
      </article>
    </MoreRows>
    <!-- Keep the same run open when a disconnect moves it into history. -->
    <details v-for="group in groups" :key="group.items[0]?.id ?? group.kind" ref="records" :data-group="group.kind" class="supplement">
      <summary>{{ group.kind === "history" ? "历史通过记录" : "通过记录" }}（{{ group.items.length }}）</summary>
      <p v-if="group.kind === 'history'" class="reading-note">历史结果不能证明当前版本通过，请重新核对执行范围和提交。</p>
      <p v-else class="reading-note">{{ group.items.length ? "通过只适用于当时执行的检查。" : "尚无带明确通过结果的检查。测试定义只说明存在用例。" }}</p>
      <MoreRows :items="group.items" :limit="3" label="通过记录" v-slot="{ item }">
        <article :key="item.id" class="reading-entry">
          <div class="reading-row">
            <h4>{{ item.label }}</h4>
            <span v-if="group.kind === 'history'" class="caution">需重新核对</span>
          </div>
          <p>{{ item.detail }}</p>
          <div class="reading-row">
            <time v-if="item.at" class="reading-meta">{{ when(item.at) }}</time>
            <button v-if="group.kind === 'current' && data.capabilities.length" class="reading-link" :disabled="disabled" @click="emit('link', item.id)">关联能力</button>
          </div>
        </article>
      </MoreRows>
    </details>
  </section>
  <section v-if="data.scenarios.length" class="reading-section">
    <h3>情景自测</h3>
    <MoreRows :items="data.scenarios" :limit="1" label="情景" v-slot="{ item }">
      <article :key="item.question" class="reading-entry">
        <h4>{{ item.question }}</h4>
        <details>
          <summary>查看解释</summary>
          <p><b>已知</b>{{ item.fact }}</p>
          <p><b>风险</b>{{ item.risk }}</p>
          <p><b>怎么判断</b>{{ item.check }}</p>
        </details>
      </article>
    </MoreRows>
  </section>
  <details v-if="data.observations.length" class="reading-section supplement">
    <summary>查看项目记录（{{ data.observations.length }}）</summary>
    <input type="search" v-model="query" placeholder="搜索变化、文件或依据" aria-label="搜索项目记录" />
    <p v-if="!matches.length" class="reading-note">没有匹配的记录。换个关键词试试。</p>
    <MoreRows :items="matches" :limit="5" label="项目记录" v-slot="{ item }">
      <article :key="item.id + item.at" class="reading-entry">
        <div class="reading-row reading-meta">
          <span>{{ item.scope }}</span>
          <time v-if="item.at">{{ when(item.at) }}</time>
        </div>
        <h4>{{ item.title }}</h4>
        <p>{{ item.detail }}</p>
        <p v-if="item.channel" class="reading-note">{{ item.channel }}</p>
        <Citations :items="item.evidence" />
      </article>
    </MoreRows>
  </details>
</template>

<style scoped>
b { margin-right: 6px; }
.supplement { margin-top: 8px; }
.supplement > summary { color: var(--ink); font-weight: 600; scroll-margin-top: 8px; }
input {
  display: block; width: 100%; font: inherit; color: var(--ink); background: var(--surface);
  border: 1px solid var(--outline); border-radius: var(--r-s); padding: 6px 9px; margin: 6px 0 12px;
}
</style>
