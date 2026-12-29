<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, ref, toRefs, watch } from "vue";
import { useAction, useTimer, useWindow, writeClipboard } from "../lib/ui";
import { briefing, type Action, type Briefing, type Code, type Preview, type Proposal } from "../lib/briefing";
import QqBot from "./QqBot.vue";
import HandoffView from "./HandoffView.vue";

const props = defineProps<{ openQqOnLaunch?: boolean; openHandoffOnLaunch?: boolean }>();
const names = ref<Record<string, string>>({}), key = ref(""), view = ref<Briefing>();
type Mode = "handoff" | "read" | "manage" | "phone" | "qq";
const groups = { mobile: ["selected", "alerts", "progress"], local: ["today", "pending", "recent", "learning"] } as const;
const groupNames = { mobile: "手机精选", local: "本地记录" };
type Filter = (typeof groups)[keyof typeof groups][number];
const mode = ref<Mode>("read"), filter = ref<Filter>("selected");
const policy = "明确的失败、风险和待决事项单独发。每轮安静 15 分钟后合并成果，没有实质变化就不发。";
const when = (at: string) => new Date(at).toLocaleString("zh-CN", {
  timeZone: view.value?.preferences.timezone || undefined, month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit",
});
const error = ref(""), feedback = ref(""), refreshError = ref("");
function clearNotice() { error.value = feedback.value = refreshError.value = ""; }
// Successful polls clear read failures, never a rejected write.
watch(view, () => { refreshError.value = ""; });
const [busy, perform] = useAction(message => { error.value = message; top(); }, () => { clearNotice(); hide(); });
const form = (data?: Briefing) => ({
  prefs: { alias: "", timezone: "", learning: false, ...data?.preferences }, repo: data?.pages?.repo ?? "",
  root: data?.vault?.root ?? "", folder: data?.vault?.folder ?? "KVBA", origin: "", manual: false, fullLink: false,
});
const draft = reactive(form()), { prefs, repo, root, folder, origin, manual, fullLink } = toRefs(draft);
const credentialNames = { selected: "精选链接", link: "完整链接", basic: "Basic 凭证" };
const pages = computed(() => view.value?.pages), delivery = computed(() => pages.value?.delivery);
const secret = ref<{ text: string; label: string; title: string; qr?: Code }>();
const outputLabels = { preferences:"确认保存", rss:"确认创建凭证", readerLink:"确认生成链接", pages:"确认开启加密同步", vault:"确认开启导出" };
const preview = ref<Preview>(), proposal = ref<Proposal["kind"]>(), revealed = ref(false);
const autoConnect = ref(false);
const qqPanel = ref<InstanceType<typeof QqBot>>();
const handoffPanel = ref<InstanceType<typeof HandoffView>>();
const editing = computed(() => !!(handoffPanel.value?.editing || qqPanel.value?.editing));
// Explicit navigation discards a watch phrase. A native shortcut must not.
const hasDraft = computed(() => editing.value || !!qqPanel.value?.editingWatch);
const scroll = ref<HTMLElement>(), expire = useTimer(), refocus = useTimer();
const verification = { unknown: "未知", passed: "通过", failed: "失败" };
const filters = computed(() => {
  const data = view.value;
  const selected = (data?.selected ?? []).map(i => ({
    id: i.id, learning: i.learning, pending: i.urgent, time: when(i.at), sources: [] as string[], correctionOf: null,
    label: i.category || (i.urgent ? "待确认" : i.learning ? "学习" : "进展汇总"),
    reading: i.reading ?? { title: i.title, summary: i.description, impact: "", nextAction: "", evidenceSummary: "" },
  }));
  const local = (data?.items ?? []).map(i => ({
    ...i, time: i.date + (i.revision > 1 ? " · r" + i.revision : ""),
    label: (i.learning ? "学习" : i.pending ? "待核对" : "动态") + (i.rechecked ? " · 后续已复查通过" : " · 检查结果" + verification[i.verification]),
  }));
  const recent = local.filter(i => !i.learning), today = recent.filter(i => i.date === data?.today);
  const tab = (name: string, rows: typeof local | typeof selected, empty: string, count = false) =>
    ({ label: count ? name + " " + rows.length : name, rows, empty });
  return {
    selected: tab("精选", selected, data?.next ? "等这轮工作告一段落" : "手机暂无精选简报"),
    alerts: tab("待确认", selected.filter(i => i.pending), "没有待确认的手机提醒", true),
    progress: tab("进展", selected.filter(i => i.label === "进展汇总"), data?.next ? "这轮工作还在继续" : "还没有可汇总的成果"),
    today: tab("今天", today, "今天还没有简报", true),
    pending: tab("待核对", today.filter(i => i.pending), "今天没有待核对的本地记录", true),
    recent: tab("最近", recent, "暂无可核对的变化"),
    learning: tab("学习", local.filter(i => i.learning), "还没有学习记录"),
  };
});
const entries = computed(() => filters.value[filter.value].rows);
const preferenceKeys = ["alias", "learning", "timezone"] as const;
const dirty = computed(() => view.value && preferenceKeys.some(k => prefs.value[k] !== view.value?.preferences[k]));

