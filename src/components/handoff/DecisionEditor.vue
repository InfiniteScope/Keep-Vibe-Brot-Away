<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, reactive, ref, watch } from "vue";
import { currentPass, kinds, when, type DecisionInput, type Handoff } from "../../lib/handoff";
import Citations from "./Citations.vue";

const props = defineProps<{ draft: DecisionInput; data: Handoff; busy: boolean; error: string }>();
const emit = defineEmits<{ save: [entry: DecisionInput]; cancel: []; refresh: [] }>();
const dialog = ref<HTMLDialogElement>(), notice = ref<HTMLElement>(), updated = ref<HTMLElement>();
const original = props.data.version;
// A retry can reuse the same reminder id with different outstanding checks.
const reviewedVersion = ref(original);
const form = reactive({ ...props.draft });
const writing = computed(() => ["goal", "constraint", "decision"].includes(form.kind));
const needsReason = computed(() => form.kind !== "goal" && form.kind !== "constraint");
const title = computed(() => {
  if (form.kind === "withdraw") return "撤回记录";
  if (form.kind === "accept") return "接受当前风险";
  if (form.kind === "link") return "关联能力";
  if (form.kind === "merge") return "合并线索";
  return (form.supersedes ? "更新" : "记录") + kinds[form.kind];
});
const action = computed(() => writing.value ? "保存" + kinds[form.kind] : "确认" + kinds[form.kind]);
const issue = computed(() => props.data.pending.find(row => row.id === form.subject));
const prior = computed(() => props.data.decisions.find(row => row.id === form.supersedes));
const result = computed(() => props.data.passed.find(row => row.id === form.subject));
const retained = computed(() => props.data.capabilities.find(row => row.id === form.capabilityId));

// Bind the draft to the same targets after a conflict. Never silently switch
// to another check or capability when the refreshed list is reordered.
const invalid = computed(() => {
  const { capabilities, decisions, saved } = props.data;
  if (!saved) return "当前版本未保存。刷新后再试。";
  if (form.supersedes && !decisions.some(row => row.active && row.id === form.supersedes)) {
    return "原记录已经更新，请关闭草稿并查看最新内容。";
  }
  if (form.kind === "accept" && (!issue.value || issue.value.accepted)) return "这项风险已处理。";
  if (form.kind === "link" && !props.data.linked) return "请先连接此项目，再关联检查。";
  if (form.kind === "link" && (!result.value || !currentPass(props.data, result.value))) return "原检查已过期，请重新核对。";
  if (form.capabilityId && !retained.value) return "原能力已不在清单中，请核对适用范围。";
  if (form.kind === "merge" && form.subject && !capabilities.some(c => c.id === form.subject)) return "原线索已不在清单中。";
  return "";
});
const ready = computed(() =>
  !props.busy && !invalid.value &&
  (form.kind !== "accept" || reviewedVersion.value === props.data.version) &&
  (!writing.value || form.text.trim()) &&
  (!needsReason.value || form.reason.trim()) &&
  (form.kind !== "link" || form.capabilityId) &&
  (form.kind !== "merge" || (form.subject && form.subject !== form.capabilityId)),
);

function submit() {
  if (!ready.value) return;
  emit("save", { ...form, text: form.text.trim(), reason: form.reason.trim(), cost: form.cost.trim() });
}
onMounted(() => dialog.value?.showModal());
onBeforeUnmount(() => dialog.value?.close());
watch(() => props.error, message => { if (message) notice.value?.focus(); }, { flush: "post" });
watch(() => props.data.version, () => updated.value?.focus(), { flush: "post" });
</script>

