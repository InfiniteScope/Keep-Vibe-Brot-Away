<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, shallowRef, watch } from "vue";
import { groupPasses, handoff, isWorkflow, when, type Destination, type Decision, type DecisionInput, type Handoff, type Period } from "../lib/handoff";
import Capabilities from "./handoff/Capabilities.vue";
import CheckOverview from "./handoff/CheckOverview.vue";
import Citations from "./handoff/Citations.vue";
import DecisionEditor from "./handoff/DecisionEditor.vue";
import DecisionLog from "./handoff/DecisionLog.vue";
import MoreRows from "./handoff/MoreRows.vue";
import RelationshipReader from "./handoff/RelationshipReader.vue";
import ReviewChecks from "./handoff/ReviewChecks.vue";
import SemanticBrief from "./handoff/SemanticBrief.vue";

const props = defineProps<{ projectKey: string }>();
const data = shallowRef<Handoff>();
const period = ref<Period>("checkpoint");
const labels = { added: "新增", removed: "移除", changed: "变化", resolved: "已解决", review: "待核对" };
const draft = shallowRef<DecisionInput>();
const error = ref(""), feedback = ref("");
const changes = ref<HTMLElement>(), checks = ref<HTMLElement>(), abilities = ref<HTMLElement>();
const review = ref<InstanceType<typeof ReviewChecks>>();
const groups = computed(() => data.value ? groupPasses(data.value) : []);
const relationships = ref<InstanceType<typeof RelationshipReader>>();
const coverage = ref<HTMLDetailsElement>(), decisions = ref<HTMLElement>(), history = ref<HTMLDetailsElement>();
const workflows = computed(() => data.value?.capabilities.filter(cap => isWorkflow(cap) && !cap.facets.conflict) ?? []);
const current = computed(() => data.value?.linked && data.value.reading?.current !== false);
const why = computed(() => data.value?.reading?.rationale);
const example = computed(() => {
  const reading = data.value?.reading;
  if (reading?.target !== "capabilities" || !reading.current) return;
  return workflows.value.find(cap => cap.id === reading.flow && cap.output && (cap.facets.trigger || cap.input));
});
const featured = computed(() => {
  const flows = workflows.value;
  const selected = flows.slice(0, 2);
  const names = selected.map(cap => cap.name).join("、");
  return flows.length > selected.length ? names + "等 " + flows.length + " 项" : names;
});
const whyInSummary = computed(() => {
  const reason = why.value;
  if (reason?.source !== "commit" || data.value?.reading?.net) return false;
  const body = reason.text.replace(/^[^:：]{1,52}[:：]\s*/, "");
  return !!body && data.value?.reading?.recent.includes(body);
});
const expanded = ref(false);
const lead = computed(() => {
  const text = data.value?.purpose ?? "";
  const first = text.match(/^.{12,62}?(?:[。！？]|[.!?](?=\s))/u)?.[0];
  if (data.value?.context?.routes.length && first && text.length - first.length > 18) return first;
  return Array.from(text).length > 100 ? Array.from(text).slice(0, 78).join("") + "…" : text;
});
const longPurpose = computed(() => lead.value !== (data.value?.purpose ?? ""));
const intro = computed(() => {
  const value = data.value?.purpose ?? "";
  return expanded.value ? value : lead.value;
});
const actions: Record<Destination, string> = {
  relationships: "查看项目依据", checks: "查看检查记录", decisions: "查看决策", changes: "查看净变化", capabilities: "核对操作依据", coverage: "查看读取范围",
};
function openTarget(target: Destination | "history") {
  if (target === "relationships") return relationships.value?.open();
  const section = { capabilities: abilities, decisions, checks, changes, coverage, history }[target].value;
  if (section instanceof HTMLDetailsElement) section.open = true;
  void nextTick(() => jump(section));
}
type Request = "read" | "acknowledge" | "record";
const busy = ref<Request>();
const disabled = computed(() => !!busy.value || !data.value?.saved);
const acknowledged = computed(() => data.value && data.value.acknowledgedVersion === data.value.version);
const outstanding = computed(() => data.value?.pending.filter(i => !i.accepted).length ?? 0);