function hide() { expire(); secret.value = undefined; revealed.value = false; }
function show(code: string | Code) {
  const qr = typeof code === "string" ? undefined : code;
  const label = !qr ? "密码" : qr.text.startsWith("KVBA1:") ? "配对码" : "链接";
  const title = !qr ? "订阅密码 · 仅显示这一次" : label === "配对码" ? "手机配对码" : "一次性显示的订阅链接";
  secret.value = { text: typeof code === "string" ? code : code.text, qr, label, title };
  revealed.value = !!qr && document.hasFocus();
  expire(hide, 90000);
  top();
}

const pair = perform(async () => show(await briefing.pair(key.value)));

function top() { scroll.value?.scrollTo(0, 0); }

function changeMode(next: Mode) {
  refocus();
  autoConnect.value = false;
  mode.value = next;
  proposal.value = preview.value = undefined;
  fullLink.value = false;
  hide();
  clearNotice();
  top();
}

// Switching tabs, filters or projects invalidates pending requests as well as timers.
watch([view, mode, filter, busy], ([data, section, selected, working], _, cleanup) => {
  if (!data || working || section === "handoff") return;
  const exporting = data.vault?.remaining && !data.vault.error;
  const mobile = section === "phone" ? data.pages || data.rss : section === "read" && groups.mobile.some(id => id === selected);
  const qq = section === "qq" && data.qq;
  if (!exporting && !mobile && !qq) return;
  const delay = exporting || qq || data.pages?.delivery.state === "publishing" ? 1200 : 4500;
  let stale = false, pending = false;
  const timer = window.setInterval(async () => {
    if (document.hidden || pending || stale) return;
    pending = true;
    try {
      const fresh = await briefing.view(data.key);
      if (!stale && fresh.key === key.value) view.value = fresh;
    } catch (e) { if (!stale) refreshError.value = String(e); }
    finally { pending = false; }
  }, delay);
  cleanup(() => { stale = true; clearInterval(timer); });
});

async function read(reset: boolean, approved?: Preview) {
  const data = await briefing.view(key.value);
  if (reset) {
    const next = form(data);
    // Keep edits made before or during unrelated channel actions. A changed
    // vault destination or a project switch must load its own saved values.
    if (view.value?.key === data.key) {
      const previous = form(view.value);
      const base = approved ?? previous.prefs;
      if (preferenceKeys.some(k => prefs.value[k] !== base[k])) next.prefs = prefs.value;
      if (next.root === previous.root && next.folder === previous.folder) {
        next.root = root.value;
        next.folder = folder.value;
      }
    }
    Object.assign(draft, next);
  }
  if (!data.preferences.learning && filter.value === "learning") filter.value = "selected";
  view.value = data;
}

