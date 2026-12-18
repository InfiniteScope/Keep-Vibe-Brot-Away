<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { briefing, type Action, type Briefing, type Preferences, type Preview, type Proposal } from "../lib/briefing";

const names = ref<Record<string, string>>({});
const key = ref("");
const view = ref<Briefing>();
const mode = ref<"read" | "manage">("read");
const filter = ref<"today" | "pending" | "recent" | "learning">("today");
const busy = ref(false);
const error = ref("");
const feedback = ref("");
const prefs = ref<Preferences>({ alias: "", timezone: "", learning: false });
const root = ref("");
const folder = ref("KVBA");
const preview = ref<Preview>();
const proposal = ref<Proposal["kind"]>();
const password = ref("");
const revealed = ref(false);
const reply = ref("");
const command = ref("");
const scroll = ref<HTMLElement>();
const verification = { unknown: "未知", passed: "通过", failed: "失败" };
let mounted = true;
let passwordTimer: ReturnType<typeof setTimeout>;
let progressTimer: ReturnType<typeof setTimeout>;

const controls = computed(() => view.value?.items.filter(i => !i.learning) ?? []);
const today = computed(() => controls.value.filter(i => i.date === view.value?.today));
const pending = computed(() => today.value.filter(i => i.pending));
const entries = computed(() => {
  if (filter.value === "today") return today.value;
  if (filter.value === "pending") return pending.value;
  if (filter.value === "recent") return controls.value;
  return view.value?.items.filter(i => i.learning) ?? [];
});
const dirty = computed(() => {
  const old = view.value?.preferences;
  return old && (old.alias !== prefs.value.alias || old.learning !== prefs.value.learning || old.timezone !== prefs.value.timezone);
});

function clearPassword() {
  clearTimeout(passwordTimer);
  password.value = "";
  revealed.value = false;
}

function top() {
  scroll.value?.scrollTo(0, 0);
}

function changeMode() {
  mode.value = mode.value === "read" ? "manage" : "read";
  preview.value = undefined;
  clearPassword();
  error.value = feedback.value = "";
  top();
}

async function perform(task: () => Promise<void>) {
  if (busy.value) return;
  busy.value = true;
  error.value = feedback.value = "";
  try {
    await task();
  } catch (e) {
    error.value = String(e);
    top();
  } finally {
    busy.value = false;
  }
}

function trackExport(data: Briefing) {
  clearTimeout(progressTimer);
  if (!mounted || !data.vault?.remaining || data.vault.error) return;
  progressTimer = setTimeout(async () => {
    if (busy.value || data.key !== key.value) return;
    try {
      const fresh = await briefing.view(data.key);
      if (fresh.key === key.value && !busy.value) {
        view.value = fresh;
        trackExport(fresh);
      }
    } catch (e) {
      error.value = String(e);
    }
  }, 1200);
}

async function read(reset: boolean) {
  const data = await briefing.view(key.value);
  if (reset) {
    prefs.value = { ...data.preferences };
    root.value = data.vault?.root ?? "";
    folder.value = data.vault?.folder ?? "KVBA";
  }
  if (!data.preferences.learning && filter.value === "learning") filter.value = "today";
  view.value = data;
  trackExport(data);
}

function refresh(next?: string) {
  return perform(async () => {
    const result = await briefing.projects();
    names.value = result.projects;
    const chosen = next ?? (key.value in names.value ? key.value : result.active) ?? Object.keys(names.value)[0] ?? "";
    if (chosen !== key.value) {
      if (reply.value) void briefing.query(key.value, null).catch(() => {});
      reply.value = command.value = "";
      view.value = preview.value = undefined;
      mode.value = "read";
      filter.value = "today";
      key.value = chosen;
      clearPassword();
    }
    if (key.value) await read(mode.value === "read");
  });
}

function propose(value: Proposal) {
  return perform(async () => {
    clearPassword();
    proposal.value = value.kind;
    preview.value = await briefing.preview(key.value, value);
    top();
  });
}

