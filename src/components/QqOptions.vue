<script setup lang="ts">
import { computed, reactive, ref, watch } from "vue";
import type { Action, QqOptions } from "../lib/briefing";

const props = defineProps<{ options: QqOptions; revision: string; timezone: string; disabled: boolean; excerptsStale: boolean }>();
const emit = defineEmits<{ apply: [value: Action] }>();
const modes = {
  off: ["关闭", "只回复私聊，不主动发消息。"],
  quiet: ["安静", "每天一份简报。有新内容才发。"],
  standard: ["标准", "重要变化单独提醒，其他进展合成日报。"],
  live: ["实时", "重要变化单独提醒，每轮工作安静 15 分钟后发送进展。"],
} as const;
const hours = Array.from({ length: 24 }, (_, h) => String(h).padStart(2, "0") + ":00");
const draft = reactive({ ...props.options });
const changed = ref(false);
const fields = Object.keys(props.options) as (keyof QqOptions)[];
const dirty = computed(() => fields.some(k => draft[k] !== props.options[k]));
const canAttach = computed(() => draft.dialogue && draft.source && draft.model);
const digest = computed(() => draft.mode === "quiet" || draft.mode === "standard");
const quietDigest = computed(() => {
  const { quietStart: start, quietEnd: end, dailyHour: hour } = draft;
  return digest.value && (start < end ? hour >= start && hour < end : start > end && (hour >= start || hour < end));
});
const hoursFields = computed(() => [
  ...(digest.value ? [{ key: "dailyHour", label: "日报时间" } as const] : []),
  { key: "quietStart", label: "免打扰开始" },
  { key: "quietEnd", label: "免打扰结束" },
] as const);

// Polls refresh connection times every 1.2s. Only a change of binding or
// persisted options invalidates the user's draft and its original revision.
watch([() => props.revision, () => props.excerptsStale], () => {
  changed.value = dirty.value;
  Object.assign(draft, props.options);
});
watch(() => draft.dialogue, enabled => {
  if (!enabled) draft.source = draft.model = false;
}, { flush: "sync" });
watch(canAttach, enabled => { if (!enabled) draft.excerpts = false; }, { flush: "sync" });
function save() {
  if (props.disabled || !dirty.value) return;
  changed.value = false;
  emit("apply", { kind: "qqOptions", revision: props.revision, options: { ...draft } });
}
defineExpose({ editing: dirty });
</script>