const refresh = perform(async (chosen?: string, handoff = false) => {
  // Selecting a known project must hide the previous credentials before any I/O.
  if (chosen == null) {
    const { active, projects, linked } = await briefing.projects();
    // The handoff can still begin editing while the native shortcut is
    // resolving its destination. Do not replace the selection or its draft.
    if (hasDraft.value) return;
    names.value = projects;
    handoff = handoff || (!key.value && pending !== "qq" && !!linked);
    chosen = (handoff ? linked ?? active : key.value in projects ? key.value : active) ?? Object.keys(projects)[0] ?? "";
  }
  if (chosen !== key.value) {
    changeMode((handoff || mode.value === "handoff") && chosen ? "handoff" : "read");
    view.value = undefined;
    filter.value = "selected";
    key.value = chosen;
  }
  if (handoff && key.value && mode.value !== "handoff") changeMode("handoff");
  if (key.value && mode.value !== "handoff") await read(mode.value === "read" && !dirty.value);
});

// The local handoff has its own snapshot. Do not fetch subscriptions, QQ
// state or export destinations until the user asks for the channel page.
const loadChannels = perform(async () => read(!view.value || !dirty.value));
async function openChannels(next: "read" | "manage" | "qq") {
  if (!key.value || busy.value || editing.value) return;
  if (mode.value === "handoff" || !view.value) {
    await loadChannels();
    if (error.value || busy.value || editing.value || !view.value) return;
  }
  changeMode(next);
  autoConnect.value = next === "qq" && !dirty.value;
}

// Initial loading and focus refreshes can overlap a native shortcut.
// Queue the initial QQ request first so a later shortcut can replace it.
let pending: "handoff" | "qq" | undefined = props.openQqOnLaunch ? "qq" : undefined;
const loading = computed(() => busy.value || !!handoffPanel.value?.reading);
async function launch(next: "handoff" | "qq") {
  refocus();
  if (loading.value) { pending = next; return; }
  if (hasDraft.value) return;
  // A project may have arrived since the last empty project list.
  if (next === "qq" && !key.value) {
    pending = next;
    return refresh();
  }
  if (next === "qq") return mode.value === "qq" ? qqPanel.value?.reopen() : openChannels("qq");
  const previous = handoffPanel.value, previousKey = key.value;
  await refresh(undefined, true);
  if (!error.value && previousKey === key.value && previous && previous === handoffPanel.value) await previous.refresh();
}
watch(loading, working => {
  if (working || !pending) return;
  const next = pending;
  pending = undefined;
  if (next === "qq" && !key.value) return; // Retry only on another explicit launch.
  void launch(next);
});
defineExpose({ editing: hasDraft, openQq: () => launch("qq"), openHandoff: () => launch("handoff") });

const propose = perform(async (value: Proposal) => {
  proposal.value = value.kind;
  preview.value = await briefing.preview(key.value, value);
  top();
});

const apply = perform(async (action: Action, finish?: (error?: string) => void) => {
  if (action.kind === "qqWatch") {
    // Keep feedback beside the list. A failed refresh after a successful
    // write must not invite a duplicate submission.
    try { await briefing.apply(key.value, action); }
    catch (e) { finish?.(String(e)); return; }
    finish?.();
    try { await read(false); }
    catch (e) { refreshError.value = "关注操作已保存，正在重新读取列表。" + String(e); top(); }
    return;
  }
  const approved = action.kind === "confirm" && proposal.value === "preferences" ? preview.value : undefined;
  preview.value = undefined;
  const { link, password } = await briefing.apply(key.value, action);
  if (link) proposal.value = undefined;
  const code = link ?? password;
  if (code) show(code);
  await read(true, approved);
  feedback.value = action.kind === "disableQq" ? "已解绑，QQ 中的历史消息仍会保留。" :
    action.kind === "qqOptions" ? "已保存此项目的 QQ 推送与追问设置。" :
    action.kind === "retry" || action.kind === "retryQq" ? "已请求重试，请查看对应渠道的状态。" :
    action.kind === "confirm" ? "已保存到当前项目。" : "已停止后续投递。已缓存的副本和笔记仍会保留。";
  top();
});

async function copy(value: string) {
  clearNotice();
  if (await writeClipboard(value)) feedback.value = "已复制，请妥善保管剪贴板内容。";
  else error.value = "未能访问剪贴板，请手动复制。";
}

watch(filter, top);
watch(editing, active => { if (active && mode.value === "qq") clearNotice(); });
onMounted(() => refresh(undefined, !!props.openHandoffOnLaunch));
useWindow("focus", () => {
  // settings_open focuses the resident window immediately before it names
  // its destination. Give that event a chance to cancel a channel refresh.
  if (mode.value === "read") refocus(() => void refresh(), 120);
});
useWindow("blur", () => { revealed.value = false; });
onUnmounted(hide);
</script>