<template>
  <dialog ref="dialog" aria-labelledby="entry-title" @cancel.prevent="!busy && emit('cancel')">
    <form @submit.prevent="submit" autocomplete="off">
      <h2 id="entry-title">{{ title }}</h2>
      <div class="editor-body">
        <p class="context">{{ data.name }}　第 {{ data.version }} 版，仅保存在本机。</p>
        <fieldset :disabled="busy">
          <p v-if="data.version !== original" ref="updated" role="status" tabindex="-1">已刷新，仍保留原草稿。请核对新版本后再保存。</p>
          <template v-if="writing">
            <label v-if="!form.supersedes">类型
              <select v-model="form.kind">
                <option value="decision">决策</option><option value="goal">目标</option><option value="constraint">约束</option>
              </select>
            </label>
            <p v-else>保存后，新记录将替代原记录。旧内容仍可在历史中查看。</p>
            <label>内容
              <textarea v-model="form.text" required rows="3" maxlength="300"
                :placeholder="form.kind === 'goal' ? '要实现什么？' : form.kind === 'constraint' ? '必须满足什么条件？' : '决定怎么做？'" />
            </label>
          </template>
          <template v-else-if="form.kind === 'withdraw'">
            <h3>{{ prior?.text }}</h3>
            <p>原记录和撤回理由会留在本机历史中。撤回后，之前被替代的记录仍保留在历史中。</p>
            <p v-if="prior?.kind === 'accept'">如果风险仍存在，接手页会重新提醒。检查结果保持原样。</p>
            <p v-else-if="prior?.kind === 'merge'">当前仍能找到的两条线索将分开展示。</p>
            <p v-else-if="prior?.kind === 'link'">解除这条关联，保留原始检查结果。</p>
          </template>
          <template v-else-if="form.kind === 'accept'">
            <h3>{{ issue?.title }}</h3>
            <p>{{ issue?.detail }}</p>
            <p>接受风险只记录这次判断，检查结果保持原样。</p>
            <div v-if="issue && !issue.accepted && original !== data.version" :key="data.version">
              <p>{{ issue.next }}</p>
              <Citations :items="issue.evidence" />
              <label class="recheck">
                <input v-model="reviewedVersion" type="checkbox" :true-value="data.version" :false-value="original" />
                我已核对第 {{ data.version }} 版的风险依据
              </label>
            </div>
          </template>
          <template v-else-if="form.kind === 'link'">
            <h3>{{ result?.label }}</h3>
            <p v-if="result">{{ when(result.at) }}　{{ result.detail }}</p>
            <p>仅说明本次检查的范围。该能力在同一会话、目录和参数下的旧关联会转入历史。</p>
          </template>
          <template v-else>
            <p>将另一条线索归入「{{ retained?.name }}」，保留该能力的名称。</p>
            <label>要合并的线索
              <select v-model="form.subject" required>
                <option :value="null" disabled>选择另一条线索</option>
                <option v-for="cap in data.capabilities.filter(c => c.id !== form.capabilityId)" :key="cap.id" :value="cap.id">
                  {{ cap.name }}
                </option>
              </select>
            </label>
          </template>
          <label v-if="(writing && (data.capabilities.length || form.capabilityId)) || form.kind === 'link'">适用能力
            <select v-model="form.capabilityId" :required="form.kind === 'link'">
              <option :value="null" :disabled="form.kind === 'link'">{{ form.kind === "link" ? "选择能力" : "整个项目" }}</option>
              <option v-for="cap in data.capabilities" :key="cap.id" :value="cap.id">{{ cap.name }}</option>
            </select>
          </label>
          <label>理由
            <textarea v-model="form.reason" rows="2" maxlength="300" :required="needsReason"
              :placeholder="!needsReason ? '可选' : form.kind === 'link' ? '这次通过证明了什么？' : '为什么这样判断？'" />
          </label>
          <label v-if="writing">代价
            <textarea v-model="form.cost" rows="2" maxlength="200" placeholder="可选，记录需要放弃或承担的部分" />
          </label>
          <div v-if="error || invalid" ref="notice" role="alert" tabindex="-1">
            <p>{{ error || invalid }}</p>
            <p>草稿已保留。</p>
            <button class="reading-link" type="button" @click="emit('refresh')">刷新当前版本</button>
          </div>
        </fieldset>
      </div>
      <footer>
        <button type="button" class="text" :disabled="busy" @click="emit('cancel')">取消</button>
        <button class="primary" type="submit" :disabled="!ready">{{ busy ? "处理中…" : action }}</button>
      </footer>
    </form>
  </dialog>
</template>

<style scoped>
dialog {
  margin: auto; width: min(410px, 100% - 24px); max-width: none; border: 1px solid var(--divider);
  color: var(--ink); background: var(--surface); border-radius: var(--r-l); box-shadow: var(--shadow-3);
  max-height: none; overflow: hidden; overflow-wrap: anywhere; user-select: text;
}
dialog::backdrop { background: rgb(16 12 20 / 40%); }
form { display: flex; flex-direction: column; max-height: calc(100dvh - 28px); }
.editor-body { min-height: 0; overflow: auto; padding: 0 16px 14px; }
fieldset { min-width: 0; border: 0; }
h2 { font-size: 18px; padding: 12px 16px 4px; }
h3 { font-size: 15px; margin-top: 12px; }
p { font-size: 13px; margin-top: 5px; }
.context { color: var(--muted); }
label { display: block; font-weight: 600; margin-top: 11px; font-size: 13px; }
.recheck { display: flex; align-items: center; gap: 6px; }
.recheck input { flex: none; accent-color: var(--primary); }
select, textarea {
  display: block; width: 100%; border-radius: var(--r-s); border: 1px solid var(--outline); margin-top: 3px;
  font: 14px/1.5 var(--font); color: inherit; background: var(--surface); padding: 7px 8px;
}
select { text-overflow: ellipsis; min-height: 36px; }
textarea { resize: vertical; min-height: 48px; }
[role=alert] { color: var(--error); margin-top: 8px; }
footer {
  display: flex; flex-shrink: 0; justify-content: flex-end; align-items: center; gap: 8px;
  padding: 10px 14px; border-top: 1px solid var(--divider);
}
</style>
