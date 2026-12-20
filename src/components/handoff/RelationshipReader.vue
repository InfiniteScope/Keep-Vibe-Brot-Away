<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from "vue";
import { when, type Handoff } from "../../lib/handoff";
import { availableChoices, branches, sharedTerms, sourceLines, type Topic } from "../../lib/relationships";

const props = defineProps<{ data: Handoff; current: boolean; disabled: boolean }>();
const emit = defineEmits<{ record: [] }>();
const dialog = ref<HTMLDialogElement>();
const scroll = ref<HTMLElement>();
const topic = ref<Topic>("diagram");
const selected = ref(0);
const active = ref<number>();
const routes = computed(() => props.data.context?.routes.filter(r => r.channel === "diagram") ?? []);
const calls = computed(() => props.data.context?.routes.filter(r => r.channel !== "diagram") ?? []);
const choices = computed(() => availableChoices(props.data.decisions, props.data.context?.choices ?? []));
const tabs = computed(() => [
  { key: "diagram", name: "业务流程", count: routes.value.length },
  { key: "choice", name: "设计取舍", count: choices.value.length },
  { key: "code", name: "接口调用", count: calls.value.length },
].filter(t => t.count) as { key: Topic; name: string; count: number }[]);
const route = computed(() => routes.value[selected.value]);
// One short, sourced example gives the index a meaning. Keep unresolved
// evidence and the reader's own decisions ahead of project documentation.
const highlight = computed(() => {
  if (!props.current || !props.data.saved || props.data.pending.some(p => !p.accepted)
    || props.data.reading?.net || props.data.reading?.disputed || props.data.reading?.rationale?.source === "user"
    || props.data.decisions.some(d => d.active && d.stale)) return;
  const sample = choices.value.flatMap((c, index) => {
    const text = [c.decision, c.reason, c.cost].filter(Boolean).join(" ");
    const weight = text.replace(/[\x00-\x7F]/g, "").length + Math.ceil(text.replace(/[^\x00-\x7F]/g, "").length/2);
    if (c.personal || !c.evidence.length || weight > 64) return [];
    const related = routes.value.some(r => r.steps.some(s => sharedTerms(s,c)));
    return [{ c, index, score: Number(related)*4 + Number(!!c.reason) + Number(!!c.cost)*2 }];
  }).sort((a,b) => b.score-a.score);
  return sample[0];
});
const steps = computed(() => {
  const seen = new Set<number>();
  const shown = new Set<number | null>();
  return route.value?.steps.map((label, i) => {
    const matches = choices.value.flatMap((choice, index) => {
      const term = sharedTerms(label, choice);
      if (!term || seen.has(index)) return [];
      seen.add(index);
      return [{ index, term }];
    });
    const source = props.data.context?.notes?.find(n => n.subject === label && n.source.path === route.value.evidence[0]?.path)?.source;
    const note = source && !shown.has(source.line) ? source : undefined;
    if (note) shown.add(note.line);
    return {
      label, note, message: route.value.messages[i], matches,
      inputs: branches(routes.value, route.value, i, -1),
      outputs: branches(routes.value, route.value, i, 1),
    };
  }) ?? [];
});
const exit = () => dialog.value?.close();
onBeforeUnmount(exit);
watch(() => props.data, () => { exit(); selected.value = 0; });

async function show(key: Topic, focus?: number) {
  topic.value = key;
  active.value = focus;
  await nextTick();
  if (!dialog.value?.open) dialog.value?.showModal();
  if (scroll.value) scroll.value.scrollTop = 0;
  if (focus !== undefined) {
    const item = scroll.value?.querySelector<HTMLElement>('[data-index="' + focus + '"]');
    item?.focus({ preventScroll: true });
    item?.scrollIntoView({ block: "nearest" });
  }
}
function sentence(text: string) {
  return /[。！.!?？]$/.test(text) ? text : text + "。";
}
function record() {
  exit();
  emit("record");
}
defineExpose({
  open() {
    selected.value = 0;
    if (routes.value.length) void show("diagram");
    else if (props.data.context?.choices.length) void show("choice", choices.value.findIndex(c => !c.personal));
    else if (calls.value.length) void show("code");
  },
});
function follow(path: number, at: number) {
  selected.value = path;
  void show("diagram", at);
}
</script>