<template>
  <form aria-label="QQ 推送与追问" @submit.prevent="save">
    <p v-if="excerptsStale" role="alert" class="sensitive">模型配置已改变，已停发代码和设计片段。请核对服务商与地址，如需重新授权，请勾选「附上相关代码与设计片段」并保存。</p>
    <p v-else-if="changed" role="status">绑定或设置已更改，已重新载入。请核对收件人后再修改。</p>
    <fieldset :disabled="disabled">
      <legend>主动推送</legend>
      <div class="modes">
        <label v-for="([title], value) in modes" :key="value">
          <input type="radio" v-model="draft.mode" name="qqMode" :value="value" aria-describedby="qq-policy" />
          <span>{{ title }}</span>
        </label>
      </div>
      <p id="qq-policy">{{ modes[draft.mode][1] }}</p>
      <template v-if="draft.mode !== 'off'">
        <div class="times">
          <label v-for="field in hoursFields" :key="field.key">
            {{ field.label }}
            <select v-model="draft[field.key]">
              <option v-for="(hour, h) in hours" :key="h" :value="h">{{ hour }}</option>
            </select>
          </label>
        </div>
        <p>{{ timezone || "系统时区" }} · {{ draft.quietStart === draft.quietEnd ? "全天可推送" : draft.quietStart > draft.quietEnd ? "免打扰跨至次日" : "免打扰时段内不推送" }}。起止相同可取消免打扰。</p>
        <p v-if="quietDigest" class="later" role="status">日报在免打扰时段内，将顺延至 {{ hours[draft.quietEnd] }}。</p>
        <p>仅通知已绑定好友。QQ 和机器人客户端可能保留项目别名及简报。</p>
      </template>
    </fieldset>
    <fieldset :disabled="disabled" class="questions">
      <label>
        <input type="checkbox" v-model="draft.dialogue" />
        <strong>连续追问</strong>
      </label>
      <p>查看详情后，直接问「有什么影响」「怎么验证」「现在呢」。</p>
      <div v-if="draft.dialogue" class="permissions">
        <p>自由提问可发「追问 你的问题」。<template v-if="draft.mode !== 'off'">换话题时带上推送短号，例如「问 A731 以前怎么做的」。</template></p>
        <p>发「结束追问」清除话题。10 分钟不追问会自动过期。</p>
        <label><input type="checkbox" v-model="draft.source" />核对本机源码、提交历史和设计记录</label>
        <p>连接同一 Codex 本地仓库后，可问「以前怎么做的」「设计取舍」。有关注项时，还会在本机核对后续代码变化。QQ 只收摘要。</p>
        <label><input type="checkbox" v-model="draft.model" />允许使用已配置的模型解读</label>
        <p>深入追问时，当前模型服务商可收到问题、最近 3 轮问答和脱敏简报。{{ draft.source ? "默认只附本机分析摘要。" : "" }}可能产生费用，请勿发送密钥。</p>
        <template v-if="canAttach">
          <label><input type="checkbox" v-model="draft.excerpts" aria-describedby="qq-excerpts" />附上相关代码与设计片段</label>
          <p id="qq-excerpts" class="sensitive">深入追问时，将匹配的新旧代码片段、提交标题和设计取舍额外发给已配置的模型，QQ 只收解释。可能含内部信息，敏感仓库请保持关闭。更换服务商或地址后须重新授权。</p>
        </template>
      </div>
    </fieldset>
    <div class="buttons">
      <button class="primary" :disabled="disabled || !dirty">保存 QQ 设置</button>
      <button v-if="dirty" class="text" type="button" :disabled="disabled" @click="Object.assign(draft, options)">放弃修改</button>
    </div>
  </form>
</template>

<style scoped>
form { margin: 14px 0; padding: 14px 0; border-block: 1px solid var(--divider); }
fieldset { border: 0; min-width: 0; }
legend, strong { font-size: 14px; font-weight: 600; }
p, .times { font-size: 13px; color: var(--muted); margin-top: 6px; text-wrap: pretty; }
.later, .sensitive { color: var(--tertiary); }
.modes, .times { display: grid; grid-auto-flow: column; grid-auto-columns: minmax(0, 1fr); gap: 6px; }
.modes { margin-top: 8px; }
.modes label { position: relative; }
.modes input { position: absolute; inset: 0; width: 100%; opacity: 0; cursor: pointer; }
.modes span { display: block; text-align: center; line-height: 32px; border: 1px solid var(--divider); border-radius: var(--r-s); }
.modes input:checked + span { background: var(--ink); color: var(--surface); font-weight: 600; }
.modes input:focus-visible + span { outline: 2px solid var(--secondary); outline-offset: 2px; }
select { display: block; width: 100%; margin-top: 4px; height: 34px; font: inherit; font-variant-numeric: tabular-nums;
  border-radius: var(--r-s); border: 1px solid var(--outline); background: var(--surface); color: var(--ink); padding: 0 6px; }
.questions { margin-top: 14px; }
.questions label, .buttons { display: flex; align-items: center; gap: 8px; }
.questions label { cursor: pointer; min-height: 28px; }
.questions input { flex: none; accent-color: var(--primary); width: 16px; height: 16px; }
.permissions { padding-left: 12px; margin: 8px 0 0 6px; border-left: 2px solid var(--divider); }
.permissions label { font-size: 13px; font-weight: 600; margin-top: 8px; }
.questions p { margin-top: 2px; }
.buttons { flex-wrap: wrap; margin-top: 12px; }
</style>
