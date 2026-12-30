<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { briefing, type Action, type Briefing, type Preview } from "../lib/briefing";
import { useTimer, useWindow } from "../lib/ui";
import QqOptions from "./QqOptions.vue";
import QqWatches from "./QqWatches.vue";

const props = defineProps<{ project: Briefing; autoConnect: boolean; disabled: boolean }>();
const emit = defineEmits<{ apply: [value: Action, finish?: (error?: string) => void]; manage: [] }>();
// Parent keys this component by project. A late reply belongs to the old instance.
const key = props.project.key;
const qq = computed(() => props.project.qq);
const state = computed(() => qq.value?.state);
const code = ref(""), bot = ref(""), preview = ref<Preview>(), error = ref(""), loading = ref(false);
const port = ref(3001), token = ref("");
const hidden = ref(!document.hasFocus()), unlink = ref(false), sample = ref(""), detail = ref(""), reading = ref(false);
const question = ref(""), options = ref<InstanceType<typeof QqOptions>>();
const editing = computed(() => !!options.value?.editing);
const watches = ref<InstanceType<typeof QqWatches>>();
const editingWatch = computed(() => !!watches.value?.editing);
const pollTimer = useTimer(), expiry = useTimer();
const expired = ref(false), remaining = ref(0);
const countdown = computed(() => Math.floor(remaining.value / 60) + ":" + String(remaining.value % 60).padStart(2, "0"));
let deadline = 0, usedToken = false;
let ticket = "", version = 0;
const stamp = (at?: string | null) => at ? new Date(at).toLocaleString("zh-CN", {
  month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false,
  timeZone: props.project.preferences.timezone || undefined,
}) : "尚无记录";

function cancel() {
  version++;
  pollTimer();
  expiry();
  if (ticket) void briefing.qqCancel(key, ticket).catch(() => {});
  ticket = "";
  loading.value = false;
  preview.value = undefined;
  code.value = "";
  error.value = "";
  expired.value = false;
}

function expirePairing() {
  cancel();
  expired.value = true;
  error.value = usedToken ? "配对码已过期，请重新填写访问令牌后获取新码。" : "配对码已过期，请获取新码。";
}

function updateCountdown() {
  if (!code.value) return;
  remaining.value = Math.max(0, Math.ceil((deadline - Date.now()) / 1000));
  if (!remaining.value) expirePairing();
}

// A second explicit launch can renew an expired code. Leave an in-flight
// pairing, a pending confirmation or a manually entered credential untouched.
function reopen() {
  updateCountdown();
  if (expired.value && !props.disabled && !qq.value && !usedToken && !token.value) void start();
}
defineExpose({ reopen, editing, editingWatch });

async function start() {
  cancel();
  const request = version;
  loading.value = true;
  try {
    usedToken = !!token.value;
    const connecting = briefing.qqStart(key, port.value, token.value);
    token.value = "";
    const result = await connecting;
    if (request !== version) {
      void briefing.qqCancel(key, result.ticket).catch(() => {});
      return;
    }
    ticket = result.ticket;
    bot.value = result.bot;
    code.value = result.code;
    loading.value = false;
    deadline = Date.now() + result.ttlSeconds * 1000;
    updateCountdown();
    async function check() {
      if (request !== version) return;
      updateCountdown();
      if (!code.value) return;
      try {
        const output = await briefing.qqPoll(key, result.ticket);
        if (request !== version) return;
        if (output?.qq) {
          ticket = "";
          code.value = "";
          preview.value = output;
          expiry(() => { cancel(); error.value = "确认已过期，请重新配对。"; }, 300000);
          return;
        }
      } catch (e) {
        if (request !== version) return;
        if (Date.now() >= deadline - 1000) return expirePairing();
        cancel();
        error.value = String(e);
        return;
      }
      pollTimer(check, 1000);
    }
    expiry(expirePairing, result.ttlSeconds * 1000);
    pollTimer(check, 1000);
  } catch (e) {
    if (request === version) { cancel(); error.value = String(e); }
  }
}

function confirm() {
  if (!preview.value) return;
  const token = preview.value.token;
  cancel();
  emit("apply", { kind: "confirm", token });
}

async function query(text: string) {
  if (reading.value) return;
  const revision = qq.value?.revision;
  reading.value = true;
  try {
    const response = await briefing.query(key, text);
    if (revision !== qq.value?.revision) return;
    sample.value = response ?? (qq.value?.options?.dialogue ? "请发简报指令，或在查看详情后问「怎么验证」。" : "请输入列表中的指令。");
    detail.value = "";
    question.value = "";
  } catch (e) { if (revision === qq.value?.revision) sample.value = String(e); }
  finally { reading.value = false; }
}