<template>
  <p v-if="highlight" class="choice-example">
    <button class="reading-link" aria-haspopup="dialog" @click="show('choice',highlight.index)">文档取舍</button>
    {{ sentence(highlight.c.decision) }}<template v-if="highlight.c.reason">{{ sentence(highlight.c.reason) }}</template><template v-if="highlight.c.cost"><span>代价</span>{{ sentence(highlight.c.cost) }}</template>
  </p>
  <nav v-if="tabs.length" class="context-index reading-options" aria-label="项目关系">
    <button v-for="tab in tabs" :key="tab.key" class="reading-link" aria-haspopup="dialog" @click="show(tab.key)">
      {{ tab.name }} <span>{{ tab.count }}</span>
    </button>
  </nav>
  <dialog v-if="tabs.length" ref="dialog" aria-label="项目关系与设计依据" class="relationship-reader">
    <header class="reader-bar">
      <div role="group" aria-label="阅读内容">
        <button v-for="tab in tabs" :key="tab.key" :aria-pressed="topic === tab.key" @click="show(tab.key)">
          {{ tab.name }}
        </button>
      </div>
      <button class="reading-link" autofocus @click="exit">关闭</button>
    </header>
    <p v-if="!current" class="reader-warning caution">上次保存的内容，尚未核对当前仓库。</p>
    <div ref="scroll" class="reader-scroll" tabindex="0">
      <template v-if="topic === 'diagram' && route">
        <label v-if="routes.length > 1" class="route-switch">
          <span>查看路径</span>
          <select v-model.number="selected" @change="active = undefined">
            <option v-for="(path, i) in routes" :key="i" :value="i">
              {{ i + 1 }}. {{ path.steps[0] }} → {{ path.steps[path.steps.length - 1] }}
            </option>
          </select>
        </label>
        <p class="reading-note">{{ route.title }} · 文档所述，实际执行需另行核对。</p>
        <ol class="route">
          <li v-for="(step, index) in steps" :key="index" :data-index="index" tabindex="-1">
            <p class="node" :class="{ selected: index === active }">{{ step.label }}</p>
            <p v-if="step.note" class="explanation">{{ step.note.label }} <span class="reading-meta" :title="step.note.path">第 {{ step.note.line }} 行</span></p>
            <div v-if="step.inputs.length" class="branches">
              <span class="reading-meta">其他来源</span>
              <button v-for="other in step.inputs" :key="other.index" class="reading-link" @click="follow(other.index, other.at)">
                {{ other.name }}<template v-if="other.message">（{{ other.message }}）</template>
              </button>
            </div>
            <div v-if="step.outputs.length" class="branches">
              <span class="reading-meta">其他去向</span>
              <button v-for="other in step.outputs" :key="other.index" class="reading-link" @click="follow(other.index, other.at)">
                <template v-if="other.message">{{ other.message }} → </template>{{ other.name }}
              </button>
            </div>
            <button v-for="match in step.matches" :key="match.index" class="reading-link cross-link" @click="show('choice', match.index)">
              取舍中也提到 {{ match.term }}
            </button>
            <p v-if="step.message" class="message">{{ step.message }}</p>
          </li>
        </ol>
        <p class="origin"><span>文档依据</span><code dir="ltr">{{ route.evidence[0]?.path }}:{{ sourceLines(route.evidence) }}</code></p>
      </template>

      <template v-else-if="topic === 'choice'">
        <p class="reading-note">个人记录与项目文档分开标注。已采纳的方案仍需核对实现。</p>
        <button v-if="current" class="reading-link" :disabled="disabled" @click="record">记录我的判断</button>
        <article v-for="(item, index) in choices" :key="index" class="tradeoff" :data-index="index" tabindex="-1">
          <div class="reading-meta">
            <span v-if="item.personal">我的{{ item.personal.kind === "constraint" ? "约束" : "决策" }} · {{ when(item.personal.at) }}</span>
            <span v-else>{{ item.accepted ? "已采纳的设计记录" : "项目文档" }}</span>
          </div>
          <h3>{{ item.decision }}</h3>
          <dl>
            <dt>{{ item.evidence.some(e => e.label === "背景") ? "背景" : "理由" }}</dt>
            <dd v-if="item.reason">{{ item.reason }}</dd><dd v-else class="reading-note">{{ item.personal ? "尚未填写" : "没有读到明确说明" }}</dd>
            <template v-if="item.alternative"><dt>备选</dt><dd>{{ item.alternative }}</dd></template>
            <dt>代价</dt>
            <dd v-if="item.cost">{{ item.cost }}</dd><dd v-else class="reading-note">{{ item.personal ? "尚未填写" : "没有读到明确说明" }}</dd>
          </dl>
          <p v-if="item.evidence.length" class="origin"><code dir="ltr">{{ item.evidence[0].path }}:{{ sourceLines(item.evidence) }}</code></p>
          <template v-for="(step, i) in steps" :key="i">
            <button v-if="step.matches.some(m => m.index === index)" class="reading-link cross-link" @click="show('diagram', i)">
              回看流程中的 {{ step.label }}
            </button>
          </template>
        </article>
      </template>

      <template v-else-if="topic === 'code'">
        <p class="reading-note">按命令名或请求方法与路径匹配。代码里找到了两端，尚不能确认运行时是否送达。</p>
        <article v-for="(call, i) in calls" :key="i" class="call">
          <div class="reading-meta">{{ call.channel === 'ipc' ? '桌面命令' : 'HTTP 请求' }}</div>
          <h3><code dir="ltr">{{ call.title }}</code></h3>
          <dl>
            <template v-for="(step, j) in call.steps" :key="j">
              <dt>{{ j ? "处理" : "发起" }}</dt>
              <dd><code dir="ltr">{{ step }}:{{ call.evidence[j]?.line }}</code></dd>
            </template>
          </dl>
          <template v-for="note in data.context?.notes?.filter(n => n.subject === call.title)" :key="note.subject">
            <p class="explanation">{{ note.source.label }}</p>
            <p class="origin"><code dir="ltr">{{ note.source.path }}:{{ note.source.line }}</code></p>
          </template>
          <p v-for="registration in call.evidence.slice(2)" :key="registration.path" class="origin">
            <span>{{ registration.label }}</span><code dir="ltr">{{ registration.path }}:{{ registration.line }}</code>
          </p>
        </article>
      </template>
    </div>
  </dialog>
</template>

<style scoped src="./relationships.css"></style>