// Do not replace what the user is reading on focus or in the background.
// Acknowledgement always names the displayed version, never the latest HEAD.
let generation = 0;
async function request(task: Request, selected = period.value, entry?: DecisionInput) {
  const key = props.projectKey;
  const shown = data.value;
  if (!key || busy.value || (task !== "read" && (disabled.value || shown?.projectKey !== key))) return;
  const ticket = ++generation;
  error.value = feedback.value = "";
  busy.value = task;
  try {
    let fresh: Handoff;
    if (task === "acknowledge" && shown) fresh = await handoff.acknowledge(key, selected, shown.version);
    else if (task === "record" && shown && entry) fresh = await handoff.record(key, selected, shown.version, entry);
    else fresh = await handoff.read(key, selected);
    if (ticket !== generation) return;
    if (fresh.projectKey !== key || (shown && fresh.version < shown.version)) {
      throw new Error("项目或版本已变化，请刷新后重试。");
    }
    if (shown?.version !== fresh.version) {
      expanded.value = false;
      if (history.value) history.value.open = false;
      if (coverage.value) coverage.value.open = false;
    }
    data.value = fresh;
    period.value = selected;
    if (task === "record") {
      draft.value = undefined;
      feedback.value = "记录已保存在本机。";
    } else if (task === "acknowledge" && shown) {
      feedback.value = fresh.version > shown.version
        ? "已将第 " + shown.version + " 版标为已读。阅读期间有新变化，请继续核对。"
        : "已更新阅读位置，检查结果和未决事项保持不变。";
    }
  } catch (e) {
    if (ticket === generation) error.value = String(e) || "读取项目失败。请检查本机记录。";
  } finally {
    if (ticket === generation) busy.value = undefined;
  }
}

watch(() => props.projectKey, () => {
  generation++;
  data.value = draft.value = busy.value = undefined;
  error.value = feedback.value = "";
  period.value = "checkpoint";
  void request("read");
}, { immediate: true, flush: "sync" });
onUnmounted(() => { generation++; });
defineExpose({
  editing: computed(() => !!draft.value || !!busy.value),
  reading: computed(() => !draft.value && busy.value === "read"),
  refresh: () => draft.value ? Promise.resolve() : request("read"),
});

function edit(kind: DecisionInput["kind"], subject: string | null = null, capabilityId: string | null = null, old?: Decision) {
  if (disabled.value) return;
  feedback.value = error.value = "";
  draft.value = kind === "withdraw" ? {
    kind, subject: null, capabilityId: null, text: "", reason: "", cost: "", supersedes: old?.id ?? null,
  } : {
    kind, subject, capabilityId, text: old?.text ?? "", reason: old?.reason ?? "", cost: old?.cost ?? "",
    supersedes: old?.id ?? null,
  };
}
function jump(target?: HTMLElement) {
  target?.focus({ preventScroll: true });
  target?.scrollIntoView({ block: "start" });
}
</script>

