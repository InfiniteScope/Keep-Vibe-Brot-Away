// Build this component in memory and exercise it with a fake IPC transport.
// No desktop settings, saved ledgers or repositories are read by the browser.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");
const { chromium } = require("playwright");

let browser, js, css;
before(async () => {
  const { build } = await import("vite");
  const { default: vue } = await import("@vitejs/plugin-vue");
  const entry = path.resolve("handoff-fixture.js").replaceAll(path.sep, "/");
  const built = await build({
    configFile: false, logLevel: "error", define: { "process.env.NODE_ENV": JSON.stringify("production") },
    plugins: [vue(), {
      name: "handoff-fixture",
      resolveId: id => id.replaceAll(path.sep, "/") === entry ? entry : undefined,
      load: id => id === entry ? `
        import { createApp, h, ref } from "vue";
        import "./src/styles/tokens.css";
        import HandoffView from "./src/components/HandoffView.vue";
        const key = ref("one");
        window.choose = value => key.value = value;
        createApp({render: () => h(HandoffView, {projectKey: key.value})}).mount("#app");
      ` : undefined,
    }],
    build: { write: false, target: "es2021", lib: { entry, formats: ["iife"], name: "Fixture" } },
  });
  const { output } = Array.isArray(built) ? built[0] : built;
  js = output.find(o => o.type === "chunk").code;
  css = output.find(o => o.fileName.endsWith(".css")).source;
  browser = await chromium.launch({ headless: true, channel: process.env.KVBA_BROWSER || undefined });
});
after(() => browser?.close());

function mockDesktop() {
  const at = 1797206400;
  const evidence = [
    { kind: "document", path: "docs/briefings.md", line: 83, label: "好友可以私信读取简报。" },
    { kind: "implementation", path: "src-tauri/src/briefing/qq/onebot.rs", line: 170, label: "发送前核对收件人。" },
    { kind: "test", path: "src-tauri/src/briefing/qq/tests/boundaries.rs", line: 48, label: "换绑后旧编号失效" },
  ];
  const cap = {
    id: "flow-qq", name: "QQ 私聊读取", purpose: "绑定好友可以私信查看最近简报和详情。",
    input: "好友指令", output: "简报目录或详情", boundary: "需要电脑和机器人在线。", next: "试一次改绑。",
    evidence, facets: { digits: "已定位全角编号处理" }, dependencies: ["NapCat", "OneBot"], needsReview: true,
  };
  const report = {
    projectKey: "one", version: 12, saved: true, updatedAt: at, acknowledgedAt: at - 86400, acknowledgedVersion: 10,
    name: "KVBA", purpose: "跟踪编程助手改了什么，哪些结果还待确认。", linked: true, head: "b4dca29a8378698b48ff2", dirty: false,
    next: "改绑后，核对旧好友的排队请求和目录编号是否失效。",
    coverage: ["实际收件尚未验证。"], comparison: { label: "与第 10 版比较", since: at - 86400, complete: true },
    capabilities: [cap, { ...cap, id: "flow-qq-old", name: "手机简报", purpose: "手机可读取项目里的精选变化。", needsReview: false }],
    changes: [{ kind: "added", title: "新增配对倒计时", detail: "配对码显示剩余时间。", evidence }],
    observations: Array.from({length: 9}, (_,i) => ({
      id: "o" + i, at, title: "操作记录 " + (i+1), detail: "需要额外核对。", scope: "工作区",
      channel: "仅保留在本机", evidence: [{ ...evidence[0], path: "src/模块/" + i + "x".repeat(124) + ".ts" }],
    })),
    scenarios: [{question: "改绑后旧好友还能查详情吗？", fact: "每次访问都核对好友。", risk: "可能收到旧请求。", check: "重发旧编号。"}],
    decisions: [], pending: [{id: "f1", accepted: false, at, title: "npm 测试失败", detail: "原目录还没有通过记录。", next: "在相同目录复查。", evidence}],
    passed: [{ id: "p1", at, label: "Rust 测试", scope: "仓库根目录", limit: "仅本次执行通过。", detail: "仅本次执行通过。", stale: false }],
  };
  const two = { ...report, projectKey: "two", version: 2, name: "独立仓库", purpose: "", head: null, dirty: false, linked: false,
    coverage: [], next: "连接仓库后再确认。", acknowledgedVersion: null, acknowledgedAt: null,
    comparison: { label: "暂无比较起点", since: null, complete: false }, capabilities: [], changes: [], observations: [],
    scenarios: [], pending: [], passed: [], saved: false };
  window.mock = { report, two, calls: [] };
  window.__TAURI_INTERNALS__ = {
    async invoke(name, args) {
      const mock = window.mock, row = args.projectKey === "one" ? report : two;
      mock.calls.push({name, args: structuredClone(args)});
      if (mock.pause === name) {
        mock.pause = null;
        await new Promise(resolve => { mock.resume = resolve; });
      }
      if (mock.conflict) {
        mock.conflict = false;
        row.version++;
        throw "项目已变化，请刷新后重试。";
      }
      if (name === "preview_handoff_analysis") {
        return { ready: !mock.unconfigured, provider: "示例模型（本机模拟）", token: args.includeDocs ? "with-docs" : "basic",
          input: JSON.stringify([{ id: 1, kind: "workflow", text: "生成巡查图" },
            ...(args.includeDocs ? [{ id: 2, kind: "passage", text: "仅支持单日行程。" }] : [])]) };
      }
      if (name === "analyze_handoff") {
        const refs = [{ id: 1, text: "生成巡查图", origin: "docs/trails.md:51" }];
        return { sections: [
          {kind: "current", text: "选取路线后得到巡查图。", refs},
          {kind: "verify", text: "对照一条已知路线和终点。", refs},
        ] };
      }
      if (name === "record_project_decision") {
        if (row.version !== args.version) throw "版本不匹配";
        const { entry } = args;
        row.version++;
        if (entry.supersedes) {
          const prior = row.decisions.find(d => d.id === entry.supersedes);
          prior.active = false;
          if (entry.kind === "withdraw" && prior.kind === "accept")
            row.pending.find(p => p.id === prior.subject).accepted = false;
        }
        row.decisions.unshift({...entry, id: String(row.version), at, version: row.version, active: entry.kind !== "withdraw", stale: false});
        if (entry.kind === "accept") row.pending.find(p => p.id === entry.subject).accepted = true;
      } else if (name === "acknowledge_handoff") {
        row.acknowledgedVersion = args.version;
        row.acknowledgedAt = at;
      } else if (name !== "project_handoff") throw "未预期的 IPC";
      const copy = structuredClone(row);
      if (args.period === "month") copy.comparison = { label: "30 天记录不完整", complete: false, since: null };
      return copy;
    },
  };
}