function apply(action: Action) {
  return perform(async () => {
    clearPassword();
    preview.value = undefined;
    const result = await briefing.apply(key.value, action);
    if (result.password) {
      password.value = result.password;
      passwordTimer = setTimeout(clearPassword, 90000);
    }
    reply.value = "";
    await read(true);
    feedback.value = action.kind === "retry" ? "已请求重试，请查看对应渠道的状态。" :
      action.kind === "confirm" ? "已保存到当前项目。" : "已停止后续投递。已缓存的副本和笔记仍会保留。";
    top();
  });
}

function query(text: string) {
  return perform(async () => {
    reply.value = (await briefing.query(key.value, text)) ?? "请输入列表中的指令。";
    command.value = "";
  });
}

async function copy(value: string) {
  try {
    await navigator.clipboard.writeText(value);
    feedback.value = "已复制，请妥善保管剪贴板内容。";
  } catch {
    error.value = "未能访问剪贴板，请手动复制。";
  }
}

function onFocus() {
  if (mode.value === "read") void refresh();
}

function maskPassword() {
  revealed.value = false;
}

watch(filter, top);
onMounted(() => {
  void refresh();
  window.addEventListener("focus", onFocus);
  window.addEventListener("blur", maskPassword);
});
onUnmounted(() => {
  mounted = false;
  window.removeEventListener("focus", onFocus);
  window.removeEventListener("blur", maskPassword);
  clearTimeout(progressTimer);
  clearPassword();
  if (reply.value) void briefing.query(key.value, null).catch(() => {});
});
</script>