<template>
  <section class="briefings stack" :aria-busy="busy">
    <div class="bar" :class="{ reader: mode === 'read' }">
      <select v-if="key" :value="key" aria-label="选择项目" :title="names[key]" :disabled="busy || editing" @change="refresh(($event.target as HTMLSelectElement).value)">
        <option v-for="(name, id) in names" :key="id" :value="id">{{ name }} · {{ id.slice(0, 6) }}</option>
      </select>
      <strong v-else>项目简报</strong>
      <button v-if="key && mode === 'read'" class="link handoff-link" :disabled="busy" @click="changeMode('handoff')">接手</button>
      <button v-if="mode === 'read'" :disabled="busy" class="link" @click="refresh()">刷新</button>
      <button v-if="view && mode === 'read'" class="link shortcut" :disabled="busy" @click="changeMode('qq')">QQ 私聊</button>
      <button v-if="view && mode !== 'phone' && mode !== 'handoff'" class="link" :disabled="busy || editing" @click="changeMode('phone')">获取 RSS</button>
      <button v-if="mode === 'handoff'" class="link" :disabled="busy || editing" @click="openChannels('read')">看简报</button>
      <button v-if="mode === 'handoff'" class="outlined" :disabled="busy || editing" @click="openChannels('manage')">管理渠道</button>
      <button v-else-if="view" class="outlined" :disabled="busy || editing" @click="changeMode(mode === 'read' ? 'manage' : 'read')">
        {{ mode === "read" ? "管理渠道" : "返回阅读" }}
      </button>
    </div>
    <p v-if="mode === 'handoff' && error" role="alert" class="warning channel-error">{{ error }}</p>
    <HandoffView v-if="key && mode === 'handoff'" ref="handoffPanel" :project-key="key" />
    <div v-else class="scroll" ref="scroll">
      <p v-if="error || refreshError" role="alert" class="warning">{{ error || refreshError }}</p>
      <p v-if="feedback" role="status" class="feedback">{{ feedback }}</p>
      <section v-if="secret && view" class="secret">
        <h3>{{ secret.title }}</h3>
        <p v-if="!secret.qr">用户名为 <code>kvba</code>。密码将在 90 秒后隐藏，切换页面也会隐藏。请勿分享。</p>
        <p v-else>{{ secret.label === '配对码' ? '用安卓「KVBA 简报」扫码即可阅读。也可点「获取 RSS」复制地址。配对码含解密密钥。' : '在阅读器的本地账户添加此地址。链接本身就是凭证，丢失后请撤销重建。' }}请勿分享，90 秒后隐藏。</p>
        <input v-if="!secret.qr" :type="revealed ? 'text' : 'password'" autocomplete="off" spellcheck="false" readonly
          :value="secret.text" aria-label="一次性显示的订阅密码" @focus="($event.target as HTMLInputElement).select()" />
        <svg v-else-if="revealed" role="img" :aria-label="secret.title" :viewBox="`-4 -4 ${secret.qr.size + 8} ${secret.qr.size + 8}`" shape-rendering="crispEdges">
          <path :d="secret.qr.path" fill="black" />
        </svg>
        <div class="buttons">
          <button :class="secret.qr ? 'tonal' : 'link'" @click="revealed = !revealed">{{ revealed ? "遮住" : "显示" }}{{ secret.qr ? "二维码" : "密码" }}</button>
          <button :class="secret.qr ? 'link' : 'tonal copy'" @click="copy(secret.text)">复制{{ secret.label }}</button>
          <button class="link" @click="hide">{{ secret.qr ? "完成" : "已保存，隐藏" }}</button>
        </div>
      </section>
      <div v-if="!view && !error" class="empty">
        <h2>{{ busy ? "正在读取本地记录…" : "还没有项目记录" }}</h2>
        <p v-if="!busy">接入 Agent 并完成一个回合后，点击刷新。简报会先保存在本机。</p>
      </div>
      <template v-else-if="view && mode === 'read'">
        <div class="date-line">
          <h2>{{ view.preferences.alias }}</h2><time>{{ view.today }} · {{ view.preferences.timezone || "系统时区" }}</time>
        </div>
        <nav aria-label="筛选简报" class="filters">
          <div v-for="(ids, group) in groups" :key="group" role="group" :aria-labelledby="'filters-' + group">
            <span :id="'filters-' + group">{{ groupNames[group] }}</span>
            <div class="choices">
              <template v-for="id in ids" :key="id">
                <button v-if="id !== 'learning' || view.preferences.learning" :aria-pressed="filter === id" @click="filter = id"
                  :title="id === 'pending' ? '今天仍待核对的本地记录，含结果未知的检查' : undefined">{{ filters[id].label }}</button>
              </template>
            </div>
          </div>
        </nav>
        <p v-if="(filter === 'selected' || filter === 'progress') && view.next" role="status" class="notice">这轮有新成果。若没有后续操作，预计 {{ when(view.next) }} 汇总。</p>
        <div v-if="!entries.length" class="empty">
          <h2>{{ filters[filter].empty }}</h2>
          <p v-if="filter === 'selected'">{{ policy }}</p>
          <p v-else-if="filter === 'today' || filter === 'recent'">回合结束后，有依据的变化、检查结果或风险会出现在这里。</p>
          <button v-if="(filter === 'selected' || filter === 'alerts') && filters.pending.rows.length" class="link local-pending" @click="filter = 'pending'">今天还有 {{ filters.pending.rows.length }} 条本地记录待核对</button>
          <button class="link" v-if="filter !== 'recent' && filters.recent.rows.length" @click="filter = 'recent'">查看最近 {{ filters.recent.rows.length }} 条{{ filter === 'selected' || filter === 'progress' ? '本地记录' : '' }}</button>
        </div>
        <p v-if="filter === 'pending' && entries.length" class="notice">这里也包含今天缺少检查结果的本地记录。手机只接收「精选」中的内容。</p>
        <article v-for="item in entries" :key="item.id" :class="{ pending: item.pending, learning: item.learning }">
          <div class="meta"><span>{{ item.label }}</span><time>{{ item.time }}</time></div>
          <h3>{{ item.reading.title }}</h3>
          <p class="digest">{{ item.reading.summary }}{{ item.reading.impact }}</p>
          <p v-if="item.reading.nextAction" class="action digest"><b>下一步</b> {{ item.reading.nextAction }}</p>
          <details v-if="item.reading.evidenceSummary || item.sources.length">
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
        <p class="notice" v-if="preview.pages">{{ policy }}确认后，精选简报会在本机加密，并提交到下方公开仓库。仓库名、更新时间、文件大小和历史可见。关闭同步无法撤回已发布的密文。</p>
        <div v-for="(dest, label) in { 'GitHub Pages': preview.pages, RSS: preview.rss, Obsidian: preview.vault, 'QQ 私聊': preview.qq }" :key="label">
          <section v-if="dest" class="block">
            <h3>{{ label }} · {{ dest.count }} 条{{ label === "Obsidian" ? "待写入" : label === "QQ 私聊" ? "可查询" : "可订阅" }}</h3>
            <code>{{ dest.path }}</code>
            <p v-if="label === 'RSS'">{{ dest.selected ? policy : "完整记录包含未核实的进展，回合结束后即可读取。" }}</p>
            <p v-if="dest.selectedCount != null">已有的精选链接仍只提供 {{ dest.selectedCount }} 条精选简报。</p>
            <p v-if="dest.next">下一次汇总预计在 {{ when(dest.next) }}。</p>
            <pre v-if="dest.sample">{{ dest.sample }}</pre>
            <p v-else-if="dest.selected">暂无精选简报。可先订阅，等有新内容再读。</p>
            <p v-else>暂无新条目。后续将包含标题、观察、影响、检查结果、建议和依据。笔记还会保留本地来源编号。</p>
          </section>
        </div>
        <p class="notice" v-if="preview.rss || preview.vault">确认后，当前项目及后续简报会按以上设置提供给已授权的渠道。阅读器、云端代抓服务和同步目录可能保留副本，关闭后无法撤回。手机请使用可信 HTTPS 入口和本地拉取型阅读器。</p>
        <div class="buttons">
          <button class="primary" :disabled="busy" @click="apply({kind:'confirm', token:preview.token})">{{ outputLabels[proposal || 'preferences'] }}</button>
          <button class="text" :disabled="busy" @click="preview=undefined">取消</button>
        </div>
      </template>
      <QqBot v-else-if="view && mode === 'qq'" ref="qqPanel" :key="view.key" :project="view" :auto-connect="autoConnect"
        :disabled="busy || !!dirty" @apply="apply" @manage="changeMode('manage')" />
      <template v-else-if="view && mode === 'phone'">
        <h2>获取 RSS <small>{{ view.preferences.alias }}</small></h2>
        <p v-if="dirty" class="warning">请先在<button class="link" @click="changeMode('manage')">管理渠道</button>确认未保存的阅读设置。</p>
        <p class="notice">在安卓「KVBA 简报」扫码配对，即可在手机上直接阅读，也可获取 RSS 地址。简报在手机上解密，电脑关机后仍能读上次发布的内容。</p>
        <h3>GitHub Pages <small>{{ pages ? '已开启' : '未开启' }}</small></h3>
        <p>{{ policy }}</p>
        <template v-if="pages">
          <code>{{ pages.site }}</code>
          <p v-if="pages.sentAt">最近提交了第 {{ pages.revision }} 版 · {{ new Date(pages.sentAt).toLocaleString() }}</p>
          <p role="status" :class="{ warning: delivery?.error }">{{ delivery?.error || (
            delivery?.state === "queued" && delivery.until ? "预计 " + when(view.next || delivery.until) + " 更新。继续工作会推迟本轮汇总。" :
            delivery?.state === "publishing" || !pages.sentAt ? "正在准备加密提交…" :
            "提交成功。Pages 构建和缓存更新需要一些时间。") }}</p>
          <div class="buttons">
            <button class="primary" :disabled="busy || !pages.sentAt" @click="pair">显示配对码</button>
            <button v-if="delivery?.error" class="link" :disabled="busy" @click="apply({kind:'retry'})">重试发布</button>
            <button class="link danger" :disabled="busy" @click="apply({kind:'disablePages'})">关闭同步</button>
          </div>
          <p class="notice">关闭后删除本机配对密钥，停止后续提交。旧密文和阅读器缓存仍会保留，重新开启需再次配对。</p>
        </template>
        <form v-else @submit.prevent="propose({kind:'pages', repo})">
          <label>专用仓库<input v-model.trim="repo" placeholder="用户名/仓库名" required autocomplete="off" spellcheck="false" /></label>
          <details>
            <summary>如何准备仓库</summary>
            <p>在电脑上登录 GitHub CLI。将 adapters/github-pages/site 内的文件放到独立仓库的 main 分支根目录，从该目录启用 GitHub Pages。请勿使用项目源码仓库。</p>
          </details>
          <div class="buttons"><button class="primary" :disabled="busy || dirty || !repo">预览加密同步</button></div>
        </form>
        <details class="block" :open="proposal === 'readerLink'">
          <summary>其他连接方式 · USB 或自有 HTTPS</summary>
          <p>适合电脑在线时直连，无需安卓配套应用。USB 调试时在电脑上运行</p>
          <code>adb reverse --no-rebind tcp:17864 tcp:17864</code>
          <label><input type="checkbox" v-model="manual" />使用我自己的 HTTPS 入口</label>
          <label v-if="manual">可信入口<input v-model.trim="origin" placeholder="https://rss.example.com" /></label>
          <p v-if="manual">只转发只读订阅端口，关闭访问日志，避免留下私有链接。</p>
          <label><input type="checkbox" v-model="fullLink" />还要订阅完整记录，包括未核实的进展</label>
          <button class="tonal" :disabled="busy || dirty || (manual && !origin)"
            @click="propose({kind:'readerLink', selected:!fullLink, origin:manual ? origin : 'http://' + view.address})">预览私有链接</button>
          <p v-if="view.rss && !view.rss.listening" class="warning">本机订阅端口不可用，请在管理渠道中重试。</p>
          <div class="credential" v-for="c in view.rss?.credentials.filter(c => c.kind !== 'basic')" :key="c.id">
            <span>{{ credentialNames[c.kind] }} {{ c.id.slice(0, 6) }} · {{ c.lastFetchedAt ? '最近读取 ' + new Date(c.lastFetchedAt).toLocaleString() : '本次运行尚未读取' }}</span>
            <button class="link danger" :disabled="busy" @click="apply({kind:'revoke',id:c.id})">撤销</button>
          </div>
        </details>
      </template>
      <template v-else-if="view">
        <h2>阅读设置</h2>
        <label>公开别名<input v-model.trim="prefs.alias" maxlength="20" placeholder="例如 商城" /></label>
        <label>时区<input v-model.trim="prefs.timezone" placeholder="跟随系统，或填 Asia/Shanghai" /></label>
        <label><input type="checkbox" v-model="prefs.learning" />单独显示学习内容</label>
        <button v-if="dirty" class="primary" :disabled="busy" @click="propose({kind:'preferences', preferences:prefs})">预览设置</button>

        <section class="block">
          <h3>QQ Bot <small>{{ !view.qq ? "未绑定" : view.qq.state.online ? "在线" : "未连接" }}</small></h3>
          <p>通过本机 NapCat 私聊查简报，按需开启推送与连续追问。电脑需保持在线。</p>
          <button class="tonal" :disabled="busy || dirty" @click="changeMode('qq')">{{ view.qq ? "管理 QQ 私聊" : "连接 QQ 私聊" }}</button>
        </section>
        <section class="block">
          <h3>RSS 私有订阅 <small>{{ view.rss ? view.rss.listening ? "已开启" : "服务暂停" : "已关闭" }}</small></h3>
          <p>支持 HTTP Basic 的阅读器可使用下面的地址。其他阅读器请选择「获取 RSS」。直连需要电脑保持在线。</p>
          <template v-if="view.rss">
            <p class="warning" v-if="!view.rss.listening">本机端口不可用，请检查占用后重试。</p>
            <p>仅限电脑本机，用户名为 kvba</p>
            <code>http://{{ view.address }}{{ view.rss.path }}</code>
            <p>手机请将下面的路径接到自己的可信 HTTPS 入口，勿转发事件端口。</p>
            <code>{{ view.rss.path }}</code>
            <div class="credential" v-for="c in view.rss.credentials" :key="c.id">
              <span>{{ credentialNames[c.kind] }} {{ c.id.slice(0, 6) }} · {{ new Date(c.issued).toLocaleDateString() }}</span>
              <button class="link danger" :disabled="busy" @click="apply({kind:'revoke',id:c.id})">撤销</button>
            </div>
            <p>撤销会阻止后续拉取，已缓存的内容仍会保留。</p>
          </template>
          <div class="buttons">
            <button class="tonal" :disabled="busy || dirty" @click="propose({kind:'rss'})">{{ view.rss ? "新增凭证" : "预览订阅" }}</button>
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
            <button class="tonal" :disabled="busy || dirty || !root || !folder" @click="propose({ kind:'vault', root, folder })">预览导出</button>
            <button v-if="view.vault?.error" class="link" :disabled="busy" @click="apply({kind:'retry'})">重试</button>
            <button v-if="view.vault" class="link danger" :disabled="busy" @click="apply({kind:'disableVault'})">关闭导出</button>
          </div>
        </section>
      </template>
    </div>
  </section>