async function open(t, width = 460, scheme = "light", setup, args) {
  const page = await browser.newPage({viewport: { width, height: 600 }, colorScheme: scheme});
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on("pageerror", e => errors.push(String(e)));
  t.after(async () => { await page.close(); assert.deepEqual(errors, []); });
  await page.setContent('<body class="label-settings"><div id="app" class="stack" style="height:calc(100vh - 106px);margin-top:106px"></div></body>');
  await page.evaluate(mockDesktop);
  if (setup) await page.evaluate(setup, args);
  await page.addStyleTag({content: css});
  await page.addScriptTag({content: js});
  assert.deepEqual(errors, []);
  assert.equal(await page.locator(".handoff").count(), 1, await page.locator("#app").innerText());
  return page;
}
const button = (page, name) => page.getByRole("button", {name, exact: true});
const click = (page, name) => button(page, name).click();
const last = page => page.evaluate(() => window.mock.calls.at(-1));

async function capture(page, name) {
  const folder = process.env.KVBA_UI_EVIDENCE;
  if (folder) await page.screenshot({path: path.join(folder, "handoff-" + name + ".png"), animations: "disabled"});
}

async function fits(page) {
  const over = await page.evaluate(() => [...document.querySelectorAll(".handoff, .reading-scroll, .reading-body, dialog, .receipt, fieldset, .reader-scroll")]
    .filter(el => el.offsetWidth && el.scrollWidth > el.clientWidth+1).map(el => el.className || el.tagName));
  assert.deepEqual(over, []);
}

function scopedChecks() {
  const report = window.mock.report;
  report.reading = { current: true, checks: 1, target: "checks", flow: null, rationale: null, recent: "", net: "新增待确认项".repeat(18) };
  report.next = "npm 测试未通过。先定位第一处报错，区分用例失败和测试未能启动。修复后重跑原命令。";
  report.pending[0].evidence = [
    {kind: "workspace", label: "无关目录", path: "private/workspace", line: null},
    {kind: "execution", label: "npm 测试 · 目录 …/web", path: "", line: null},
  ];
  Object.assign(report.passed[0], {
    label: "npm 测试", scope: "目录 …/desktop", limit: "仅记录该命令成功退出，未核对用例范围。",
    detail: "执行记录详见本地摘要。收口时的提交为 b4dca29a。",
  });
}

for (const [width, scheme] of [[460, "light"], [320, "dark"]]) {
  test("首屏区分跨目录的同名检查，键盘直达失败和通过记录 · " + width + "px", async t => {
    const page = await open(t, width, scheme, scopedChecks);
    const summary = page.getByRole("group", {name: "检查范围"});
    assert.equal(await summary.count(), 1, "首屏缺少检查范围");
    assert.match(await summary.innerText(), /未通过.*npm 测试 · 目录 …\/web/s);
    assert.doesNotMatch(await summary.innerText(), /无关目录|private|执行记录详见/);
    assert.match(await summary.innerText(), /未核对用例范围/);
    assert.match(await summary.innerText(), /目录和参数/);
    const pass = summary.getByRole("button", {name: /1 条通过.*npm 测试.*目录 …\/desktop/});
    assert.equal(await pass.count(), 1);
    const box = await summary.boundingBox(), footer = await page.locator(".receipt").boundingBox();
    assert.ok(box.y >= 106 && box.y + box.height <= footer.y, "首屏应完整看到失败与通过的范围");
    await fits(page);
    await capture(page, "scope-" + scheme);
    const fail = summary.getByRole("button", {name: /1 条未通过.*npm 测试.*目录 …\/web/});
    const next = await page.locator(".next-step").boundingBox();
    assert.ok(next.y >= box.y + box.height && next.y < (await page.locator(".purpose").boundingBox()).y);
    await button(page, "刷新").focus();
    await page.keyboard.press("Tab");
    assert.ok(await fail.evaluate(el => el === document.activeElement));
    await page.keyboard.press("Enter");
    assert.equal(await page.locator("h4:focus").innerText(), "npm 测试失败");
    const method = await page.getByText(/核对方法.*在相同目录复查/).boundingBox();
    assert.ok(method.y >= 106 && method.y + method.height <= footer.y);
    await fail.focus();
    await page.keyboard.press("Tab");
    assert.ok(await pass.evaluate(el => el === document.activeElement));
    await page.keyboard.press("Enter");
    const detail = page.locator("details[open] > summary:focus");
    assert.match(await detail.innerText(), /通过记录（1）/);
    const visible = await page.getByText(/执行记录详见/).boundingBox();
    assert.ok(visible.y >= 106 && visible.y + visible.height <= footer.y, "键盘打开后应能看到记录");
    assert.equal((await last(page)).name, "project_handoff");
    await capture(page, "scope-detail-" + scheme);
  });

  test("接手页 · " + width + "px " + scheme + " · 证据与阅读位置", async t => {
    const page = await open(t, width, scheme);
    assert.match(await page.locator(".handoff header").first().innerText(), /Git 提交.*b4dca29a/s);
    assert.match(await page.locator(".receipt").innerText(), /本机.*不代表批准.*风险/s);
    await button(page, "标记第 12 版已读").waitFor();
    await capture(page, scheme);
    await fits(page);
    await page.locator(".citations summary").first().click();
    await page.getByText("测试定义", {exact:true}).first().waitFor();
    await fits(page);
    await click(page, "查看 1 项变化");
    await click(page, "近 30 天");
    await page.getByText("30 天记录不完整").waitFor();
    await capture(page, scheme + "-changes");
    await click(page, "上次已读后");
    await page.getByText("查看解释", {exact:true}).click();
    await page.getByText("重发旧编号。", {exact:false}).waitFor();
    await page.getByText("查看项目记录", {exact:false}).click();
    await page.getByRole("searchbox").fill("操作记录 7");
    const row = page.locator("article").filter({ hasText: "操作记录 7" });
    await row.locator(".citations summary").click();
    await row.locator("code").waitFor();
    await fits(page);
    assert.ok(await page.evaluate(() => window.mock.calls.every(c => c.name === "project_handoff")));
    await page.evaluate(() => window.mock.report.version++);
    await click(page, "标记第 12 版已读");
    await button(page, "标记第 13 版已读").waitFor();
    assert.deepEqual(await last(page), { name:"acknowledge_handoff",args:{ projectKey:"one",period:"checkpoint",version:12 }});
    await click(page, "标记第 13 版已读");
    assert.ok(await button(page, "第 13 版已读").isDisabled());
    assert.equal(await button(page, "接受当前风险").count(), 1);
    assert.deepEqual(await page.evaluate(() => window.mock.report.decisions), []);
    await page.getByText("npm 测试失败", {exact:true}).waitFor();
  });
}