watch(() => qq.value?.revision, () => {
  unlink.value = false;
  sample.value = detail.value = question.value = "";
});
onMounted(() => { if (props.autoConnect && !qq.value && !props.disabled) void start(); });
useWindow("blur", () => { hidden.value = true; });
useWindow("focus", () => { updateCountdown(); hidden.value = false; });
onUnmounted(() => {
  cancel();
  if (sample.value || reading.value) void briefing.query(key, null).catch(() => {});
});
</script>

<template>
  <section class="qq" aria-label="QQ 机器人设置">
    <header>
      <h2>QQ 私聊</h2>
      <span role="status" :class="{ online: state?.online }">{{ state?.online ? "在线" : state?.error ? "未连接" :
        qq || loading ? "正在连接" : preview ? "等待确认" : code ? "等待私信" : "未绑定" }}</span>
    </header>
    <p v-if="error" class="warning" role="alert">{{ error }}</p>
    <template v-if="qq && state">
      <p>{{ qq.destination }}</p>
      <p v-if="state.error" role="alert" class="warning">{{ state.error }}</p>
      <p class="guide">私信「最近简报」查看「<strong>{{ project.preferences.alias }}</strong>」，再发「详情 1」。</p>
      <QqOptions v-if="qq.options && qq.revision && !unlink" ref="options" :options="qq.options" :revision="qq.revision"
        :excerpts-stale="qq.excerptsStale" :timezone="project.preferences.timezone" :disabled="disabled" @apply="emit('apply', $event)" />
      <QqWatches v-if="qq.watchRevision && !unlink" ref="watches" :key="qq.destination" :revision="qq.watchRevision"
        :watches="qq.watches" :stamp="stamp" :disabled="disabled" :dialogue="qq.options.dialogue" :push="qq.options.mode !== 'off'"
        @apply="(action, finish) => emit('apply', action, finish)" />
      <dl>
        <div><dt>上次收到指令</dt><dd>{{ stamp(state.receivedAt) }}</dd></div>
        <div><dt>NapCat 确认发送</dt><dd>{{ stamp(state.repliedAt) }}</dd></div>
        <div v-if="qq.options?.mode && qq.options.mode !== 'off'"><dt>NapCat 确认推送</dt><dd>{{ stamp(state.pushedAt) }}</dd></div>
      </dl>
      <p>请保持 NapCat 和 KVBA 运行。回执只代表 NapCat 接受了请求。</p>
      <div class="actions" v-if="!unlink">
        <button v-if="state.error" class="tonal" :disabled="disabled" @click="emit('apply', {kind:'retryQq'})">重新连接</button>
        <button class="warning" :disabled="disabled || editing || editingWatch" @click="unlink=true">解绑机器人</button>
      </div>
      <template v-else>
        <p>解绑会清除本机授权和关注列表，停止推送和回复。QQ 中的历史消息仍会保留。</p>
        <div class="actions">
          <button class="primary" :disabled="disabled" @click="unlink=false; emit('apply', {kind:'disableQq'})">确认解绑</button>
          <button @click="unlink=false">取消</button>
        </div>
      </template>
    </template>
    <template v-else-if="preview?.qq">
      <p>{{ preview.qq.path }}</p>
      <p>请核对上方好友号码尾号。确认后，只有该好友可查询「{{ preview.alias }}」现在及后续的简报。QQ 和机器人客户端可能保留副本。</p>
      <div class="actions">
        <button class="primary" :disabled="disabled" @click="confirm">确认绑定此项目</button>
        <button @click="cancel">取消</button>
      </div>
      <h3>「最近简报」回复预览</h3>
      <pre>{{ preview.qq.sample }}</pre>
    </template>
    <template v-else-if="loading || code">
      <p v-if="loading" role="status">正在核对本机端口 {{ port }} 的 OneBot 登录状态…</p>
      <template v-else>
        <p>用你自己的 QQ 给尾号 <strong>{{ bot }}</strong> 的机器人发一条好友私信，完整输入下方文字。</p>
        <div class="challenge">
          <button v-if="hidden" class="tonal" @click="hidden=false">显示配对码</button>
          <code v-else aria-label="QQ 私聊配对码">{{ code }}</code>
        </div>
        <p>配对码还剩 <strong class="countdown" role="timer">{{ countdown }}</strong>，请勿发到群里。发送后回到这里核对好友尾号并确认绑定。</p>
      </template>
      <div class="actions">
        <button @click="cancel">取消配对</button>
      </div>
    </template>
    <template v-else>
      <p>先在 NapCat 登录机器人号并启用 OneBot v11 正向 WebSocket。配对后，只有你确认的好友能查「{{ project.preferences.alias }}」的简报。</p>
      <button v-if="disabled" class="tonal" @click="emit('manage')">先确认阅读设置</button>
      <form v-else @submit.prevent="start">
        <label>本机端口 <input v-model.number="port" type="number" min="1024" max="65535" required /></label>
        <label>访问令牌 <input v-model.trim="token" type="password" placeholder="服务未设令牌时留空" autocomplete="off" spellcheck="false" maxlength="512" /></label>
        <button class="primary">{{ expired ? "重新获取配对码" : "连接 NapCat" }}</button>
      </form>
      <p>只连接 127.0.0.1。建议为 OneBot 设置令牌。绑定后可单独开启推送和追问，不回复群聊。</p>
    </template>
    <details v-if="!code && !loading && !preview" class="trial">
      <summary>在本机试读</summary>
      <p>点击指令查看回复，不会发往 QQ。</p>
      <div class="actions">
        <button v-for="text in ['今日简报','最近简报','待确认','下一页','重发本页','帮助']" :key="text" :disabled="reading" @click="query(text)">{{ text }}</button>
        <button v-if="qq?.watchRevision && qq.options.dialogue" :disabled="reading" @click="query('关注列表')">关注列表</button>
      </div>
      <pre v-if="sample" role="status">{{ sample }}</pre>
      <form v-if="sample" @submit.prevent="query('详情 ' + detail)" class="actions">
        <input v-model.trim="detail" :disabled="reading" inputmode="numeric" pattern="[0-9]+" required placeholder="输入编号" aria-label="详情编号" />
        <button class="tonal" :disabled="reading">查看详情</button>
      </form>
      <template v-if="sample && qq?.options?.dialogue">
        <p>先查看一条详情，再试着追问。试读只用本机简报，不查源码或调用模型。<template v-if="qq.watchRevision">可查「关注 {{ qq.watches[0]?.code || 'G181' }}」，不能增删关注。</template></p>
        <form @submit.prevent="query(question)" class="actions">
          <input v-model.trim="question" required maxlength="120" aria-label="本机追问" placeholder="这次改动有什么影响？" :disabled="reading" />
          <button class="tonal" :disabled="reading || !question">试问</button>
        </form>
      </template>
    </details>
  </section>
