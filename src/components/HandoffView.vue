<script setup lang="ts">
import { computed, onUnmounted, ref, shallowRef, watch } from "vue";
import { handoff, isWorkflow, when, type Decision, type DecisionInput, type Handoff, type Period } from "../lib/handoff";
import Capabilities from "./handoff/Capabilities.vue";
import Citations from "./handoff/Citations.vue";
import DecisionEditor from "./handoff/DecisionEditor.vue";
import DecisionLog from "./handoff/DecisionLog.vue";
import MoreRows from "./handoff/MoreRows.vue";
import ReviewChecks from "./handoff/ReviewChecks.vue";
import SemanticBrief from "./handoff/SemanticBrief.vue";

const props = defineProps<{ projectKey: string }>();
const data = shallowRef<Handoff>();
const period = ref<Period>("checkpoint");
const labels = { added: "新增", removed: "移除", changed: "变化", resolved: "已解决", review: "待核对" };
const draft = shallowRef<DecisionInput>();
const error = ref(""), feedback = ref("");
const changes = ref<HTMLElement>(), checks = ref<HTMLElement>(), abilities = ref<HTMLElement>();
const workflows = computed(() => data.value?.capabilities.filter(isWorkflow) ?? []);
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
    data.value = fresh;
    period.value = selected;
    if (task === "record") {
      draft.value = undefined;
      feedback.value = "记录已保存在本机。";
    } else if (task === "acknowledge" && shown) {
      feedback.value = fresh.version > shown.version
        ? "已确认第 " + shown.version + " 版。阅读期间有新变化，请继续核对。"
        : "已更新阅读位置，未决事项继续保留。";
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
              <code v-if="data.head" :title="data.head">{{ data.head.slice(0, 8) }}</code>
              <span v-if="data.dirty" class="caution">有未提交改动</span>
              <span v-if="!data.linked">仅本机记录</span>
            </div>
            <p v-if="data.purpose" class="purpose">{{ data.purpose }}</p>
            <button v-if="workflows.length" class="reading-link workflow-index" @click="jump(abilities)">
              {{ workflows.slice(0, 3).map(cap => cap.name).join(" · ") }}{{ workflows.length > 3 ? " 等" : "" }} ›
            </button>
          </header>
          <section v-if="data.history?.groups.length" class="recent-work" aria-label="最近工作">
            <div class="reading-row">
              <h3>最近工作</h3>
              <span class="reading-meta">{{ data.history.count }} 次提交 · 验证结果另列</span>
            </div>
            <MoreRows :items="data.history.groups" :limit="2" label="工作主题" v-slot="{ item: group }">
              <details :key="group.title + group.commits[0]?.id" class="work-topic">
                <summary><strong>{{ group.title }}</strong><span v-if="group.detail && group.detail !== group.title">{{ group.detail }}</span></summary>
                <article v-for="commit in group.commits" :key="commit.id">
                  <div class="reading-options reading-meta">
                    <code :title="commit.id">{{ commit.id.slice(0, 8) }}</code>
                    <time v-if="commit.at">{{ when(commit.at) }}</time>
                  </div>
                  <p>{{ commit.subject }}</p>
                  <code v-for="file in commit.paths" :key="file" dir="ltr">{{ file }}</code>
                </article>
              </details>
            </MoreRows>
            <p class="reading-meta">提交可能被后续修改或撤回，当前差异请看「净变化」。</p>
          </section>
          <p v-if="data.history?.note" class="reading-meta">{{ data.history.note }}</p>
          <section class="next-step">
            <h3>下一步</h3>
            <p>{{ data.next || "核对能力范围，再确认本次阅读位置。" }}</p>
            <div class="reading-options">
              <button v-if="data.changes.length" class="reading-link" @click="jump(changes)">查看 {{ data.changes.length }} 项变化</button>
              <button v-if="outstanding" class="reading-link" @click="jump(checks)">{{ outstanding }} 项待确认</button>
            </div>
          </section>
          <p v-if="!data.saved" class="warning" role="alert">当前结果仅本次可见。请刷新并确认保存成功后再记录决策或阅读位置。</p>
          <details class="coverage" v-if="data.coverage.length">
            <summary>本次覆盖范围与缺口（{{ data.coverage.length }}）</summary>
            <ul><li v-for="(note, i) in data.coverage" :key="i">{{ note }}</li></ul>
          </details>

          <SemanticBrief :key="data.projectKey + ':' + data.version" :data="data" />
          <div ref="abilities" tabindex="-1">
            <Capabilities :data="data" :disabled="disabled" @merge="edit('merge', null, $event)" />
          </div>
          <section ref="changes" tabindex="-1" class="reading-section">
            <div class="reading-row">
              <h3>净变化</h3>
              <div role="group" aria-label="比较范围" class="period">
                <button :aria-pressed="period === 'checkpoint'" :disabled="!!busy" @click="request('read', 'checkpoint')">上次确认后</button>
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
          <DecisionLog :data="data" :disabled="disabled" @create="edit('decision')"
            @update="edit($event.kind, null, $event.capabilityId, $event)" @withdraw="edit('withdraw', null, null, $event)" />
          <div ref="checks" tabindex="-1">
            <ReviewChecks :data="data" :disabled="disabled" @accept="edit('accept', $event)" @link="edit('link', $event)" />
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
          <div class="reading-row">
            <span class="reading-meta" v-if="data.acknowledgedAt">
              上次确认<template v-if="data.acknowledgedVersion !== null">第 {{ data.acknowledgedVersion }} 版</template>
              <br /><time>{{ when(data.acknowledgedAt) }}</time>
            </span>
            <span class="reading-meta" v-else>尚未确认阅读位置</span>
            <button :class="acknowledged ? 'outlined' : 'primary'" :disabled="disabled || acknowledged" @click="request('acknowledge')">
              {{ busy === "acknowledge" ? "确认中…" : acknowledged ? "第 " + data.version + " 版已确认" : "已了解第 " + data.version + " 版" }}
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