test("失败行展开被折叠的原记录，保留已接受风险与待确认的不同口径", async t => {
  const page = await open(t, 390, "light", scopedChecks);
  await page.evaluate(() => {
    const {report} = window.mock;
    report.pending[0].accepted = true;
    report.pending.unshift(...Array.from({length:4}, (_,i) => ({
      ...report.pending[0], id:"warning-" + i, title:"静态提醒 " + i, evidence:[], accepted:false,
    })));
  });
  await click(page, "刷新");
  await button(page, "4 项待确认").waitFor();
  assert.equal(await page.getByText("npm 测试失败", {exact:true}).count(), 0);
  await page.getByRole("button", {name:/1 条未通过.*已接受风险/}).click();
  assert.equal(await page.locator("h4:focus").innerText(), "npm 测试失败");
  assert.equal(await button(page,"接受当前风险").count(), 4);
  assert.ok(await page.evaluate(() => window.mock.calls.every(c => c.name === "project_handoff")));
});

test("目录末段和检查名相同也不合并记录，换项目后清除展开的证据", async t => {
  const page = await open(t, 320, "dark", scopedChecks);
  await page.evaluate(() => {
    const {report} = window.mock;
    report.passed[0].scope = "目录 …/web";
    report.passed.push({...report.passed[0], id: "p2"});
    report.reading.checks = 2;
    report.pending[0].evidence.push({...report.pending[0].evidence[1]});
  });
  await click(page, "刷新");
  const summary = page.getByRole("group", {name: "检查范围"});
  assert.match(await summary.innerText(), /2 条未通过.*web.*2 条通过.*web.*目录和参数/s);
  await summary.getByRole("button", {name: /2 条通过/}).click();
  assert.equal(await page.locator("details[open] article.reading-entry").count(), 2);
  assert.equal(await button(page, "接受当前风险").count(), 1);
  await page.evaluate(() => window.choose("two"));
  await page.getByText("独立仓库", {exact:true}).waitFor();
  assert.equal(await summary.count(), 0);
  assert.equal(await page.locator("details[open]").count(), 0);
  assert.doesNotMatch(await page.locator(".handoff").innerText(), /npm 测试|…\/web/);
});

test("编译、历史和已接受风险分开，缺失范围或当前仓库不可读不冒充本次通过", async t => {
  const page = await open(t, 320, "dark", scopedChecks);
  await page.evaluate(() => {
    const {report} = window.mock;
    report.pending[0].accepted = true;
    report.next = "当前风险已有接受理由，检查结果仍按实际执行显示。";
    report.passed.unshift(...Array.from({length: 4}, (_,i) => ({
      ...report.passed[0], id: "old-" + i, stale: true, scope: "执行目录未核实",
    })));
    Object.assign(report.passed.at(-1), {
      label: "测试编译", scope: "目录 …/" + "a".repeat(64), limit: "只编译了测试，未执行用例。",
    });
  });
  await click(page, "刷新");
  const summary = page.getByRole("group", {name: "检查范围"});
  assert.equal(await summary.count(), 1);
  assert.match(await summary.innerText(), /未通过.*web.*已接受风险/s);
  assert.match(await summary.innerText(), /只编译了测试，未执行用例/);
  assert.equal(await summary.getByRole("button", {name: /1 条通过.*测试编译/}).count(), 1);
  const history = summary.getByRole("button", {name: /4 条历史通过.*执行目录未核实/});
  await fits(page);
  await capture(page, "scope-history");
  await history.focus();
  await page.keyboard.press("Space");
  assert.match(await page.locator("details[open] > summary:focus").innerText(), /历史通过记录（4）/);
  assert.equal(await page.locator("details[open]").getByRole("button", {name: "关联能力"}).count(), 0);
  for (const condition of ["dirty", "offline", "unknown", "legacy", "no-head"]) {
    await page.evaluate(condition => {
      const {report} = window.mock;
      report.passed = [{ ...report.passed.at(-1), scope: condition === "legacy" ? undefined : "仓库根目录" }];
      report.dirty = condition === "dirty";
      report.linked = condition !== "offline";
      report.reading.current = condition !== "unknown";
      report.head = condition === "no-head" ? null : "b4dca29a";
    }, condition);
    await click(page, "刷新");
    assert.doesNotMatch(await summary.innerText(), /1 条通过/, condition);
    assert.match(await summary.innerText(), /1 条历史通过.*需重新核对/s, condition);
    assert.equal(await button(page, "关联能力").count(), 0);
    await fits(page);
  }
});