</template>

<style scoped>
.link, .feedback, .meta, small { color: var(--secondary); }
.link, label, .filters button { font-size: 13px; }
.briefings { min-height: 0; flex: 1; line-height: 1.6; --muted: color-mix(in srgb, var(--ink) 40%, var(--subtle)); }
.bar, .buttons, .meta, .date-line, .credential, label { display: flex; align-items: center; gap: 10px; }
.bar { padding: 10px 14px; border-bottom: 1px solid var(--divider); }
.bar strong { margin-right: auto; }
.bar select { flex: 1; min-width: 0; text-overflow: ellipsis; }
.handoff-link { font-weight: 650; }
.bar button { flex-shrink: 0; }
.scroll { flex: 1; min-height: 0; overflow: auto; padding: 14px 18px 24px; overflow-wrap: anywhere; }
.link { min-height: 32px; font-weight: 600; }
.link:hover { text-decoration: underline; }
button.tonal { color: var(--ink); }
.danger, .warning { color: var(--error); }
.channel-error { margin: 8px 14px 0; max-height: 5em; overflow: auto; overflow-wrap: anywhere; }
.buttons { flex-wrap: wrap; margin-top: 12px; gap: 8px 16px; }
input:not([type="checkbox"]), select {
  font: inherit; color: inherit; background: var(--surface); border: 1px solid var(--outline);
  border-radius: var(--r-s); min-width: 0; height: 36px; padding: 0 8px; flex: 1;
}
input[type="checkbox"] { accent-color: var(--primary); width: 16px; height: 16px; }
label { margin: 10px 0; }
label input:not([type="checkbox"]) { margin-left: auto; max-width: 75%; }
h2, h3 { font-family: "Microsoft YaHei UI", "PingFang SC", var(--font); line-height: 1.4; }
h2 { font-size: 18px; }
h3 { font-size: 16px; }
.date-line, .meta, .credential { justify-content: space-between; flex-wrap: wrap; }
time, code { font: 12px/1.5 "Cascadia Mono", Consolas, monospace; color: var(--muted); }
time { font-variant-numeric: tabular-nums; }
.filters { display: grid; gap: 4px; margin: 12px 0 4px; padding-bottom: 10px; border-bottom: 1px solid var(--divider); }
.filters > div { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 8px; }
.filters span { color: var(--muted); font-size: 12px; line-height: 32px; }
.choices { display: flex; flex-wrap: wrap; gap: 4px; }
.filters button { min-height: 32px; padding: 5px 10px; font-variant-numeric: tabular-nums; color: var(--ink); border-radius: var(--r-full); }
.filters button:hover { background: var(--tint); }
.filters button[aria-pressed="true"] { background: var(--ink); color: var(--surface); }
.local-pending { display: block; margin-inline: auto; text-decoration: underline; text-underline-offset: 3px; }
article { border-bottom: 1px solid var(--divider); padding: 16px 0 14px 22px; position: relative; }
article:last-child { border-bottom: none; }
article::before { content: ""; position: absolute; top: 20px; left: 0; width: 10px; height: 10px; background: var(--secondary); }
article.pending::before { width: 13px; height: 12px; background: var(--bb-gold); clip-path: polygon(50% 0, 100% 100%, 0 100%); }
article.learning::before { border-radius: 50%; background: var(--primary); }
.meta { font-size: 12px; margin-bottom: 5px; }
.pending .meta { color: var(--tertiary); }
p { margin: 6px 0; }
.digest { white-space: pre-line; }
article p, article h3, code, pre { user-select: text; }
.action b { color: var(--primary); margin-right: 4px; }
details, .block p, .empty p, .notice, .credential, .secret p { font-size: 13px; color: var(--muted); }
.block .warning { color: var(--error); }
summary { cursor: pointer; width: fit-content; }
code { display: block; overflow-wrap: anywhere; }
.empty { padding: 40px 10px; text-align: center; }
.block { margin: 18px 0; padding-top: 16px; border-top: 1px solid var(--divider); }
small { float: right; font-size: 12px; font-weight: 500; padding-top: 2px; }
pre, .secret, .notice {
  white-space: pre-wrap; border-radius: var(--r-s); font: inherit; font-size: 13px; padding: 12px; margin: 10px 0 14px;
  background: color-mix(in srgb, var(--secondary-container) 50%, var(--surface)); color: var(--ink);
}
.secret code { display: inline; }
.secret .copy { order: -1; }
.secret input { width: 100%; }
.secret svg { display: block; width: min(244px,100%); aspect-ratio: 1; margin: 8px auto; background: white; }
@media (max-width: 410px) {
  .bar.reader { flex-wrap: wrap; justify-content: space-between; row-gap: 5px; }
  .bar.reader select { flex-basis: 100%; }
  .scroll { padding: 12px; }
  .bar { padding: 10px; gap: 7px; }
  .filters button { padding-inline: 9px; }
}
</style>