<template>
  <section class="handoff stack" aria-label="项目接手" :aria-busy="!!busy">
    <div v-if="!data" class="blank">
      <p v-if="error" role="alert">{{ error }}</p>
      <p v-else role="status">{{ busy ? "正在整理本地项目记录…" : "选择一个项目查看接手记录。" }}</p>
      <button v-if="error" class="tonal" :disabled="!!busy" @click="request('read')">重新读取</button>
    </div>
    <template v-else>
      <div class="reading-scroll" :key="data.projectKey">
        <div class="reading-body">
          <header>
            <div class="reading-row">
              <h2>{{ data.name || "项目接手" }}</h2>
              <button class="reading-link" :disabled="!!busy" @click="request('read')">{{ busy === "read" ? "刷新中…" : "刷新" }}</button>
            </div>
            <div class="reading-meta reading-options">
              <time v-if="data.updatedAt">{{ when(data.updatedAt) }} 更新</time>
              <span v-if="data.head">Git 提交 <code :title="data.head">{{ data.head.slice(0, 8) }}</code></span>
              <span v-if="data.dirty" class="caution">有未提交改动</span>
              <span v-if="!data.linked">仅本机记录</span>
            </div>
          </header>
          <p v-if="!data.saved" class="warning" role="alert">当前结果仅本次可见。请刷新并确认保存成功后再记录决策或阅读位置。</p>
          <p v-if="!current" class="caution reading-note">以下是上次保存的内容。尚未核对当前仓库。</p>
          <CheckOverview :data="data" :groups="groups" @reveal="review?.reveal($event)" @issue="review?.revealIssue($event)" />
          <section v-if="outstanding" class="next-step urgent">
            <div class="reading-row">
              <h3>先处理</h3>
              <div class="reading-options">
                <button class="reading-link" @click="jump(checks)">{{ outstanding }} 项待确认</button>
                <button v-if="data.changes.length" class="reading-link" @click="jump(changes)">查看 {{ data.changes.length }} 项变化</button>
              </div>
            </div>
            <p>{{ data.next }}</p>
            <span v-if="data.reading && current && !data.passed.length" class="reading-meta">暂无检查通过记录</span>
          </section>
          <SemanticBrief :data="data" :disabled="disabled">
            <p v-if="data.purpose" class="purpose">{{ intro }}<button v-if="longPurpose" :aria-expanded="expanded"
              class="reading-link inline-evidence" @click="expanded = !expanded">{{ expanded ? "收起说明" : "完整说明" }}</button></p>
            <p v-if="current && workflows.length" class="flow-list">
              <span class="reading-meta">操作说明</span>
              <button class="reading-link workflow-index" @click="openTarget('capabilities')">
                {{ featured }}
              </button>
            </p>
            <RelationshipReader ref="relationships" :data="data" :current="!!current" :disabled="disabled" @record="edit('decision')" />
            <template #priority="{ interpreted }">
              <section v-if="!outstanding && (!interpreted || data.reading?.disputed || data.reading?.target === 'decisions')" class="next-step">
                <div class="reading-row">
                  <h3>下一步</h3>
                  <span v-if="data.reading && current && !data.passed.length" class="reading-meta">暂无检查通过记录</span>
                  <div class="reading-options">
                    <button v-if="data.reading && data.reading.target !== 'changes'" class="reading-link" @click="openTarget(data.reading.target)">
                      {{ actions[data.reading.target] }}
                    </button>
                    <button v-if="data.changes.length" class="reading-link" @click="jump(changes)">查看 {{ data.changes.length }} 项变化</button>
                  </div>
                </div>
                <template v-if="example">
                  <p>对照一条「{{ example.name }}」的实际记录</p>
                  <dl class="expected">
                    <dt>{{ example.facets.trigger ? "操作" : "输入" }}</dt><dd>{{ example.facets.trigger || example.input }}</dd>
                    <dt>文档预期</dt><dd>{{ example.output }}</dd>
                  </dl>
                </template>
                <p v-else>{{ data.next }}</p>
              </section>
              <p v-if="!interpreted && data.reading?.net" class="reading-point">
                <b>{{ period === "month" ? "这段时间" : "上次已读后" }}</b>{{ data.reading.net }}
              </p>
              <p v-if="!interpreted && data.reading?.recent" class="reading-point">
                <b>最近工作</b>{{ data.reading.recent }}
                <button v-if="data.history?.groups.length" class="reading-link inline-evidence" @click="openTarget('history')">
                  {{ whyInSummary && why?.source === "commit" ? "理由见 " + why.commit.slice(0, 8) : "查提交" }}
                </button>
              </p>
              <details v-if="why?.source === 'user'" class="reason" :key="why.id" :open="why.text.length + why.reason.length + why.cost.length < 106">
                <summary>你的选择及理由</summary>
                <p v-if="why.text !== data.purpose">{{ why.text }}</p>
                <p><b>理由</b>{{ why.reason }}</p>
                <p v-if="why.cost"><b>代价</b>{{ why.cost }}</p>
                <button class="reading-link" @click="openTarget('decisions')">查看决策记录</button>
              </details>
              <p v-else-if="!interpreted && why?.source === 'commit' && !whyInSummary" class="reading-point">
                <b>提交中提到的理由</b>{{ why.text }}
                <button class="reading-link inline-evidence" @click="openTarget('history')">{{ why.commit.slice(0, 8) }}</button>
              </p>
            </template>
          </SemanticBrief>
          <details v-if="data.history?.groups.length" ref="history" tabindex="-1" class="recent-work">
            <summary>最近工作依据（{{ data.history.count }} 次提交）</summary>
            <p class="reading-note">提交记录可能已被后续更改。实际差异见「净变化」，检查结果另列。</p>
            <MoreRows :key="data.version" :items="data.history.groups" :limit="2" label="工作主题" v-slot="{ item: group }">
              <details :key="group.title + group.commits[0]?.id" class="work-topic">
                <summary><strong>{{ group.title }}</strong><span v-if="group.detail && group.detail !== group.title">{{ group.detail }}</span></summary>
                <article v-for="commit in group.commits" :key="commit.id">
                  <div class="reading-options reading-meta">
                    <code :title="commit.id">{{ commit.id.slice(0, 8) }}</code>
                    <time v-if="commit.at">{{ when(commit.at) }}</time>
                  </div>
                  <p>{{ commit.subject || "本条提交标题不可用" }}</p>
                  <code v-for="file in commit.paths" :key="file" dir="ltr">{{ file }}</code>
                </article>
              </details>
            </MoreRows>
            <p class="reading-meta">{{ data.history.note }}</p>
          </details>
          <p v-else-if="data.history?.note" class="reading-meta">{{ data.history.note }}</p>
          <details ref="coverage" tabindex="-1" class="coverage" v-if="data.coverage.length">
            <summary>本次覆盖范围与缺口（{{ data.coverage.length }}）</summary>
            <ul><li v-for="(note, i) in data.coverage" :key="i">{{ note }}</li></ul>
          </details>
          <div ref="abilities" tabindex="-1">
            <Capabilities :data="data" :disabled="disabled" @merge="edit('merge', null, $event)" />
          </div>
          <section ref="changes" tabindex="-1" class="reading-section">
            <div class="reading-row">
              <h3>净变化</h3>
              <div role="group" aria-label="比较范围" class="period">
                <button :aria-pressed="period === 'checkpoint'" :disabled="!!busy" @click="request('read', 'checkpoint')">上次已读后</button>
                <button :aria-pressed="period === 'month'" :disabled="!!busy" @click="request('read', 'month')">近 30 天</button>
              </div>
            </div>
            <p class="reading-note" :class="{ caution: !data.comparison.complete }">
              {{ data.comparison.label }}<time v-if="data.comparison.since">　{{ when(data.comparison.since) }} 起</time>
            </p>
            <p v-if="!data.changes.length && data.comparison.complete" class="reading-note">这段时间没有可确认的净变化。</p>
            <MoreRows :key="period" :items="data.changes" :limit="4" label="变化" v-slot="{ item }">
              <article :key="item.kind + item.title" class="reading-entry change">
                <h4><span v-if="!item.title.startsWith(labels[item.kind])" :class="{ caution: item.kind === 'review' }">{{ labels[item.kind] }}</span>{{ item.title }}</h4>
                <p>{{ item.detail }}</p>
                <Citations :items="item.evidence" />
              </article>
            </MoreRows>
          </section>
          <div ref="decisions" tabindex="-1">
            <DecisionLog :data="data" :disabled="disabled" @create="edit('decision')"
              @update="edit($event.kind, null, $event.capabilityId, $event)" @withdraw="edit('withdraw', null, null, $event)" />
          </div>
          <div ref="checks" tabindex="-1">
            <ReviewChecks ref="review" :data="data" :groups="groups" :disabled="disabled" @accept="edit('accept', $event)" @link="edit('link', $event)" />
          </div>
        </div>
      </div>

      <footer class="receipt">
        <div class="reading-body">
          <div v-if="error && !draft" class="reading-row" role="alert">
            <span>{{ error }}</span>
            <button class="reading-link" :disabled="!!busy" @click="request('read')">刷新当前版本</button>
          </div>
          <p v-if="feedback" role="status">{{ feedback }}</p>
          <p class="reading-meta">仅更新本机阅读位置，不代表批准，风险仍保留。</p>
          <div class="reading-row">
            <span class="reading-meta" v-if="data.acknowledgedAt">
              本机已读<template v-if="data.acknowledgedVersion !== null">至第 {{ data.acknowledgedVersion }} 版</template>
              <br /><time>{{ when(data.acknowledgedAt) }}</time>
            </span>
            <span class="reading-meta" v-else>还没有已读版本</span>
            <button :class="acknowledged ? 'outlined' : 'primary'" :disabled="disabled || acknowledged" @click="request('acknowledge')">
              {{ busy === "acknowledge" ? "标记中…" : acknowledged ? "第 " + data.version + " 版已读" : "标记第 " + data.version + " 版已读" }}
            </button>
          </div>
        </div>
      </footer>

      <DecisionEditor v-if="draft" :draft="draft" :data="data" :busy="!!busy" :error="error"
        @save="request('record', period, $event)" @refresh="request('read')" @cancel="draft = undefined; error = ''" />
    </template>
  </section>
</template>

<style src="./handoff/reading.css"></style>