test("首次接手区分提交和净变化，切换项目时清除展开的历史", async t => {
  const page = await open(t, 320, "dark", () => {
    const report = window.mock.report;
    const cap = report.capabilities[0];
    report.purpose = "把观测资料整理成潮位日报。";
    report.acknowledgedVersion = null;
    report.acknowledgedAt = null;
    report.capabilities = [
      {...cap, id: "overview", name: "项目用途", purpose: report.purpose},
      {...cap, id: "build", name: "构建项目"},
      {...cap, id: "flow-import", name: "导入观测表", purpose: "批量读取观测记录。"},
    ];
    report.changes = [];
    report.comparison = {label: "尚未标记任何版本已读", since: null, complete: false};
    report.history = {
      note: "最近的本机提交", count: 1,
      groups: [{title: "潮位数据", detail: "补齐缺失日期", commits: [
        {id: "ab34cd56".repeat(5), at: 1797206400, subject: "支持整月导出", paths: ["src/" + "ocean".repeat(50) + ".py"]},
      ]}],
    };
  });
  await page.getByText("导入观测表", {exact:true}).first().waitFor();
  assert.equal(await page.getByText("把观测资料整理成潮位日报。", {exact:true}).count(), 1);
  assert.ok(!await page.getByText("构建项目", {exact:true}).isVisible());
  assert.ok(!await page.getByText("潮位数据", {exact:true}).isVisible());
  await page.getByText("最近工作依据（1 次提交）", {exact:true}).click();
  await page.getByText("潮位数据", {exact:true}).click();
  await page.getByText("支持整月导出", {exact:true}).waitFor();
  await page.getByText("ab34cd56", {exact:true}).waitFor();
  await page.getByText(/src\/ocean/).first().waitFor();
  await fits(page);
  await page.getByText(/技术入口与项目说明/).click();
  await page.getByText("构建项目", {exact:true}).waitFor();
  await page.evaluate(() => window.choose("two"));
  await page.getByText("独立仓库", {exact:true}).waitFor();
  assert.doesNotMatch(await page.locator(".handoff").textContent(), /潮位数据|整月导出|ab34cd56|导入观测表/);
  assert.ok(await page.evaluate(() => window.mock.calls.every(c => c.name === "project_handoff")));
});

test("写入冲突保留草稿，刷新后显式重试，替代关系可追溯", async t => {
  const page = await open(t, 320, "dark");
  await click(page,"记录决策");
  const form = page.getByRole("dialog");
  await form.getByLabel("内容").fill("只允许已绑定好友");
  await form.getByLabel("理由").fill("限制读取范围");
  await form.getByLabel("代价").fill("需要配对");
  await form.getByLabel("适用能力").selectOption("flow-qq");
  await page.evaluate(() => window.mock.conflict = true);
  await click(form, "保存决策");
  await form.getByText("草稿已保留。").waitFor();
  await capture(page, "conflict");
  await fits(page);
  const rect = await form.locator("[role=alert]").boundingBox();
  const controls = await form.locator("footer").boundingBox();
  assert.ok(rect.y + rect.height <= controls.y + 1, "conflict actions must not overlap the submit row");
  await click(form, "刷新当前版本");
  await form.getByText("已刷新", {exact:false}).waitFor();
  assert.equal(await form.getByLabel("内容").inputValue(),"只允许已绑定好友");
  assert.equal(await form.getByLabel("适用能力").inputValue(),"flow-qq");
  await click(form,"保存决策");
  await form.waitFor({state:"hidden"});
  const call = await last(page);
  assert.equal(call.args.version,13);
  assert.deepEqual(call.args.entry, {kind:"decision",text:"只允许已绑定好友",reason:"限制读取范围",cost:"需要配对",capabilityId:"flow-qq",subject:null,supersedes:null});
  await click(page,"更新记录");
  await form.getByLabel("内容").fill("重新核对绑定好友");
  await click(form,"保存决策");
  await form.waitFor({state:"hidden"});
  assert.equal((await last(page)).args.entry.supersedes,"14");
  await page.getByText("已替代的记录", {exact:false}).click();
  await page.getByText("只允许已绑定好友", {exact:true}).waitFor();
});

test("撤回需要新理由，取消不写入，风险仍存在时恢复提醒", async t => {
  const page = await open(t, 320, "dark");
  const form = page.getByRole("dialog");
  await click(page,"接受当前风险");
  await form.getByLabel("理由").fill("临时允许");
  await click(form,"确认接受风险");
  await form.waitFor({state:"hidden"});
  const version = await page.evaluate(() => window.mock.report.version);
  await click(page, "撤回记录");
  assert.equal(await form.getByLabel("理由").inputValue(), "");
  assert.ok(await button(form,"确认撤回记录").isDisabled());
  await click(form,"取消");
  assert.equal(await page.evaluate(() => window.mock.report.version),version);
  await click(page, "撤回记录");
  await form.getByLabel("理由").fill("之前看错了执行范围");
  await fits(page);
  await click(form,"确认撤回记录");
  await form.waitFor({state:"hidden"});
  assert.deepEqual((await last(page)).args.entry, { kind:"withdraw", supersedes:String(version),
    subject:null, capabilityId:null, text:"", cost:"", reason:"之前看错了执行范围" });
  await button(page, "接受当前风险").waitFor();
  await page.getByText("历史记录与撤回理由", {exact:false}).click();
  await page.getByText("之前看错了执行范围", {exact:false}).first().waitFor();
  assert.equal(await button(page, "撤回记录").count(),0);
});