</template>

<style scoped>
.qq { color: var(--ink); font-size: 14px; }
header, .actions, dl div { display: flex; align-items: center; justify-content: space-between; gap: 8px 18px; }
header span, p, dt, .trial { font-size: 13px; color: color-mix(in srgb, var(--ink) 48%, var(--subtle)); }
header span.online { color: var(--secondary); font-weight: 600; }
header span::before { content: ""; display: inline-block; width: 8px; height: 8px; margin-right: 6px; background: currentColor; border-radius: 50%; }
h2, h3 { font: 600 18px/1.5 "Microsoft YaHei UI", "PingFang SC", var(--font); }
h3 { margin-top: 16px; font-size: 14px; }
p { margin: 8px 0 12px; }
.guide, pre { white-space: pre-wrap; font: inherit; background: color-mix(in srgb, var(--secondary-container) 50%, var(--surface)); color: var(--ink);
  padding: 12px; border-radius: var(--r-s); margin: 10px 0; user-select: text; }
.challenge { display: grid; place-items: center; min-height: 94px; border-radius: var(--r-s); background: var(--secondary-container); }
.challenge code { color: var(--on-secondary-container); font: 600 24px/1.2 Consolas, monospace; letter-spacing: 0.04em; user-select: all; }
label { display: flex; align-items: center; gap: 16px; margin: 10px 0; font-size: 13px; }
.actions { flex-wrap: wrap; justify-content: start; }
button { color: var(--secondary); min-height: 36px; font-weight: 600; }
button.primary { color: var(--on-primary); }
.warning { color: var(--error); }
.trial { margin: 16px 0; border-top: 1px solid var(--divider); padding: 12px 0; }
summary { cursor: pointer; width: fit-content; color: var(--ink); }
input { min-width: 0; flex: 1; height: 36px; padding: 0 8px; border: 1px solid var(--outline); border-radius: var(--r-s); background: var(--surface); color: var(--ink); }
dd, .countdown { font-variant-numeric: tabular-nums; }
</style>