<template>
  <section class="briefings" :aria-busy="busy">
    <div class="bar">
      <select v-if="key" :value="key" aria-label="选择项目" :disabled="busy"
        @change="refresh(($event.target as HTMLSelectElement).value)">
        <option v-for="(name, id) in names" :key="id" :value="id">{{ name }} · {{ id.slice(0, 6) }}</option>
      </select>
      <strong v-else>项目简报</strong>
      <button v-if="mode === 'read'" :disabled="busy" class="link" @click="refresh()">刷新</button>
      <button v-if="view" class="kvba-btn outlined" :disabled="busy" @click="changeMode">
        {{ mode === "read" ? "管理渠道" : "返回阅读" }}
      </button>
    </div>
    <div class="scroll" ref="scroll">
      <p v-if="error" role="alert" class="warning">{{ error }}</p>
      <p v-if="feedback" role="status" class="feedback">{{ feedback }}</p>
      <div v-if="!view && !error" class="empty">
        <h2>{{ busy ? "正在读取本地记录…" : "还没有项目记录" }}</h2>
        <p v-if="!busy">接入 Agent 并完成一个回合后，点击刷新。简报会先保存在本机。</p>
      </div>
      <template v-else-if="view && mode === 'read'">
        <div class="date-line">
          <h2>{{ view.preferences.alias }}</h2><time>{{ view.today }} · {{ view.preferences.timezone || "系统时区" }}</time>
        </div>
        <nav aria-label="筛选简报" class="filters">
          <button :aria-pressed="filter === 'today'" @click="filter = 'today'">今天 {{ today.length }}</button>
          <button :aria-pressed="filter === 'pending'" @click="filter = 'pending'">待确认 {{ pending.length }}</button>
          <button :aria-pressed="filter === 'recent'" @click="filter = 'recent'">最近</button>
          <button v-if="view.preferences.learning" :aria-pressed="filter === 'learning'" @click="filter = 'learning'">学习</button>
        </nav>
        <div v-if="!entries.length" class="empty">
          <h2>{{ filter === "pending" ? "今天没有待确认项" : filter === "learning" ? "还没有学习记录" : filter === "recent" ? "暂无可核对的变化" : "今天还没有简报" }}</h2>
          <p v-if="filter === 'today' || filter === 'recent'">回合结束后，有依据的变化、检查结果或风险会出现在这里。</p>
          <button class="link" v-if="filter !== 'recent' && controls.length" @click="filter = 'recent'">查看最近 {{ controls.length }} 条</button>
        </div>
        <article v-for="item in entries" :key="item.id" :class="{ pending: item.pending, learning: item.learning }">
          <div class="meta">
            <span>{{ item.learning ? "学习" : item.pending ? "待确认" : "动态" }} · 检查结果{{ verification[item.verification] }}</span>
            <time>{{ item.date }}<template v-if="item.revision > 1"> · r{{ item.revision }}</template></time>
          </div>
          <h3>{{ item.reading.title }}</h3>
          <p>{{ item.reading.summary }}{{ item.reading.impact }}</p>
          <p class="action"><b>下一步</b> {{ item.reading.nextAction }}</p>
          <details>
            <summary>查看依据</summary>
            <p>{{ item.reading.evidenceSummary }}</p>
            <code v-if="item.correctionOf">更正 {{ item.correctionOf }}</code>
            <code v-for="source in item.sources" :key="source">{{ source }}</code>
          </details>
        </article>
      </template>
      <template v-else-if="preview">
        <h2>确认输出 · {{ preview.alias }}</h2>
        <p>{{ preview.timezone || "系统时区" }} · {{ preview.count }} 条可读简报 · 学习内容{{ preview.learning ? "已开启" : "已关闭" }}</p>
        <div v-for="(dest, label) in { RSS: preview.rss, Obsidian: preview.vault }" :key="label">
          <section v-if="dest" class="block">
            <h3>{{ label }} · {{ dest.count }} 条{{ label === "RSS" ? "可订阅" : "待写入" }}</h3>
            <code>{{ dest.path }}</code>
            <pre v-if="dest.sample">{{ dest.sample }}</pre>
            <p v-else>暂无新条目。后续将包含标题、观察、影响、检查结果、建议和依据。笔记还会保留本地来源编号。</p>
          </section>
        </div>
        <p class="notice" v-if="preview.rss || preview.vault">确认后，当前项目及后续简报会按以上设置提供给已授权的渠道。阅读器、云端代抓服务和同步目录可能保留副本，关闭后无法撤回。手机请使用可信 HTTPS 入口和本地拉取型阅读器。</p>
        <div class="buttons">
          <button class="kvba-btn primary" :disabled="busy" @click="apply({kind:'confirm', token:preview.token})">
            {{ proposal === "rss" ? "确认创建凭证" : proposal === "vault" ? "确认开启导出" : "确认保存" }}
          </button>
          <button class="kvba-btn text" :disabled="busy" @click="preview=undefined">取消</button>
        </div>
      </template>
      <template v-else-if="view">
        <section class="secret" v-if="password">
          <h3>订阅密码 · 仅显示这一次</h3>
          <p>用户名为 <code>kvba</code>。密码将在 90 秒后隐藏，切换页面也会隐藏。请勿分享。</p>
          <input :type="revealed ? 'text' : 'password'" autocomplete="off" spellcheck="false" readonly :value="password" aria-label="一次性显示的订阅密码" @focus="($event.target as HTMLInputElement).select()" />
          <div class="buttons">
            <button class="kvba-btn tonal" @click="copy(password)">复制密码</button>
            <button class="link" @click="revealed = !revealed">{{ revealed ? "遮住密码" : "显示密码" }}</button>
            <button class="link" @click="clearPassword">已保存，隐藏</button>
          </div>
        </section>
        <h2>阅读设置</h2>
        <label>公开别名<input v-model.trim="prefs.alias" maxlength="20" placeholder="例如 商城" /></label>
        <label>时区<input v-model.trim="prefs.timezone" placeholder="跟随系统，或填 Asia/Shanghai" /></label>
        <label><input type="checkbox" v-model="prefs.learning" />单独显示学习内容</label>
        <button v-if="dirty" class="kvba-btn primary" :disabled="busy" @click="propose({kind:'preferences', preferences:prefs})">预览设置</button>

        <section class="block">
          <h3>RSS 私有订阅 <small>{{ view.rss ? view.rss.listening ? "已开启" : "服务暂停" : "已关闭" }}</small></h3>
          <p>每个阅读器使用独立的 HTTP Basic 凭证。电脑离线时无法更新。云端代抓可能无法访问私网，也可能缓存内容。</p>
          <template v-if="view.rss">
            <p class="warning" v-if="!view.rss.listening">本机端口不可用，请检查占用后重试。</p>
            <p>仅限电脑本机，用户名为 kvba</p>
            <code>http://{{ view.address }}{{ view.rss.path }}</code>
            <p>手机请将下面的路径接到自己的可信 HTTPS 入口，勿转发事件端口。</p>
            <code>{{ view.rss.path }}</code>
            <div class="credential" v-for="c in view.rss.credentials" :key="c.id">
              <span>凭证 {{ c.id.slice(0, 6) }} · {{ new Date(c.issued).toLocaleDateString() }}</span>
              <button class="link danger" :disabled="busy" @click="apply({kind:'revoke',id:c.id})">撤销</button>
            </div>
            <p>撤销会阻止后续拉取，已缓存的内容仍会保留。</p>
          </template>
          <div class="buttons">
            <button class="kvba-btn tonal" :disabled="busy || dirty" @click="propose({kind:'rss'})">{{ view.rss ? "新增凭证" : "预览订阅" }}</button>
            <button v-if="view.rss && !view.rss.listening" class="link" :disabled="busy" @click="apply({kind:'retry'})">重试</button>
            <button v-if="view.rss" class="link danger" :disabled="busy" @click="apply({kind:'disableRss'})">关闭订阅</button>
          </div>
        </section>
        <section class="block">
          <h3>Obsidian 归档 <small>{{ view.vault ? view.vault.error ? "已暂停" : "已开启" : "已关闭" }}</small></h3>
          <p>只向已有的本地 Vault 写入 Markdown。修订单独保存，关闭后保留已有笔记。</p>
          <label>Vault 路径<input v-model.trim="root" placeholder="粘贴已有笔记库的绝对路径" /></label>
          <label>子目录<input v-model.trim="folder" placeholder="KVBA" /></label>
          <p v-if="view.vault" role="status" :class="{ warning:view.vault.error }">{{ view.vault.error || (view.vault.remaining ? `还有 ${view.vault.remaining} 条待导出` : "当前简报均已归档") }}</p>
          <div class="buttons">
            <button class="kvba-btn tonal" :disabled="busy || dirty || !root || !folder" @click="propose({ kind:'vault', root, folder })">预览导出</button>
            <button v-if="view.vault?.error" class="link" :disabled="busy" @click="apply({kind:'retry'})">重试</button>
            <button v-if="view.vault" class="link danger" :disabled="busy" @click="apply({kind:'disableVault'})">关闭导出</button>
          </div>
        </section>
        <section class="block">
          <h3>QQ Bot <small>仅本机试读</small></h3>
          <p>官方会话尚未接通。此处只模拟本人私聊，内容不会发往 QQ。</p>
          <div class="buttons">
            <button v-for="text in ['今日简报','待确认','下一页','帮助']" :key="text" class="link" :disabled="busy" @click="query(text)">{{ text }}</button>
          </div>
          <pre v-if="reply" role="status">{{ reply }}</pre>
          <form v-if="reply" @submit.prevent="query('详情 ' + command)" class="buttons">
            <input v-model.trim="command" inputmode="numeric" pattern="[0-9]+" required placeholder="输入编号" aria-label="详情编号" />
            <button class="kvba-btn tonal" :disabled="busy">查看详情</button>
          </form>
        </section>
      </template>
    </div>
  </section>