test("关联、接受和合并均需说明理由，分别绑定来源", async t => {
  const page = await open(t);
  const form = page.getByRole("dialog");
  await click(page,"接受当前风险");
  assert.ok(await button(form,"确认接受风险").isDisabled());
  await form.getByLabel("理由").fill("本地验证暂缓");
  await click(form,"确认接受风险");
  await form.waitFor({state:"hidden"});
  assert.equal((await last(page)).args.entry.subject,"f1");
  await page.getByText("通过记录（", {exact:false}).click();
  await click(page,"关联能力");
  await form.getByLabel("适用能力").selectOption("flow-qq");
  await form.getByLabel("理由").fill("校验好友过滤");
  await click(form, "确认关联检查");
  await form.waitFor({state:"hidden"});
  assert.equal((await last(page)).args.entry.subject,"p1");
  await page.getByText("更多信息", {exact:true}).first().click();
  await click(page, "合并线索");
  await form.getByLabel("要合并的线索").selectOption("flow-qq-old");
  await form.getByLabel("理由").fill("重命名");
  await click(form, "确认合并线索");
  await form.waitFor({state:"hidden"});
  assert.equal((await last(page)).args.entry.subject,"flow-qq-old");
  assert.equal((await last(page)).args.entry.capabilityId,"flow-qq");
});

test("断开时仅展示历史通过记录，旧草稿不能再关联到能力", async t => {
  const page = await open(t);
  await page.getByText("通过记录（", {exact:false}).click();
  await click(page, "关联能力");
  const form = page.getByRole("dialog");
  await form.getByLabel("适用能力").selectOption("flow-qq");
  await form.getByLabel("理由").fill("已经检查好友范围");
  await page.evaluate(() => {
    window.mock.conflict = true;
    window.mock.report.linked = false;
  });
  await click(form, "确认关联检查");
  await click(form, "刷新当前版本");
  await form.getByText("请先连接此项目，再关联检查。").waitFor();
  assert.ok(await button(form, "确认关联检查").isDisabled());
  await page.keyboard.press("Escape");
  await form.waitFor({state:"hidden"});
  await page.getByText("Rust 测试", {exact:true}).waitFor();
  assert.equal(await button(page, "关联能力").count(), 0);
  assert.equal((await last(page)).name, "project_handoff");
});

test("更换项目后，延迟读写响应不能带回旧项目", async t => {
  const page = await open(t, 460, "light", () => { window.mock.pause = "project_handoff"; });
  await page.waitForFunction(() => window.mock.resume);
  await page.evaluate(() => window.choose("two"));
  await page.getByText("独立仓库", {exact:true}).waitFor();
  await page.evaluate(() => window.mock.resume());
  assert.ok(await button(page,"标记第 2 版已读").isDisabled());
  assert.ok(await button(page,"记录决策").isDisabled());
  await page.evaluate(() => window.choose("one"));
  await click(page,"记录决策");
  await page.getByLabel("内容").fill("A 的草稿");
  await page.getByLabel("理由").fill("只在 A 可见");
  await page.evaluate(() => { window.mock.pause = "record_project_decision"; window.mock.resume = null; });
  await click(page,"保存决策");
  await page.waitForFunction(() => window.mock.resume);
  await page.evaluate(() => window.choose("two"));
  await page.getByText("独立仓库", {exact:true}).waitFor();
  await page.evaluate(() => window.mock.resume());
  assert.equal(await page.getByRole("dialog").count(),0);
  assert.doesNotMatch(await page.locator("body").innerText(), /A 的草稿|KVBA|已保存在本机/);
});

test("读取失败可重试，记录目标和约束不会隐式确认阅读位置", async t => {
  const page = await open(t, 460, "light", () => { window.mock.conflict = true; });
  await click(page, "重新读取");
  await button(page, "记录决策").focus();
  await page.keyboard.press("Enter");
  const form = page.getByRole("dialog");
  await form.waitFor();
  await page.keyboard.press("Escape");
  await form.waitFor({state:"hidden"});
  assert.ok(await button(page, "记录决策").evaluate(el => document.activeElement === el));
  for (const [kind, label] of [["goal", "目标"], ["constraint", "约束"]]) {
    await click(page, "记录决策");
    await form.getByLabel("类型").selectOption(kind);
    assert.ok(await button(form, "保存" + label).isDisabled());
    await form.getByLabel("内容").fill("  项目" + label + "正文  ");
    await click(form, "保存" + label);
    await form.waitFor({state:"hidden"});
    const {args} = await last(page);
    assert.deepEqual(args.entry, {kind, text:"项目" + label + "正文", reason:"", cost:"", capabilityId:null, subject:null, supersedes:null});
  }
  assert.ok(await page.evaluate(() => window.mock.calls.every(c => c.name !== "acknowledge_handoff")));
});

test("刷新后旧风险已解决，保留原文供参考但禁止转给其他风险", async t => {
  const page = await open(t, 320, "dark");
  await click(page, "接受当前风险");
  const form = page.getByRole("dialog");
  await form.getByLabel("理由").fill("A 项仅在本机使用");
  await page.evaluate(() => {
    window.mock.conflict = true;
    window.mock.report.pending[0].id = "replacement";
  });
  await click(form, "确认接受风险");
  await click(form, "刷新当前版本");
  await form.getByText("这项风险已处理。").waitFor();
  assert.ok(await button(form, "确认接受风险").isDisabled());
  assert.equal(await form.getByLabel("理由").inputValue(), "A 项仅在本机使用");
  assert.equal((await last(page)).name, "project_handoff");
});

test("同一风险编号在重试后仍保留，旧草稿须重新核对本版依据", async t => {
  const page = await open(t, 320, "dark");
  await click(page, "接受当前风险");
  const form = page.getByRole("dialog");
  const submit = button(form, "确认接受风险");
  await form.getByLabel("理由").fill("只在测试环境放行");
  for (const version of [13, 14]) {
    await page.evaluate(v => {
      window.mock.conflict = true;
      window.mock.report.pending[0].evidence = [{ kind: "execution", path: "", line: null, label: "复查记录 " + v }];
    }, version);
    await submit.click();
    await click(form, "刷新当前版本");
    await form.getByText("第 " + version + " 版，仅保存在本机。", { exact: false }).waitFor();
    assert.ok(await submit.isDisabled());
    assert.equal(await form.getByLabel("理由").inputValue(), "只在测试环境放行");
    await form.locator(".citations summary").click();
    await form.getByText("复查记录 " + version, { exact: false }).waitFor();
    const confirmation = form.getByRole("checkbox", { name: "我已核对第 " + version + " 版的风险依据" });
    assert.ok(!await confirmation.isChecked());
    await confirmation.check();
    assert.ok(await submit.isEnabled());
  }
  await submit.click();
  await form.waitFor({state:"hidden"});
  const { args } = await last(page);
  assert.equal(args.version, 14);
  assert.equal(args.entry.subject, "f1");
  assert.equal(args.entry.reason, "只在测试环境放行");
  await fits(page);
});

const preview = async page => {
  await page.locator(".analysis-control summary").click();
  await click(page, "本地预览");
  await page.locator(".analysis-control pre").waitFor();
};

test("模型解读须先预览和明确发送，资料与来源逐段显示，本机未决项仍保留", async t => {
  const page = await open(t, 320, "dark");
  await preview(page);
  assert.deepEqual(await last(page), { name: "preview_handoff_analysis",
    args: {projectKey: "one", version: 12, includeDocs: false} });
  assert.doesNotMatch(await page.locator("pre").innerText(), /单日行程/);
  await click(page, "取消");
  await page.getByRole("checkbox", {name: /另附/}).check();
  await click(page, "本地预览");
  await page.getByText(/仅支持单日行程/).waitFor();
  await fits(page);
  await capture(page, "preview");
  assert.ok(await page.evaluate(() => window.mock.calls.every(c => !["analyze_handoff","acknowledge_handoff","record_project_decision"].includes(c.name))));
  await click(page, "发送并解读");
  await page.getByText("选取路线后得到巡查图。").waitFor();
  assert.deepEqual(await last(page), { name:"analyze_handoff",
    args: {projectKey:"one", version:12, includeDocs:true, token:"with-docs"} });
  await button(page, "1 项待确认").waitFor();
  await page.locator(".interpretation summary").first().click();
  await page.getByText("docs/trails.md:51").first().waitFor();
  await fits(page);
  await click(page, "本地摘要");
  await page.locator(".purpose").waitFor();
  await click(page, "模型解读");
  await click(page, "清除解读");
  assert.equal(await page.locator(".interpretation").count(), 0);
  assert.equal(await page.evaluate(() => window.mock.calls.filter(c => c.name === "analyze_handoff").length), 1);
});

test("模型未配置时可离线检查预览但不能提交，旧快照不提供解读", async t => {
  const page = await open(t, 460, "light", () => { window.mock.unconfigured = true; });
  await preview(page);
  await page.getByText(/填写模型名称/).waitFor();
  assert.equal(await button(page, "发送并解读").count(), 0);
  await page.evaluate(() => { window.mock.report.reading = { current: false, target: "coverage" }; });
  await click(page, "刷新");
  await page.getByText(/尚未核对当前仓库/).waitFor();
  assert.equal(await page.locator(".analysis-control").count(), 0);
  assert.equal(await page.locator(".workflow-index").count(), 0);
  assert.equal(await page.evaluate(() => window.mock.calls.some(c => c.name === "analyze_handoff")), false);
});

test("刷新、切换项目或弃用旧版本后，迟来的解读都不会覆盖当前项目", async t => {
  const page = await open(t);
  for (const task of ["refresh", "switch"]) {
    await preview(page);
    await page.evaluate(() => { window.mock.pause = "analyze_handoff"; window.mock.resume = null; });
    await click(page, "发送并解读");
    await page.waitForFunction(() => window.mock.resume);
    if (task === "refresh") {
      await page.evaluate(() => window.mock.report.version++);
      await click(page, "刷新");
      await button(page, "标记第 13 版已读").waitFor();
    } else {
      await page.evaluate(() => window.choose("two"));
      await page.getByText("独立仓库", {exact:true}).waitFor();
    }
    await page.evaluate(() => { window.mock.resume(); return new Promise(resolve => requestAnimationFrame(() => resolve())); });
    assert.doesNotMatch(await page.locator(".handoff").textContent(), /巡查图|正在请求解读/);
  }
});

test("说明冲突不混入可用流程，保留分歧和原始行号", async t => {
  const page = await open(t, 460, "light", () => {
    const {report} = window.mock;
    report.pending = [];
    report.next = "核对两份导出说明。";
    report.reading = { current:true, target:"capabilities", flow:"flow-conflict", checks:0 };
    const cap = report.capabilities[0];
    report.capabilities = [cap, { ...cap, name:"导出账单", id:"flow-conflict", purpose:"不可擅自采用", output:"错误结果",
      facets:{conflict:"两处分别写着 CSV、ZIP。"}, evidence:[
        {kind:"document", path:"docs/accounts.md", line:31, label:"导出 CSV"},
        {kind:"document", path:"README.md", line:45, label:"导出 ZIP"},
      ] }];
  });
  assert.doesNotMatch(await page.locator(".workflow-index").innerText(), /导出账单/);
  await click(page,"核对操作依据");
  const first = page.locator(".reading-section").first().locator("article").first();
  assert.match(await first.innerText(), /导出账单.*|说明有分歧/);
  assert.doesNotMatch(await first.innerText(), /错误结果|不可擅自采用/);
  await first.locator(".citations summary").click();
  assert.match(await first.innerText(), /accounts.md:31/);
  assert.match(await first.innerText(), /README.md:45/);
  await fits(page);
  await capture(page, "disputed");
});