</template>

<style scoped>
.briefings { min-height: 0; flex: 1; display: flex; flex-direction: column; line-height: 1.6; --muted: color-mix(in srgb, var(--md-on-surface) 40%, var(--md-on-surface-variant)); }
.bar, .buttons, .meta, .date-line, .credential, label { display: flex; align-items: center; gap: 10px; }
.bar { padding: 10px 14px; border-bottom: 1px solid var(--md-outline-variant); }
.bar strong { margin-right: auto; }
.bar select { flex: 1; text-overflow: ellipsis; }
.scroll { flex: 1; min-height: 0; overflow: auto; padding: 14px 18px 24px; overflow-wrap: anywhere; }
.link { color: var(--md-secondary); min-height: 32px; font-size: 13px; font-weight: 600; }
.link:hover { text-decoration: underline; }
.kvba-btn.tonal { color: var(--md-on-surface); }
.danger, .warning { color: var(--md-error); }
.feedback { color: var(--md-secondary); }
.buttons { flex-wrap: wrap; margin-top: 12px; gap: 8px 16px; }
input:not([type="checkbox"]), select { font: inherit; color: inherit; background: var(--md-surface); border: 1px solid var(--md-outline); border-radius: var(--r-s); min-width: 0; height: 36px; padding: 0 8px; flex: 1; }
input[type="checkbox"] { accent-color: var(--md-primary); width: 16px; height: 16px; }
label { margin: 10px 0; font-size: 13px; }
label input:not([type="checkbox"]) { margin-left: auto; max-width: 75%; }
h2, h3 { font-family: "Microsoft YaHei UI", "PingFang SC", var(--font); line-height: 1.4; }
h2 { font-size: 18px; }
h3 { font-size: 16px; }
.date-line, .meta, .credential { justify-content: space-between; flex-wrap: wrap; }
time, code { font: 12px/1.5 "Cascadia Mono", Consolas, monospace; color: var(--muted); }
time { font-variant-numeric: tabular-nums; }
.filters { margin: 12px 0 4px; display: flex; gap: 4px; flex-wrap: wrap; }
.filters button { font-size: 13px; padding: 6px 12px; color: var(--muted); border-radius: var(--r-full); }
.filters button[aria-pressed="true"] { background: var(--bb-ink); color: var(--md-surface); }
article { border-bottom: 1px solid var(--md-outline-variant); padding: 16px 0 14px 22px; position: relative; }
article:last-child { border-bottom: none; }
article::before { content: ""; position: absolute; top: 20px; left: 0; width: 10px; height: 10px; background: var(--md-secondary); }
article.pending::before { width: 13px; height: 12px; background: var(--bb-gold); clip-path: polygon(50% 0, 100% 100%, 0 100%); }
article.learning::before { border-radius: 50%; background: var(--md-primary); }
.meta { color: var(--md-secondary); font-size: 12px; margin-bottom: 5px; }
.pending .meta { color: var(--md-tertiary); }
p { margin: 6px 0; }
article p, article h3, code, pre { user-select: text; }
.action b { color: var(--md-primary); margin-right: 4px; }
details, .block p, .empty p, .notice, .credential, .secret p { font-size: 13px; color: var(--muted); }
.block .warning { color: var(--md-error); }
summary { cursor: pointer; width: fit-content; }
code { display: block; overflow-wrap: anywhere; }
.empty { padding: 40px 10px; text-align: center; }
.block { margin: 18px 0; padding-top: 16px; border-top: 1px solid var(--md-outline-variant); }
small { float: right; color: var(--md-secondary); font-size: 12px; font-weight: 500; padding-top: 2px; }
pre, .secret, .notice { white-space: pre-wrap; border-radius: var(--r-s); font: inherit; font-size: 13px; padding: 12px; margin: 10px 0 14px; background: color-mix(in srgb, var(--md-secondary-container) 50%, var(--md-surface)); color: var(--md-on-surface); }
.secret code { display: inline; }
.secret input { width: 100%; }
@media (max-width: 380px) {
  .scroll { padding: 12px; }
  .bar { gap: 6px; padding: 10px; }
  .filters button { padding-inline: 9px; }
}
</style>