function shipmentFixture() {
  const report = window.mock.report;
  const path = "docs/warehouse-operations.md";
  const diagram = (steps,messages,lines,nodeIds,group=3) => ({
    channel:"diagram", title:"次日送达", group, steps, messages, nodeIds,
    evidence:lines.map(line=>({kind:"document",path,line,label:"次日送达"})),
  });
  const sites = ["client/ship.ts", "app/" + "verylongdirectory".repeat(7) + "/archive.py"];
  report.name = "仓储调度";
  report.context = {
    routes:[
      diagram(["接收包裹","重量核验","分拨中心","集运车"],["运单","通过","整车"],[3,4,5,8],[1,2,3,4]),
      diagram(["接收包裹","重量核验","退件窗口"],["运单","超重"],[3,4,7],[1,2,5]),
      diagram(["接收包裹","重量核验","上门取件"],["运单","预约"],[12,13],[1,2,6],12),
      { channel:"http", title:"POST /consignments", group:0, steps:sites, messages:["POST /consignments"],
        evidence:sites.map((path,i)=>({kind:"implementation",path,line:i+27,label:"调用"})) },
    ],
    notes:[{subject:"分拨中心",source:{path,line:12,kind:"document",label:"按地区整理车辆与包裹。"}},
      {subject:"退件窗口",source:{path:"docs/other.md",line:38,kind:"document",label:"来自其他文档的同名模块"}}],
    choices:[
      { title:"货运策略", decision:"分拨中心采用整车发运", reason:"减少空驶", cost:"散件等待更久", alternative:"即时发车",
        accepted:true, evidence:[{kind:"document",path:"docs/adr/002.md",line:16,label:"选择"}] },
      { title:"退货规则", decision:"保留退件窗口", reason:"处理超重包裹", cost:"",alternative:"", accepted:false,
        evidence:[{kind:"document",path:"docs/policies.md",line:31,label:"机制"}] },
    ],
  };
}
const contextTab = (page, title) => page.locator(".context-index").getByRole("button", {name:new RegExp(title)});
const reader = page => page.locator(".relationship-reader[open]");
for (const [width,scheme] of [[460,"light"],[320,"dark"]]) {
  test("流程能切换分支、按证据回查取舍和调用 · " + width + "px", async t => {
    const page = await open(t,width,scheme,shipmentFixture);
    const launch = contextTab(page,"业务流程");
    await launch.click();
    const modal=reader(page);
    const path = modal.locator(".route");
    assert.deepEqual(await path.locator(".node").allInnerTexts(),["接收包裹","重量核验","分拨中心","集运车"]);
    assert.match(await path.innerText(),/超重.*退件窗口/);
    assert.match(await path.innerText(),/按地区整理车辆与包裹.*第 12 行/);
    assert.equal(await page.locator(".choice-example").count(), 0, "风险优先");
    assert.doesNotMatch(await path.innerText(),/上门取件|预约/);
    assert.match(await modal.locator(".origin").innerText(),/warehouse-operations.md:3–5, 8/);
    await fits(page);
    await capture(page,"branch-" + scheme);
    await path.getByRole("button",{name:/取舍中也提到 分拨中心/}).click();
    assert.match(await modal.locator(".tradeoff").first().innerText(),/整车发运[\s\S]*减少空驶[\s\S]*即时发车[\s\S]*散件等待更久[\s\S]*002.md:16/);
    assert.match(await modal.locator(".tradeoff").last().innerText(),/没有读到明确说明/);
    await modal.getByRole("button",{name:/回看流程中的 分拨中心/}).click();
    assert.equal(await modal.locator(".selected").innerText(),"分拨中心");
    await path.getByRole("button",{name:/退件窗口/}).click();
    assert.deepEqual(await path.locator(".node").allInnerTexts(),["接收包裹","重量核验","退件窗口"]);
    assert.match(await path.innerText(),/取舍中也提到 退件窗口/);
    assert.doesNotMatch(await path.innerText(),/其他文档/);
    await modal.getByRole("button",{name:"接口调用"}).click();
    const code = await modal.innerText();
    assert.match(code,/POST \/consignments[\s\S]*ship.ts:27[\s\S]*archive.py:28/);
    assert.match(code,/尚不能确认/);
    await fits(page);
    await page.keyboard.press("Escape");
    await modal.waitFor({state:"hidden"});
    assert.ok(await launch.evaluate(el => el.matches(":focus")));
    assert.ok(await page.evaluate(() => window.mock.calls.every(c => c.name === "project_handoff")));
  });
}

test("可沿汇合点找到另一来源，图中同名的其他节点不串线", async t => {
  const page = await open(t,320,"dark",shipmentFixture);
  await page.evaluate(() => {
    const flows = window.mock.report.context.routes;
    const route = flows[0];
    const incoming = { ...route, steps:["港口卸货","分拨中心","集运车"], nodeIds:[6,3,4],
      messages:["海运提单","整车"], evidence:route.evidence.slice(2) };
    flows.push(incoming,
      { ...incoming, steps:["机场卸货","分拨中心","集运车"], nodeIds:[7,8,4], messages:["空运单","整车"] },
      { ...route, steps:["接收包裹","重量核验","异地货柜"], nodeIds:[9,10,11], messages:["运单","其他"] });
  });
  await click(page,"刷新");
  await contextTab(page,"业务流程").click();
  const modal = reader(page), route = modal.locator(".route");
  assert.match(await route.innerText(),/其他来源[\s\S]*港口卸货.*海运提单/);
  assert.match(await route.innerText(),/分拨中心（路径 5）/);
  assert.doesNotMatch(await route.innerText(),/机场卸货|异地货柜/);
  await route.getByRole("button",{name:/港口卸货/}).click();
  assert.equal(await modal.locator(".selected").innerText(),"港口卸货");
  assert.deepEqual(await route.locator(".node").allInnerTexts(),["港口卸货","分拨中心","集运车"]);
  await fits(page);
  await capture(page,"incoming-dark");
  await route.getByRole("button",{name:/重量核验/}).click();
  assert.equal(await modal.locator(".selected").innerText(),"重量核验");
  assert.equal(await route.locator(".node").first().innerText(),"接收包裹");
  assert.ok(await page.evaluate(() => window.mock.calls.every(c => c.name === "project_handoff")));
});

test("没有节点编号的旧路径能阅读，不从显示名称推断分支", async t => {
  const page=await open(t,460,"light",shipmentFixture);
  await page.evaluate(()=>{
    const c=window.mock.report.context;
    for (const r of c.routes) delete r.nodeIds;
    c.choices[0].evidence[0].label="背景";
    c.choices[1].reason="";
    c.choices[1].cost="等待增加";
  });
  await click(page,"刷新");
  await contextTab(page,"业务流程").click();
  const modal=reader(page);
  assert.equal(await modal.locator(".branches").count(),0);
  await modal.locator("select").selectOption("1");
  assert.equal(await modal.locator(".node").last().innerText(),"退件窗口");
  await modal.getByRole("button",{name:"设计取舍"}).click();
  assert.match(await modal.locator(".tradeoff").first().innerText(),/背景[\s\S]+减少空驶/);
  assert.match(await modal.locator(".tradeoff").nth(1).innerText(),/理由\s*没有读到明确说明[\s\S]+等待增加/);
});

test("旧记录显式标注，个人判断只保留有效项，切换项目关掉旧资料", async t => {
  const page=await open(t,390,"dark",shipmentFixture);
  await page.evaluate(()=>{
    const row=window.mock.report;
    row.linked=false;
    const d={kind:"decision",active:true,at:row.updatedAt,text:"跨区调拨要二次核对",reason:"地址可能有误",cost:"调拨更慢",stale:false};
    row.decisions=[d,{...d,text:"已撤旧计划",active:false},{...d,text:"失效的方案",stale:true}];
  });
  await click(page,"刷新");
  await contextTab(page,"设计取舍").click();
  const view=reader(page);
  assert.match(await view.innerText(),/尚未核对当前仓库/);
  assert.match(await view.locator(".tradeoff").first().innerText(),/我的决策[\s\S]+跨区调拨/);
  assert.doesNotMatch(await view.innerText(),/已撤旧计划|失效的方案/);
  await page.evaluate(()=>{ window.mock.two.name="分馆"; window.choose("two"); });
  await page.getByRole("heading",{name:"分馆"}).waitFor();
  assert.equal(await page.locator(".relationship-reader").count(),0);
  assert.equal(await page.locator(".context-index").count(),0);
});

test("首屏取舍可回查，流程建议能复位到指定路径，记录须本人填写",async t=>{
  const page=await open(t,460,"light",shipmentFixture);
  await page.evaluate(()=>{
    const row=window.mock.report;
    row.pending=[]; row.changes=[]; row.capabilities=[];
    row.reading={current:true,checks:0,flow:null,target:"relationships",recent:"",net:"",rationale:null};
    row.purpose="自动处理分拨中心当日的业务。各地点的营业范围和时间均可从站点管理设置中查询。";
  });
  await click(page,"刷新");
  assert.match(await page.locator(".choice-example").innerText(),/整车发运[\s\S]+减少空驶[\s\S]+散件等待更久/);
  await click(page,"完整说明");
  assert.match(await page.locator(".purpose").innerText(),/营业范围/);
  await click(page,"文档取舍");
  const modal=reader(page);
  await modal.getByRole("button",{name:"业务流程"}).click();
  await modal.locator("select").selectOption("1");
  assert.match(await modal.locator(".node").last().innerText(),/退件窗口/);
  await page.keyboard.press("Escape");
  await click(page,"查看项目依据");
  assert.match(await modal.locator(".node").last().innerText(),/集运车/);
  await modal.getByRole("button",{name:"设计取舍"}).click();
  await click(page,"记录我的判断");
  await page.locator("dialog[open] form").waitFor();
  assert.ok(await page.locator("dialog[open] textarea").evaluateAll(fields => fields.length>0 && fields.every(f=>!f.value)));
  await click(page,"取消");
  assert.ok(await page.evaluate(() => window.mock.calls.every(c => c.name === "project_handoff")));
});

if (process.env.KVBA_UI_CHECKOUT) {
  const data = JSON.parse(require("node:fs").readFileSync(process.env.KVBA_UI_CHECKOUT,"utf8"));
  for (const [width, scheme] of [[460,"light"],[320,"dark"]]) {
    test("本机隔离的实际项目投影 · " + width + "px", async t => {
      const page = await open(t, width, scheme, view => {
        Object.assign(window.mock.report, view, {projectKey:"one"});
      }, data);
      await page.getByRole("heading",{name:data.name, exact:true}).waitFor();
      await fits(page);
      await capture(page,"checkout-" + scheme);
      const top = await page.locator(".next-step h3").boundingBox();
      const footer = await page.locator(".receipt").boundingBox();
      assert.ok(top.y + top.height < footer.y, "首屏应看见下一步");
      const current = data.passed.find(pass => pass.scope && !pass.stale);
      if (current && data.linked && data.reading?.current !== false && data.head && !data.dirty) {
        const summary = page.getByRole("group", {name: "检查范围"});
        const text = await summary.innerText();
        assert.ok(text.includes(current.label) && text.includes(current.scope));
        if (current.limit) assert.ok(text.includes(current.limit));
      }
      if (data.pending.some(issue => !issue.accepted)) {
        const jump = await page.getByRole("button", {name: /项待确认$/}).boundingBox();
        assert.ok(jump.y + jump.height < footer.y, "待确认按钮不能被已读区遮挡");
      }
      if (data.context) {
        for (const [tab, selector, shot] of [["业务流程",".route .node","route"],["设计取舍",".tradeoff","choice"],["接口调用",".call","code"]]) {
          const launch = contextTab(page,tab);
          if (!(await launch.count())) continue;
          await launch.click();
          const modal = reader(page);
          await modal.locator(selector).first().waitFor();
          await fits(page);
          await capture(page,shot + "-" + scheme);
          await modal.getByRole("button",{name:"关闭"}).click();
        }
      }
      await page.locator(".workflow-index").click();
      await fits(page);
      await capture(page,"workflows-" + scheme);
      assert.ok(await page.evaluate(() => window.mock.calls.every(c => c.name === "project_handoff")));
    });
  }
}
