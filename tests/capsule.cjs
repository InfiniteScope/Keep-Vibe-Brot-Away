// Run after npm run build, with Playwright available to Node. The browser
// only sees the local build and this fake IPC transport, never real settings.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");
const { chromium } = require("playwright");

// Reuse only the process. Each view owns a separate browser context.
let browser;
before(async () => {
  browser = await chromium.launch({ headless: true, channel: process.env.KVBA_BROWSER || undefined });
});
after(async () => browser?.close());

async function capture(page, scheme, name) {
  const out = process.env.KVBA_UI_EVIDENCE;
  if (out) await page.screenshot({path: path.join(out, "desktop-" + name + "-" + scheme + ".png"), animations:"disabled"});
}

function mockDesktop({ label, queue }) {
  const callbacks = [], listeners = new Map();
  const project = "C:\\dev\\TestProject";
  const now = Math.floor(Date.now() / 1000);
  const session = linked => ({ linked, phase: "active", startedAt: now - 90, lastActivityAt: now });
  const stats = {
    codexProject: project, codexAllSessions: true, codexShowNames: false,
    codex: { phase: "active", lastActivityAt: now, sessions: [session(true), session(false)], recent: [] },
    total: { cardsCreated: 0, answers: 0, unsatisfied: 0 },
  };
  window.mock = {
    stats, queue, writes: [],
    review: {fileCount: 5, comparedTo: null, items: [
      { kind: "display", title: "会话列表可以直接显示项目文件夹名",
        impact: "同时跑两个项目时，可以看出哪一个还在工作。其他项目只显示状态，不会生成变更卡。",
        check: "在设置里切换「显示这些项目的文件夹名」。另一个项目应在文件夹名和「其他目录」之间切换，当前项目不变。",
        sources: [{path: "src/components/SettingsView.vue", line: 220, detail: "显示名称的开关"}] },
      { kind: "dependency", title: "更新依赖 Vue", impact: "构建时要检查依赖。", check: "检查依赖版本。",
        sources: [{path: "package.json", line: 1, detail: "Vue 依赖"}] }
    ]},
    fire: async (event, payload) => {
      for (const id of listeners.get(event) ?? []) await callbacks[id]({ event, payload });
    },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener: (event, id) => listeners.get(event)?.delete(id),
  };
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label }, currentWebview: { label } },
    transformCallback: cb => callbacks.push(cb) - 1,
    invoke: async (cmd, args) => {
      switch (cmd) {
        case "plugin:event|listen":
          if (!/^[\w/:-]+$/.test(args.event)) throw Error("Invalid Tauri event");
          if (!listeners.has(args.event)) listeners.set(args.event, new Set());
          listeners.get(args.event).add(args.handler);
          return args.handler;
        case "stats_info": return structuredClone(stats);
        case "settings_get": return { provider: "openai", dailyBudget: 80, paused: false };
        case "briefing_projects": return { active: "0123456789abcdef", projects: { "0123456789abcdef": "TestProject" } };
        case "briefing_view": return {
          key: args.key, today: "2026-12-14", items: [], selected: [], next: null, rss: null, vault: null,
          preferences: { alias: "示例", timezone: "", learning: false },
        };
        case "briefing_preview": return { ...args.proposal.preferences, count: 0, token: "preview", rss: null, vault: null };
        case "briefing_apply": window.mock.writes.push([cmd, args]); return { password: null };
        case "secrets_test": return [];
        case "endpoint_info": return { port: 0 };
        case "queue_listen": return structuredClone(window.mock.queue);
        case "review_worktree":
          if (window.mock.gitError) throw "无法完整读取当前仓库的变更。";
          return structuredClone(window.mock.review);
        case "queue_mark_read":
          window.mock.writes.push([cmd, args]);
          window.mock.queue = window.mock.queue.filter(card => card.id !== args.cardId);
          return;
        case "codex_set_project":
          stats.codexAllSessions = args.showAll;
          stats.codexShowNames = args.showNames;
          stats.codex.sessions = args.showAll ? [session(true), session(false)] : [session(true)];
          if (args.showNames) stats.codex.sessions[1].projectName = "OtherApp";
          window.mock.writes.push([cmd, args]);
          return;
        case "queue_answer":
        case "queue_dismiss":
        case "queue_mute_theme":
          window.mock.writes.push([cmd, args]);
          return {};
        default: return null;
      }
    },
  };
}

async function openView(t, label, colorScheme, errors, queue = []) {
  const [width, height] = { "capsule-panel": [344, 452], settings: [460, 600], "capsule-dot": [48, 48] }[label];
  const page = await browser.newPage({ viewport: { width, height }, locale: "zh-CN", colorScheme });
  t.after(() => page.close());
  if (process.env.KVBA_UI_EVIDENCE) await page.clock.setFixedTime(new Date("2026-12-18T05:03:00Z"));
  page.on("pageerror", e => errors.push(e.message));
  page.setDefaultTimeout(5000);
  await page.route("**/*", route => {
    const asset = new URL(route.request().url()).pathname.slice(1) || "index.html";
    if (!/^(index\.html|assets\/index-[\w-]+\.(js|css))$/.test(asset)) return route.abort();
    return route.fulfill({ path: path.join(process.env.KVBA_TEST_DIST || path.join(__dirname, "../dist"), asset) });
  });
  await page.addInitScript(mockDesktop, { label, queue });
  await page.goto("http://kvba.test/");
  return page;
}

// The optional fixture is the exact Rust handoff response. Production assets
// run in an isolated desktop with an intentionally different active project.
async function handoffDesktop(t, scheme, errors) {
  const page = await openView(t, "settings", scheme, errors);
  await page.getByText("暂停提问").waitFor();
  const file = process.env.KVBA_TEST_HANDOFF;
  const payload = file ? JSON.parse(require("node:fs").readFileSync(file, "utf8")) : {
    projectKey:"0123456789abcdef", version:12, acknowledgedVersion:10, acknowledgedAt:1797336000,
    name:"潮位观测", purpose:"整理每天的潮位记录，交给值班员复查。", saved:true, linked:true,
    updatedAt:1797573600, head:"12345678".repeat(5), dirty:false,
    next:"核对潮位导入时缺少日期的记录，确认导出清单会标出异常。",
    comparison:{label:"对比第 10 版至第 12 版。", since:1797336000, complete:true},
    capabilities:[{id:"daily", name:"导入潮位", purpose:"按日期整理潮位数据。",
      input:"测站记录", output:"每日清单", boundary:"只读取本站数据", next:"核对缺失日期",
      dependencies:[], facets:{}, needsReview:false, evidence:[
        {kind:"implementation",path:"src/observations.ts",line:23,label:"整理每天的记录"},
      ]}],
    changes:[{kind:"changed",title:"导入潮位",detail:"新增缺失日期的检查。",evidence:[]}],
    pending:[{id:"p",title:"缺少日期的记录仍未核对",detail:"尚无匹配的通过记录。",next:"重新检查导出清单。",accepted:false,evidence:[],at:1797573600}],
    coverage:[], decisions:[], passed:[], observations:[], scenarios:[],
  };
  assert.equal(payload.projectKey, "0123456789abcdef");
  const other = "fedcba9876543210";
  await page.evaluate(({payload, other}) => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    const mock = window.mock, linked = payload.projectKey, initialVersion = payload.version;
    mock.launch = () => mock.fire("settings:handoff");
    mock.calls = [];
    mock.linked = linked;
    // Capture any background reads the old channel page may have left running.
    const interval = window.setInterval;
    window.setInterval = (fn, ms, ...args) => interval(fn, [1200,4500].includes(ms) ? 75 : ms, ...args);
    bridge.invoke = async (cmd, args) => {
      if (/^(briefing_|project_handoff|acknowledge_handoff|record_project_decision)/.test(cmd)) mock.calls.push([cmd,args]);
      if (cmd === "briefing_projects") return { linked:mock.linked, active:other, projects:{[other]:"旧项目",[linked]:payload.name} };
      if (cmd === "project_handoff") {
        if (args.projectKey === other) return {...payload, projectKey:other, linked:false, name:"旧项目", decisions:[]};
        return structuredClone(payload);
      }
      if (cmd === "acknowledge_handoff") {
        payload.acknowledgedVersion = args.version;
        payload.acknowledgedAt = 1797573700;
        if (args.version === initialVersion) payload.version++;
        return structuredClone(payload);
      }
      if (cmd === "briefing_view") {
        if (mock.wait) await new Promise(resolve => { mock.release = resolve; });
        if (mock.fail) throw "渠道信息暂时不可用";
        return { ...await prior(cmd, args),
          preferences:{alias:args.key === linked ? "当前简报" : "旧简报", timezone:"", learning:false},
          vault:{root:"C:/Notes",folder:"KVBA",remaining:1,error:null},
          qq:{destination:"已绑定的测试账号",state:{online:true,error:null,receivedAt:null,repliedAt:null}},
        };
      }
      return prior(cmd,args);
    };
  }, {payload,other});
  const click = name => page.getByRole("button", {name,exact:true}).click();
  const calls = () => page.evaluate(() => window.mock.calls);
  const check = async selector => {
    const overflow = await page.locator(selector).evaluateAll(nodes => nodes.flatMap(n =>
      n.scrollWidth > n.clientWidth + 1 ? [n.className] : []
    ));
    assert.deepEqual(overflow, []);
    assert.ok(await page.locator(".bar select").evaluate(n => n.clientWidth >= 120));
  };
  return { page, click, payload, other, calls, check };
}

// Delay exactly one IPC reply so a user action can land between the request
// and its continuation without relying on timers or a slow machine.
async function holdReply(page, command, slot = "releaseReply") {
  await page.evaluate(({command, slot}) => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    window.mock[slot] = undefined;
    bridge.invoke = async (cmd, args) => {
      if (cmd === command) {
        bridge.invoke = prior;
        await new Promise(resolve => { window.mock[slot] = resolve; });
      }
      return prior(cmd, args);
    };
  }, {command, slot});
  return () => page.evaluate(slot => window.mock[slot](), slot);
}

test("接手快捷键等待项目列表时开始编辑，迟到的列表不能切走项目或丢弃草稿", async t => {
  const errors = [];
  const { page, payload, other, click, calls } = await handoffDesktop(t, "light", errors);
  await page.evaluate(() => window.mock.launch());
  await page.locator(".handoff h2").first().waitFor();
  const release = await holdReply(page, "briefing_projects");
  await page.evaluate(other => {
    window.mock.linked = other;
    window.mock.opening = window.mock.launch();
  }, other);
  await page.waitForFunction(() => !!window.mock.releaseReply);
  await click("记录决策");
  const body = page.getByLabel("内容", {exact:true});
  await body.fill("新建中的决定");
  await release();
  await page.evaluate(() => window.mock.opening);
  assert.equal(await page.locator(".bar select").inputValue(), payload.projectKey);
  assert.equal(await body.inputValue(), "新建中的决定");
  assert.ok((await calls()).every(([, args]) => !args?.projectKey || args.projectKey === payload.projectKey));
  await click("取消");
  await page.evaluate(() => window.mock.launch());
  await page.getByRole("heading", {name:"旧项目",exact:true}).waitFor();
  assert.deepEqual(errors, []);
});

test("接手页等待初次快照时收到 QQ 入口，读取结束后仍会打开", async t => {
  const errors = [];
  const { page, calls } = await handoffDesktop(t, "dark", errors);
  const release = await holdReply(page, "project_handoff");
  await page.evaluate(() => window.mock.launch());
  await page.waitForFunction(() => !!window.mock.releaseReply);
  await page.evaluate(() => window.mock.fire("settings:qqbot"));
  assert.ok(!(await calls()).some(([cmd]) => cmd === "briefing_view"));
  await release();
  await page.getByRole("heading", {name:"QQ 私聊",exact:true}).waitFor();
  await page.getByText("已绑定的测试账号").waitFor();
  assert.deepEqual(errors, []);
});

test("初次 QQ 入口等待简报时改点接手，只有再点 QQ 才会为接手项目启动配对", async t => {
  const errors = [];
  const { page, calls, other, payload } = await handoffDesktop(t, "light", errors);
  await page.evaluate(() => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    bridge.invoke = async (cmd, args) => {
      const reply = await prior(cmd, args);
      if (cmd === "briefing_view") return { ...reply, qq:null, vault:null };
      if (cmd === "briefing_qq" && args.action.kind === "start")
        return { ticket:"sample", bot:"0000", code:"KVBA 00000000", ttlSeconds:300 };
      return reply;
    };
  });
  const release = await holdReply(page, "briefing_view");
  await page.evaluate(() => window.mock.fire("settings:qqbot"));
  await page.waitForFunction(() => !!window.mock.releaseReply);
  assert.equal(await page.locator(".bar select").inputValue(), other);
  await page.evaluate(() => window.mock.launch());
  await release();
  await page.waitForFunction(() => window.mock.calls.some(([cmd]) => cmd === "project_handoff"));
  const history = await calls();
  assert.deepEqual(history.filter(([cmd]) => cmd === "briefing_qq"), []);
  assert.deepEqual(history.filter(([cmd]) => cmd === "briefing_view").map(([,args]) => args.key), [other]);
  await page.getByRole("heading", { name:payload.name, exact:true }).waitFor();
  assert.equal(await page.locator(".bar select").inputValue(), payload.projectKey);
  // A fresh QQ shortcut can still start pairing for this same project.
  await page.evaluate(() => window.mock.fire("settings:qqbot"));
  await page.getByRole("timer").waitFor();
  const starts = (await calls()).filter(([cmd, args]) => cmd === "briefing_qq" && args.action.kind === "start");
  assert.deepEqual(starts.map(([,args]) => args.key), [payload.projectKey]);
  assert.deepEqual(errors, []);
});

test("首次没有项目时再次打开 QQ，重新查找项目且只启动一次配对", async t => {
  const errors = [];
  const page = await openView(t, "settings", "light", errors);
  await page.getByText("暂停提问").waitFor();
  await page.evaluate(async () => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke, mock = window.mock;
    mock.stats.codexProject = null;
    mock.calls = [];
    bridge.invoke = async (cmd, args) => {
      if (cmd === "briefing_projects") {
        mock.calls.push("projects");
        if (!mock.arrived) return { active:null, linked:null, projects:{} };
      }
      if (cmd === "briefing_qq" && args.action.kind === "start") {
        mock.calls.push(args.key);
        return { ticket:"sample", bot:"0000", code:"KVBA 00000000", ttlSeconds:300 };
      }
      return prior(cmd, args);
    };
    await mock.fire("settings:qqbot");
  });
  await page.getByText("还没有项目记录", {exact:true}).waitFor();
  assert.deepEqual(await page.evaluate(() => window.mock.calls), ["projects"]);
  await page.evaluate(async () => {
    window.mock.arrived = true;
    window.dispatchEvent(new Event("focus"));
    await window.mock.fire("settings:qqbot");
  });
  assert.equal(await page.evaluate(() => window.mock.calls.filter(c => c === "projects").length), 2);
  await page.getByRole("timer").waitFor();
  assert.deepEqual(await page.evaluate(() => window.mock.calls), ["projects", "projects", "0123456789abcdef"]);
  assert.deepEqual(errors, []);
});

test("接手入口从胶囊直达已接入项目，重复打开保留草稿，确认只提交正在阅读的版本", async t => {
  const errors = [];
  const { page, click, payload, other, calls, check } = await handoffDesktop(t, "light", errors);
  const panel = await openView(t, "capsule-panel", "light", errors);
  await panel.exposeFunction("showSettings", section => page.evaluate(name => window.mock.fire("settings:" + name), section));
  await panel.evaluate(() => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    bridge.invoke = async (cmd,args) => {
      if (cmd === "settings_open") { window.mock.writes.push([cmd,args]); return window.showSettings(args.section); }
      if (cmd === "panel_close") window.mock.writes.push([cmd]);
      return prior(cmd,args);
    };
  });
  const launch = panel.getByRole("button", {name:"接手",exact:true});
  await launch.waitFor();
  assert.match(await launch.getAttribute("title"), /已接入项目.*不中断/);
  await capture(panel,"light","handoff-entry");
  assert.ok(await panel.locator(".panel-head,.head-actions").evaluateAll(nodes =>
    nodes.length === 2 && nodes.every(n => n.scrollWidth <= n.clientWidth + 1)));
  await launch.click();
  await page.locator(".handoff h2").first().waitFor();
  await panel.waitForFunction(() => window.mock.writes.length >= 2);
  assert.deepEqual(await panel.evaluate(() => window.mock.writes),[["settings_open",{section:"handoff"}],["panel_close"]]);
  assert.equal(await page.getByLabel("选择项目").inputValue(),payload.projectKey);
  assert.equal(await page.locator(".handoff h2").first().textContent(),payload.name);
  assert.deepEqual((await calls()).map(([cmd])=>cmd),["briefing_projects","project_handoff"]);
  await check(".settings,.bar,.briefings,.handoff,.reading-scroll,.receipt");
  await capture(page,"light","handoff");

  await click("记录决策");
  const body = page.getByLabel("内容",{exact:true});
  await body.fill("保留这段本机草稿");
  await page.evaluate(async other => {
    window.mock.linked = other;
    await window.mock.launch();
    await window.mock.fire("settings:qqbot");
    await window.mock.fire("settings:codex");
  }, other);
  assert.equal(await body.inputValue(),"保留这段本机草稿");
  assert.equal(await page.locator(".bar select").inputValue(),payload.projectKey);
  await click("取消");
  await page.evaluate(() => window.mock.launch());
  await page.getByRole("heading",{name:"旧项目",exact:true}).waitFor();
  await page.getByLabel("选择项目").selectOption(payload.projectKey);
  await page.locator(".handoff h2").first().waitFor();
  await click("近 30 天");
  await page.locator(".period button[aria-pressed='true']").filter({hasText:"近 30 天"}).waitFor();
  if (payload.acknowledgedVersion !== payload.version) {
    await click("标记第 " + payload.version + " 版已读");
    await page.getByText(/阅读期间有新变化/).waitFor();
    assert.deepEqual((await calls()).at(-1),["acknowledge_handoff",{
      projectKey:payload.projectKey, period:"month", version:payload.version,
    }]);
    await click("标记第 " + (payload.version+1) + " 版已读");
    const read = page.getByRole("button",{name:"第 " + (payload.version+1) + " 版已读", exact:true});
    await read.waitFor();
    assert.ok(await read.isDisabled());
    assert.deepEqual((await calls()).at(-1),["acknowledge_handoff",{
      projectKey:payload.projectKey, period:"month", version:payload.version + 1,
    }]);
  }
  assert.ok((await calls()).every(([cmd])=>["briefing_projects","project_handoff","acknowledge_handoff"].includes(cmd)));
  assert.deepEqual(errors,[]);
});

test("接手页按需读取渠道，窄屏切换项目和 QQ 入口，处理中不遗漏再次打开", async t => {
  const errors = [];
  const { page, click, payload, other, calls, check } = await handoffDesktop(t,"dark",errors);
  await page.setViewportSize({width:320,height:600});
  await page.getByRole("tab",{name:"项目简报"}).click();
  const heading = () => page.locator(".handoff h2").first().waitFor();
  await heading();
  await check(".settings,.bar,.briefings,.handoff,.reading-scroll,.receipt");
  await capture(page,"dark","handoff");
  assert.deepEqual((await calls()).map(([cmd])=>cmd),["briefing_projects","project_handoff"]);
  await page.evaluate(() => {window.mock.fail = true;});
  await click("管理渠道");
  await page.getByText("渠道信息暂时不可用").waitFor();
  await heading();
  await page.evaluate(() => {window.mock.fail = false;});
  await click("管理渠道");
  await page.getByText("阅读设置",{exact:true}).waitFor();
  await click("返回阅读");
  await page.getByRole("heading",{name:"当前简报"}).waitFor();
  await check(".settings,.bar,.briefings,.scroll");
  await capture(page,"dark","handoff-briefings");
  await page.getByLabel("选择项目").selectOption(other);
  await page.getByRole("heading",{name:"旧简报"}).waitFor();
  await click("接手");
  await heading();
  assert.equal(await page.getByLabel("选择项目").inputValue(),other);
  await page.evaluate(() => {window.mock.calls.length = 0; window.dispatchEvent(new Event("focus"));});
  await page.waitForTimeout(220);
  assert.deepEqual(await calls(),[]);
  await page.evaluate(() => window.mock.launch());
  await page.waitForFunction(k => document.querySelector(".bar select").value === k,payload.projectKey);
  await heading();
  await page.evaluate(() => window.mock.fire("settings:qqbot"));
  await page.getByRole("heading",{name:"QQ 私聊"}).waitFor();
  await page.getByText("已绑定的测试账号").waitFor();
  await click("返回阅读");
  await page.evaluate(() => {window.mock.wait = true;});
  await click("刷新");
  await page.waitForFunction(() => !!window.mock.release);
  await page.evaluate(async () => {
    await window.mock.launch();
    window.mock.wait = false;
    window.mock.release();
  });
  await heading();
  await click("看简报");
  await page.getByRole("heading",{name:"当前简报"}).waitFor();
  assert.ok((await calls()).every(([cmd])=>["briefing_projects","project_handoff","briefing_view"].includes(cmd)));
  await page.evaluate(async () => {
    window.mock.calls.length = 0;
    window.dispatchEvent(new Event("focus"));
    await window.mock.launch();
  });
  await heading();
  await page.waitForTimeout(220);
  assert.deepEqual((await calls()).map(([cmd])=>cmd),["briefing_projects","project_handoff"]);
  assert.deepEqual(errors,[]);
});

for (const scheme of ["light", "dark"]) {
  test("尚未写入的 Codex 事件在暂停时仍有提醒，重试成功后清除 · " + scheme, async t => {
    const errors = [];
    const title = "2 条 Codex 事件尚未保存";
    const pending = async (page, count) => page.evaluate(async count => {
      const { stats } = window.mock;
      stats.codex = { phase: count ? "unavailable" : "waiting", sessions: [], recent: [], lastActivityAt: null };
      stats.codexPending = count;
      stats.paused = true;
      await window.mock.fire("activity:changed");
    }, count);
    const panel = await openView(t, "capsule-panel", scheme, errors);
    await panel.getByText("2 个会话进行中").waitFor();
    await pending(panel, 2);
    await panel.getByText(title).waitFor();
    await panel.getByText(/保持连接会自动重试/).waitFor();
    assert.doesNotMatch(await panel.locator(".empty").innerText(), /已暂停|其他目录/);
    assert.ok(await panel.locator(".empty").evaluate(el => el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight));
    await capture(panel, scheme, "codex-pending");
    await pending(panel, 0);
    await panel.getByText("等待 Codex 回合").waitFor();
    await panel.getByText(/提问已暂停/).waitFor();
    assert.equal(await panel.getByText(title).count(), 0);

    const settings = await openView(t, "settings", scheme, errors);
    await settings.getByText("2 个会话进行中").waitFor();
    await pending(settings, 2);
    await settings.getByText(title).waitFor();
    await settings.getByText(/断开或退出会丢失这些事件/).waitFor();
    await capture(settings, scheme, "settings-pending");
    await pending(settings, 0);
    await settings.getByText("等待 Codex 回合").waitFor();
    assert.equal(await settings.getByText(/保持连接会自动重试/).count(), 0);
    const dot = await openView(t, "capsule-dot", scheme, errors);
    await dot.locator(".kvba-dot.live").waitFor();
    await pending(dot, 2);
    await dot.locator(".kvba-dot:not(.live)").waitFor();
    assert.equal(await dot.locator(".kvba-dot").getAttribute("title"), title);
    await pending(dot, 0);
    await dot.locator(".kvba-dot[title='KVBA 项目伴读']").waitFor();
    assert.deepEqual(errors, []);
  });

  test("主会话名称、精简面板入口、新卡展开和返回队列选卡 · " + scheme, async t => {
    const errors = [];
    const panel = await openView(t, "capsule-panel", scheme, errors);
    const click = name => panel.getByRole("button", { name, exact: true }).click();
    await panel.getByText("2 个会话进行中").waitFor();
    await panel.getByText("队列 0/3").waitFor();
    await panel.getByText("其他目录", { exact: true }).waitFor();
    await panel.evaluate(async () => {
      window.mock.stats.codexShowNames = true;
      window.mock.stats.codex.sessions[1].projectName = "OtherApp";
      await window.mock.fire("activity:changed");
    });
    await panel.getByText("OtherApp", { exact: true }).waitFor();
    const scopes = panel.locator(".sessions strong .session-scope");
    assert.deepEqual(await scopes.allTextContents(), ["当前仓库", "仅状态"]);
    await capture(panel, scheme, "sessions");
    assert.equal(await panel.locator(".sessions").getByText("其他目录").count(), 0);
    assert.equal(await panel.locator(".sessions li.active").count(), 2);
    assert.doesNotMatch(await panel.locator(".panel").innerHTML(), /C:\\dev\\/i);
    const folder = "一个很长的同名项目文件夹-".repeat(5);
    await panel.evaluate(async folder => {
      const rows = window.mock.stats.codex.sessions;
      rows[1].projectName = folder;
      rows.push({ ...rows[1], startedAt: rows[1].startedAt + 5 });
      await window.mock.fire("activity:changed");
    }, folder);
    await panel.getByText("3 个会话进行中").waitFor();
    assert.equal(await panel.getByTitle(folder).count(), 2);
    assert.deepEqual(await panel.locator(".session strong span:nth-child(2):not(.session-scope)").allTextContents(), [" · 1", " · 2"]);
    assert.deepEqual(await scopes.allTextContents(), ["当前仓库", "仅状态", "仅状态"]);
    assert.ok(await panel.locator(".sessions").evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await panel.evaluate(async () => {
      const status = window.mock.stats.codex;
      status.sessions.pop();
      status.sessions[1].projectName = "OtherApp";
      status.phase = status.sessions[0].phase = "ended";
      await window.mock.fire("activity:changed");
    });
    await panel.getByText("2 个会话 · 1 个进行中").waitFor();
    await panel.evaluate(async () => {
      const status = window.mock.stats.codex;
      status.recent = [status.sessions.shift()];
      await window.mock.fire("activity:changed");
    });
    await panel.getByText("1 个会话进行中").waitFor();
    await panel.locator(".recent summary").click();
    await panel.locator(".recent .ended").waitFor();

    assert.deepEqual(await panel.locator(".panel-head button").evaluateAll(buttons =>
      buttons.map(b => b.getAttribute("aria-label") || b.textContent.trim())), ["接手", "看变化", "关闭"]);
    assert.equal(await panel.getByTitle("做一道单选题，选完看解析").count(), 0);
    await panel.evaluate(async () => {
      window.mock.queue = [1, 2, 3].map(id => ({
        id: String(id), type: "tips", status: "pending", severity: "info", refFiles: [], text: "卡片 " + id,
      }));
      await window.mock.fire("card:new");
      await window.mock.fire("panel:show", { mode: "active", cardId: "3" });
    });
    await panel.getByText("队列 3/3").waitFor();
    assert.equal(await panel.locator(".card-text").textContent(), "卡片 3");
    assert.equal(await panel.getByRole("button", { name: "来一道题" }).count(), 0);
    assert.deepEqual(await panel.evaluate(() => window.mock.writes), []);

    await click("看变化");
    await panel.getByText("会话列表可以直接显示项目文件夹名").waitFor();
    await panel.getByText("对你的影响").waitFor();
    await panel.getByText("怎么验证").waitFor();
    await panel.getByText("测试结果未知").waitFor();
    await capture(panel, scheme, "change");
    await panel.getByRole("button", { name: /查看依据/ }).click();
    await panel.getByText("src/components/SettingsView.vue · 第 220 行").waitFor();
    await click("下一项变化");
    await panel.getByText("更新依赖 Vue").waitFor();
    await panel.evaluate(async () => {
      const { mock } = window;
      mock.queue.push({ ...mock.queue.shift(), id: "4", text: "卡片 4" });
      await mock.fire("card:new");
      await mock.fire("panel:show", { mode: "active", cardId: "4" });
    });
    await panel.getByText("更新依赖 Vue").waitFor();
    await click("返回队列");
    assert.deepEqual(await panel.locator(".queue-item .q-text").allTextContents(), ["卡片 2", "卡片 3", "卡片 4"]);
    await panel.locator(".queue-item").filter({ hasText: "卡片 2" }).click();
    assert.equal(await panel.locator(".card-text").textContent(), "卡片 2");
    await click("看变化");
    await panel.getByText("对你的影响").waitFor();
    await panel.keyboard.press("Escape");
    await panel.getByText("队列 3/3").waitFor();
    assert.equal(await panel.locator(".queue-item").count(), 3);
    assert.deepEqual(await panel.evaluate(() => window.mock.writes), []);
    await panel.evaluate(async () => {
      window.mock.queue = [{ id: "r1", projectPath: window.mock.stats.codexProject, review: window.mock.review,
        type: "tips", status: "pending", severity: "info", refFiles: [], text: "变更" }];
      await window.mock.fire("panel:show", { mode: "popup" });
    });
    await panel.getByText("对你的影响").waitFor();
    assert.equal(await panel.getByText("满意", { exact: true }).count(), 0);
    await click("下一项变化");
    await panel.getByText("更新依赖 Vue").waitFor();
    await panel.evaluate(() => window.mock.fire("card:new"));
    await panel.getByText("更新依赖 Vue").waitFor();
    await click("已读");
    await panel.getByText("队列 0/3").waitFor();
    assert.deepEqual(await panel.evaluate(() => window.mock.writes), [["queue_mark_read", { cardId: "r1" }]]);
    await panel.evaluate(() => {
      window.mock.review = { fileCount: 2, items: [], examples: [
        { path: "src/features/editor.ts", detail: "+4 / −2 行" },
        { path: "README.md", detail: "行数未知" },
      ] };
    });
    await click("看变化");
    await panel.getByText("src/features/editor.ts").waitFor();
    await panel.getByText("+4 / −2 行").waitFor();
    await panel.evaluate(() => { window.mock.gitError = true; });
    await click("刷新");
    await panel.getByText("无法完整读取当前仓库的变更。").waitFor();
    assert.equal(await panel.getByText("src/features/editor.ts").count(), 0);
    await panel.evaluate(() => {
      window.mock.gitError = false;
      window.mock.review = { fileCount: 0, items: [] };
    });
    await click("重试");
    await panel.getByText("工作区是干净的").waitFor();
    await click("返回队列");
    assert.equal(await panel.evaluate(() => window.mock.writes.length), 1);

    const settings = await openView(t, "settings", scheme, errors);
    await settings.getByLabel("显示这些项目的文件夹名").check();
    await settings.getByText("OtherApp", { exact: true }).waitFor();
    await capture(settings, scheme, "settings");
    assert.doesNotMatch(await settings.locator(".codex").innerHTML(), /C:\\dev\\/i);
    await settings.getByLabel("显示其他目录的主会话状态").uncheck();
    await settings.getByText("1 个会话进行中").waitFor();
    assert.equal(await settings.getByText("其他目录", { exact: true }).count(), 0);
    assert.deepEqual(await settings.evaluate(() => window.mock.writes), [
      ["codex_set_project", { project: "C:\\dev\\TestProject", showAll: true, showNames: true }],
      ["codex_set_project", { project: "C:\\dev\\TestProject", showAll: false, showNames: false }],
    ]);
    // Follow the check shown on the learning-filter card without enabling a channel.
    await settings.getByRole("tab", { name: "项目简报" }).click();
    const action = name => settings.getByRole("button", { name, exact: true }).click();
    await action("管理渠道");
    await settings.getByLabel("单独显示学习内容").check();
    await action("预览设置");
    await settings.getByText("学习内容已开启").waitFor();
    await action("取消");
    await action("返回阅读");
    assert.equal(await settings.getByRole("button", { name: "学习", exact: true }).count(), 0);
    assert.equal(await settings.evaluate(() => window.mock.writes.some(([cmd]) => cmd === "briefing_apply")), false);
    const dot = await openView(t, "capsule-dot", scheme, errors);
    await dot.locator(".kvba-dot.live").waitFor();
    await capture(dot, scheme, "dot");
    assert.match(await dot.locator(".kvba-dot").getAttribute("title"), /2 个会话进行中/);
    assert.deepEqual(errors, []);
  });

  test("多项变化目录、长标题跳转、依据重置与单项无目录 · " + scheme, async t => {
    const errors = [];
    const panel = await openView(t, "capsule-panel", scheme, errors);
    const click = name => panel.getByRole("button", { name, exact: true }).click();
    const longTitle = "一个很长的项目变更标题用来验证窄面板目录不溢出且可直达跳转-".repeat(3);

    await panel.evaluate(longTitle => {
      window.mock.review = {
        fileCount: 7,
        comparedTo: null,
        items: [
          {
            kind: "display",
            title: "会话列表可以直接显示项目文件夹名",
            impact: "影响一：首项正文。",
            check: "检查一。",
            sources: [{ path: "src/components/SettingsView.vue", line: 220, detail: "依据一" }],
          },
          {
            kind: "ui",
            title: longTitle,
            impact: "影响二：长标题项正文。",
            check: "检查二。",
            sources: [{ path: "src/components/ChangeView.vue", line: 42, detail: "依据二" }],
          },
          {
            kind: "test",
            title: "补充构建与回归测试",
            impact: "影响三：末项正文。",
            check: "检查三。",
            sources: [{ path: "tests/capsule.cjs", line: 103, detail: "依据三" }],
          },
        ],
      };
    }, longTitle);

    await click("看变化");
    await panel.getByText("影响一：首项正文。").waitFor();
    await click("变化目录");
    await panel.getByText("变化目录 · 3 项").waitFor();
    await capture(panel, scheme, "contents");
    assert.equal(await panel.locator(".toc-item").count(), 3);
    assert.equal(await panel.locator(".toc-item.active").count(), 1);
    assert.equal(await panel.locator('.toc-item[aria-current="true"]').count(), 1);
    assert.match(await panel.locator(".toc-item.active").textContent(), /会话列表可以直接显示项目文件夹名/);
    assert.ok(await panel.locator(".changes").evaluate(el =>
      el.scrollWidth <= el.clientWidth + 1 && el.scrollHeight <= el.clientHeight + 1));
    assert.ok(await panel.locator(".toc").evaluate(el => el.scrollWidth <= el.clientWidth + 1));

    await click("返回正文");
    await panel.getByText("影响一：首项正文。").waitFor();
    assert.equal(await panel.locator(".toc").count(), 0);

    await panel.getByRole("button", { name: /查看依据/ }).click();
    await panel.getByText("src/components/SettingsView.vue · 第 220 行").waitFor();
    await click("变化目录");
    await panel.locator(".toc-item").nth(2).click();
    await panel.getByText("补充构建与回归测试").waitFor();
    await panel.getByText("影响三：末项正文。").waitFor();
    assert.equal(await panel.getByText(/依据 ·/).count(), 0);
    assert.equal(await panel.locator(".toc").count(), 0);
    await panel.locator(".pager").getByText("3 / 3").waitFor();

    await click("变化目录");
    assert.match(await panel.locator('.toc-item[aria-current="true"]').textContent(), /补充构建与回归测试/);
    await panel.locator(".toc-item").nth(1).click();
    await panel.getByText("影响二：长标题项正文。").waitFor();
    await panel.locator(".pager").getByText("2 / 3").waitFor();
    assert.ok(await panel.locator(".changes").evaluate(el =>
      el.scrollWidth <= el.clientWidth + 1 && el.scrollHeight <= el.clientHeight + 1));
    assert.deepEqual(await panel.evaluate(() => window.mock.writes), []);
    await click("返回队列");

    await panel.evaluate(async () => {
      window.mock.queue = [{
        id: "r-toc",
        projectPath: window.mock.stats.codexProject,
        review: window.mock.review,
        type: "tips",
        status: "pending",
        severity: "info",
        refFiles: [],
        text: "变更",
      }];
      await window.mock.fire("panel:show", { mode: "popup" });
    });
    await panel.getByText("影响一：首项正文。").waitFor();
    await click("变化目录");
    await panel.locator(".toc-item").nth(2).click();
    await panel.getByText("影响三：末项正文。").waitFor();
    await click("已读");
    await panel.getByText("队列 0/3").waitFor();
    assert.deepEqual(await panel.evaluate(() => window.mock.writes), [["queue_mark_read", { cardId: "r-toc" }]]);

    await panel.evaluate(() => {
      window.mock.review = {
        fileCount: 1,
        comparedTo: null,
        items: [{
          kind: "display",
          title: "单项变更标题",
          impact: "单项影响正文。",
          check: "单项检查。",
          sources: [{ path: "src/App.vue", line: 10, detail: "单处依据" }],
        }],
      };
    });
    await click("看变化");
    await panel.getByText("单项变更标题").waitFor();
    await panel.getByText("单项影响正文。").waitFor();
    assert.equal(await panel.getByRole("button", { name: "变化目录", exact: true }).count(), 0);
    assert.equal(await panel.locator(".toc").count(), 0);
    assert.equal(await panel.locator(".pager").count(), 0);
    await click("返回队列");
    await panel.evaluate(() => {
      const item = window.mock.review.items[0];
      window.mock.review = {
        fileCount: 8, comparedTo: null, committed: { at: 1797681611, count: 3, head: "b".repeat(40) },
        items: [item, { ...item, title: "旧卡仍可读" }],
        focus: [{
          question: "手机漏收第 2 页，再翻页会跳过哪几条？",
          fact: "机器人收到发送成功的回执就更新页码。手机未必已显示这一页。",
          risk: "再发「下一页」可能从第 7 条开始，漏掉第 4～6 条。",
          check: "用 7 条记录模拟漏收。发「重发本页」应看到第 4～6 条，且「详情4」与第 4 条一致。",
        }, null],
      };
    });
    await click("看变化");
    await panel.getByRole("heading", { name: /手机漏收/ }).waitFor();
    for (const section of ["已知", "风险", "怎么判"]) await panel.getByRole("heading", { name: section }).waitFor();
    assert.equal(await panel.getByText("测试结果未知").count(), 0);
    assert.ok(await panel.locator(".reading").evaluate(e => e.scrollWidth <= e.clientWidth && e.scrollHeight <= e.clientHeight));
    await capture(panel, scheme, "question");
    await panel.getByRole("button", {name:/查看依据/}).click();
    await panel.getByText(/行号对应提交 bbbbbbbb/).waitFor();
    await panel.getByText(/src\/App.vue · 第 10 行/).waitFor();
    await click("变化目录");
    await panel.locator(".toc-item").getByText(/手机漏收/).waitFor();
    await panel.getByText("旧卡仍可读").click();
    await panel.getByText("单项影响正文。").waitFor();
    await click("返回队列");
    assert.equal(await panel.evaluate(() => window.mock.writes.length), 1);
    assert.deepEqual(errors, []);
  });
}

test("QQ 配对期间窗口失焦，迟来的配对码保持遮挡", async t => {
  const errors = [];
  const page = await openView(t, "settings", "light", errors);
  await page.getByText("暂停提问").waitFor();
  await page.evaluate(() => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    bridge.invoke = async (cmd, args) => cmd === "briefing_qq" && args.action.kind === "start"
      ? {ticket:"sample", bot:"0000", code:"KVBA 00000000", ttlSeconds:300} : prior(cmd, args);
  });
  const release = await holdReply(page, "briefing_qq");
  await page.evaluate(() => window.mock.fire("settings:qqbot"));
  await page.waitForFunction(() => !!window.mock.releaseReply);
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  await release();
  await page.getByRole("timer").waitFor();
  const code = page.getByLabel("QQ 私聊配对码");
  assert.equal(await code.count(), 0);
  assert.doesNotMatch(await page.locator(".qq").innerText(), /KVBA 00000000/);
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  assert.equal(await code.textContent(), "KVBA 00000000");
  assert.deepEqual(errors, []);
});

test("手机精选为空时仍可从简报直达今天结果未知的本地记录", async t => {
  const errors = [];
  const page = await openView(t, "settings", "dark", errors);
  await page.getByText("暂停提问").waitFor();
  await page.evaluate(() => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    bridge.invoke = async (cmd, args) => {
      const data = await prior(cmd, args);
      if (cmd !== "briefing_view") return data;
      const item = { id:"today", date:data.today, revision:1, pending:true, learning:false, verification:"unknown",
        sources:[], reading:{title:"核对缺少日期的记录", summary:"日期校验", impact:"", nextAction:"", evidenceSummary:""} };
      return { ...data, items:[item,{...item,id:"old",date:"2026-12-13"}] };
    };
  });
  await page.getByRole("tab",{name:"项目简报"}).click();
  await page.getByRole("heading",{name:"手机暂无精选简报"}).waitFor();
  for (const [name, count] of [["手机精选","待确认 0"],["本地记录","待核对 1"]]) {
    const group = page.getByRole("group",{name});
    assert.ok(await group.getByText(name,{exact:true}).isVisible());
    assert.ok(await group.getByRole("button",{name:count}).isVisible());
  }
  for (const width of [460,390,320]) {
    await page.setViewportSize({width, height:600});
    assert.ok(await page.locator(".scroll,.filters,.choices").evaluateAll(nodes =>
      nodes.every(n => n.scrollWidth <= n.clientWidth + 1)));
  }
  await page.getByRole("button",{name:"今天还有 1 条本地记录待核对"}).press("Enter");
  await page.getByText("待核对 · 检查结果未知").waitFor();
  assert.equal(await page.locator(".briefings article").count(), 1);
  assert.equal(await page.getByRole("button",{name:"待核对 1"}).getAttribute("aria-pressed"),"true");
  assert.equal(await page.evaluate(() => window.mock.writes.length), 0);
  assert.deepEqual(errors, []);
});

for (const [scheme, width] of [["light", 460], ["dark", 320]]) {
  test("手机订阅预览、授权、失焦遮罩、撤销与状态 · " + scheme, async t => {
    const errors = [];
    const page = await openView(t, "settings", scheme, errors);
    await page.setViewportSize({width, height:600});
    const out = process.env.KVBA_UI_EVIDENCE;
    const dummy = out ? require(path.join(out, "dummy-qr.json")) : {text:"KVBA1:demo", path:"M0 0h1v1z", size:21};
    await page.evaluate(qr => {
      const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
      const sample = {path:"https://example.github.io/kvba-pages-lab/", count:2, sample:"登录与身份验证\n检查结果未知，先核对测试报告。"};
      let pages = null, rss = null, proposal;
      const delay = window.setTimeout.bind(window);
      window.setTimeout = (callback, ms, ...args) => {
        if (ms === 90000) window.mock.expire = callback;
        return delay(callback, ms, ...args);
      };
      bridge.invoke = async (cmd, args) => {
        const model = await (cmd === "briefing_view" ? prior(cmd,args) : null);
        if (model) return structuredClone({...model, pages, rss, address:"127.0.0.1:17864",
          next:"2026-12-18T05:04:35Z", selected:[
            {id:"first", title:"1 项检查失败", urgent:true, at:"2026-12-18T04:49:35Z", description:"这轮工作涉及登录与身份验证。",
              reading:{title:"1 项检查失败", summary:"这轮工作涉及登录与身份验证。", impact:"", nextAction:"先复现第一处失败。",evidenceSummary:"执行记录明确标为失败。"}},
            {id:"second", title:"翻卡时保留反馈草稿", urgent:false, at:"2026-12-18T04:00:00Z", description:"切回原卡可以继续编辑。"}
          ]});
        if (cmd === "briefing_pair") return qr;
        if (cmd === "briefing_preview") {
          proposal = args.proposal;
          return {alias:"示例",token:"confirmation",count:2,learning:false,
            pages: proposal.kind === "pages" || pages ? sample : null,
            rss: proposal.kind === "readerLink" ? {...sample, selected: proposal.selected, path:proposal.origin + "/feeds/private/••••"} : null};
        }
        if (cmd !== "briefing_apply") return prior(cmd, args);
        window.mock.writes.push([cmd,args]);
        if (args.action.kind === "disablePages") pages = null;
        if (args.action.kind === "revoke") rss = null;
        if (args.action.kind === "confirm") {
          if (args.action.token !== "confirmation") throw Error("wrong token");
          if (proposal.kind === "pages") {
            pages = {repo:proposal.repo,site:sample.path,sentAt:"2026-12-18T03:36:01Z",revision:1,delivery:{state:"queued",until:"2026-12-18T05:04:35Z"}};
          } else if (proposal.kind === "rss") {
            rss = {path:"/feeds/test", listening:true, credentials:[{kind:"basic",id:"sample",issued:"2026-12-18T03:30:00Z"}]};
            return {password:"demo-password",link:null};
          } else if (proposal.kind === "readerLink") {
            if (proposal.origin !== "http://127.0.0.1:17864") throw Error("wrong origin");
            rss = {path:"/feeds/test",listening:true,credentials:[{kind:proposal.selected ? "selected" : "link",id:"example",issued:"2026-12-18T03:30:00Z"}]};
            return {password:null,link:{...qr,text:proposal.origin + "/feeds/private/example"}};
          }
        }
        return {password:null,link:null};
      };
    },dummy);
    const click = name => page.getByRole("button", { name, exact: true }).click();
    const verify = async name => {
      const bounds = await page.locator(".briefings,.bar,.scroll").evaluateAll(nodes =>
        nodes.map(n => n.scrollWidth - n.clientWidth));
      assert.ok(bounds.length === 3 && bounds.every(n => n <= 1), name + " overflow " + bounds);
      await capture(page, scheme, name);
    };
    await page.getByRole("tab", {name:"项目简报"}).click();
    await page.getByText(/若没有后续操作/).waitFor();
    assert.equal(await page.locator(".briefings article").count(), 2);
    await verify("selected");
    const first = page.locator("article.pending").first();
    await first.getByText(/先复现第一处失败/).waitFor();
    assert.equal(await first.getByText("执行记录明确标为失败。").isVisible(), false);
    await first.getByText("查看依据").click();
    await first.getByText("执行记录明确标为失败。").waitFor();
    assert.equal(await page.evaluate(() => window.mock.writes.length), 0);
    await click("待确认 1");
    assert.equal(await page.locator(".briefings article").count(), 1);
    await click("进展");
    assert.equal(await page.locator(".briefings article").count(), 1);
    await page.getByText("翻卡时保留反馈草稿").waitFor();
    await page.getByText(/若没有后续操作/).waitFor();
    await verify("progress");
    await click("待核对 0");
    await page.getByText("今天没有待核对的本地记录").waitFor();
    await click("今天 0");
    await page.getByText("今天还没有简报").waitFor();
    await click("精选");
    await click("获取 RSS");
    await page.getByLabel("专用仓库").fill("example/kvba-pages-lab");
    await verify("setup");
    await click("预览加密同步");
    await page.getByText(/历史可见/).waitFor();
    await verify("preview");
    await click("取消");
    assert.equal(await page.evaluate(() => window.mock.writes.length), 0);
    await click("预览加密同步");
    await click("确认开启加密同步");
    await page.getByText(/最近提交了第 1 版/).waitFor();
    await page.getByText(/继续工作会推迟本轮汇总/).waitFor();
    await verify("ready");
    await click("显示配对码");
    await page.getByRole("img",{name:"手机配对码"}).waitFor();
    await verify("pair");
    assert.ok(!(await page.content()).includes(dummy.text));
    await page.evaluate(() => window.dispatchEvent(new Event("blur")));
    assert.equal(await page.locator(".secret svg").count(), 0);
    await click("显示二维码");
    await page.evaluate(() => window.mock.expire());
    assert.equal(await page.locator(".secret").count(), 0);
    await click("显示配对码");
    await click("完成");
    await click("关闭同步");
    await page.getByText(/其他连接方式/).click();
    const full = page.getByRole("checkbox", {name: /订阅完整记录/});
    assert.equal(await full.isChecked(), false);
    await click("预览私有链接");
    await page.getByText(/安静 15 分钟/).waitFor();
    await click("取消");
    await full.check();
    await click("预览私有链接");
    await page.getByText(/完整记录包含未核实的进展/).waitFor();
    await click("取消");
    await click("返回阅读");
    await click("获取 RSS");
    await page.getByText(/其他连接方式/).click();
    assert.equal(await full.isChecked(), false);
    await click("预览私有链接");
    await page.getByText(/17864\/feeds\/private\/••••/).waitFor();
    await click("确认生成链接");
    await page.getByRole("img",{name:"一次性显示的订阅链接"}).waitFor();
    await click("完成");
    await page.getByText(/其他连接方式/).click();
    await page.getByText(/精选链接 exampl/).waitFor();
    await click("撤销");
    assert.deepEqual(await page.evaluate(() => window.mock.writes.map(([,a])=>a.action.kind)),
      ["confirm","disablePages","confirm","revoke"]);
    await click("返回阅读");
    await click("管理渠道");
    await click("预览订阅");
    await click("确认创建凭证");
    const password = page.getByLabel("一次性显示的订阅密码");
    await password.waitFor();
    assert.equal(await password.getAttribute("type"), "password");
    assert.equal(await password.inputValue(), "demo-password");
    await click("显示密码");
    assert.equal(await password.getAttribute("type"), "text");
    await page.evaluate(() => window.dispatchEvent(new Event("blur")));
    assert.equal(await password.getAttribute("type"), "password");
    await page.evaluate(() => window.mock.expire());
    assert.equal(await page.locator(".secret").count(), 0);
    await click("新增凭证");
    await click("确认创建凭证");
    await password.waitFor();
    await click("返回阅读");
    assert.equal(await page.locator(".secret").count(), 0);
    assert.ok(!(await page.content()).includes("demo-password"));
    assert.deepEqual(errors, []);
  });
}

test("切换项目马上隐藏凭证，未确认的预览不会带到另一个项目", async t => {
  const errors = [];
  const page = await openView(t, "settings", "light", errors);
  await page.evaluate(() => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    window.mock.attempt = 0;
    bridge.invoke = async (cmd, args) => {
      if (cmd === "briefing_projects") {
        if (window.mock.attempt++) await new Promise(resolve => { window.mock.resume = resolve; });
        return {active:"a", projects:{a:"一号", b:"二号"}};
      }
      if (cmd === "briefing_view") {
        if (args.key === "b" && !window.mock.resumed) await new Promise(resolve => { window.mock.resume = resolve; });
        const data = await prior(cmd, args);
        data.preferences.alias = args.key === "a" ? "一号" : "二号";
        return data;
      }
      if (cmd === "briefing_apply") {
        window.mock.writes.push(args.key);
        return {password:"example-only", link:null};
      }
      return prior(cmd, args);
    };
  });
  const click = name => page.getByRole("button", { name, exact:true }).click();
  const projects = page.getByLabel("选择项目");
  await page.getByRole("tab", { name:"项目简报" }).click();
  await click("管理渠道");
  await click("预览订阅");
  await click("确认创建凭证");
  await click("显示密码");
  const password = page.getByLabel("一次性显示的订阅密码");
  assert.equal(await password.inputValue(), "example-only");
  await projects.selectOption("b");
  await page.waitForFunction(() => typeof window.mock.resume === "function");
  assert.equal(await page.locator(".secret").count(), 0);
  assert.equal(await page.locator(".briefings article").count(), 0);
  await page.evaluate(() => { window.mock.resumed = true; window.mock.resume(); });
  await page.getByRole("heading",{name:"二号"}).waitFor();
  await click("管理渠道");
  await click("预览订阅");
  await page.getByText("确认创建凭证").waitFor();
  await projects.selectOption("a");
  await page.getByRole("heading",{name:"一号"}).waitFor();
  assert.equal(await page.getByText("确认创建凭证").count(), 0);
  assert.deepEqual(await page.evaluate(() => window.mock.writes), ["a"]);
  assert.deepEqual(errors, []);
});

test("关闭订阅只更新渠道状态，保留同一项目的阅读设置和归档草稿", async t => {
  const errors = [];
  const page = await openView(t, "settings", "dark", errors);
  await page.evaluate(() => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    let rss = {path:"/feed", listening:true, credentials:[]};
    bridge.invoke = async (cmd, args) => {
      if (cmd === "briefing_projects") return {active:"a", projects:{a:"一号", b:"二号"}};
      if (cmd === "briefing_view") return {...await prior(cmd, args), rss};
      if (cmd === "briefing_apply" && args.action.kind === "disableRss") rss = null;
      return prior(cmd, args);
    };
  });
  const click = name => page.getByRole("button", {name, exact:true}).click();
  await page.getByRole("tab",{name:"项目简报"}).click();
  await click("管理渠道");
  const alias = page.getByLabel("公开别名");
  const root = page.getByLabel("Vault 路径"), folder = page.getByLabel("子目录");
  await alias.fill("未发布的别名");
  await root.fill("C:/dev/FakeNotes");
  const release = await holdReply(page, "briefing_apply");
  await click("关闭订阅");
  await page.waitForFunction(() => !!window.mock.releaseReply);
  await folder.fill("ops");
  await release();
  await page.getByText(/已停止后续投递/).waitFor();
  assert.equal(await alias.inputValue(), "未发布的别名");
  assert.deepEqual([await root.inputValue(), await folder.inputValue()], ["C:/dev/FakeNotes", "ops"]);
  await click("预览设置");
  await page.getByRole("heading", {name:"确认输出 · 未发布的别名"}).waitFor();
  assert.deepEqual(await page.evaluate(() => window.mock.writes.map(([,args]) => args.action.kind)), ["disableRss"]);
  await page.getByLabel("选择项目").selectOption("b");
  await click("管理渠道");
  assert.deepEqual([await root.inputValue(), await folder.inputValue()], ["", "KVBA"]);
  assert.equal(await alias.inputValue(), "示例");
  assert.deepEqual(errors, []);
});

test("从接手页回到设置时保留未保存的模型配置，托盘状态仍会更新", async t => {
  const errors = [];
  const { page } = await handoffDesktop(t, "light", errors);
  await page.getByLabel("Provider").selectOption("anthropic");
  await page.getByLabel("模型名").fill("draft-model");
  await page.getByLabel("自定义 BaseURL").fill("https://example.invalid/api");
  await page.getByLabel("每日 LLM 调用上限").fill("12");
  await page.evaluate(() => window.mock.launch());
  await page.locator(".handoff h2").first().waitFor();
  await page.evaluate(async () => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    bridge.invoke = async (cmd, args) => cmd === "settings_get"
      ? {...await prior(cmd, args), paused:true} : prior(cmd, args);
    await window.mock.fire("tauri://focus");
  });
  await page.getByRole("tab", {name:"设置", exact:true}).click();
  await page.waitForFunction(() => [...document.querySelectorAll(".switch-row")].some(
    el => el.textContent.includes("暂停提问") && el.querySelector("input").checked));
  assert.equal(await page.getByLabel("Provider").inputValue(), "anthropic");
  assert.equal(await page.getByLabel("模型名").inputValue(), "draft-model");
  assert.equal(await page.getByLabel("自定义 BaseURL").inputValue(), "https://example.invalid/api");
  assert.equal(await page.getByLabel("每日 LLM 调用上限").inputValue(), "12");
  assert.deepEqual(errors, []);
});

test("托盘暂停后焦点刷新尚未返回，保存模型不会恢复提问", async t => {
  const errors = [];
  const page = await openView(t, "settings", "light", errors);
  const paused = page.getByLabel("暂停提问"), save = page.getByRole("button", {name:"保存", exact:true});
  await page.getByLabel("模型名").fill("edited-model");
  assert.equal(await paused.isChecked(), false);
  await page.evaluate(async () => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke, mock = window.mock;
    const saved = { ...await prior("settings_get"), paused:true };
    mock.stats.paused = true;
    bridge.invoke = async (cmd, args) => {
      if (cmd === "settings_get") return structuredClone(saved);
      if (cmd === "settings_put") {
        mock.writes.push(args.patch);
        Object.assign(saved, args.patch);
        return;
      }
      return prior(cmd, args);
    };
    await mock.fire("activity:changed");
  });
  const release = await holdReply(page, "settings_get");
  await page.evaluate(() => { void window.mock.fire("tauri://focus"); });
  await page.waitForFunction(() => !!window.mock.releaseReply);
  await save.click();
  await page.getByText("已保存", {exact:true}).waitFor();
  await release();
  await page.waitForFunction(() => !document.querySelector(".save-row .primary").disabled);
  assert.deepEqual(await page.evaluate(() => window.mock.writes), [{model:"edited-model"}]);
  assert.equal(await paused.isChecked(), true);
  await paused.uncheck();
  await save.click();
  assert.deepEqual(await page.evaluate(() => window.mock.writes), [{model:"edited-model"}, {paused:false}]);
  assert.deepEqual(errors, []);
});

test("保存只提交点击时的设置和密钥，等待期间输入的下一个草稿不会丢失", async t => {
  const errors = [];
  const page = await openView(t, "settings", "dark", errors);
  const key = page.locator("input[type=password]"), model = page.getByLabel("模型名");
  await model.fill("submitted-model");
  await key.fill("first-fake-key");
  await page.evaluate(() => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    let submitted;
    bridge.invoke = async (cmd, args) => {
      if (cmd === "settings_put") submitted = args.patch;
      if (cmd === "settings_get" && submitted) return {...await prior(cmd, args), ...submitted};
      if (cmd === "secrets_put") window.mock.writes.push(args);
      return prior(cmd, args);
    };
  });
  const release = await holdReply(page, "settings_put");
  await page.getByRole("button",{name:"保存",exact:true}).click();
  await page.waitForFunction(() => !!window.mock.releaseReply);
  await model.fill("next-draft");
  await key.fill("later-fake-key");
  await release();
  await page.getByText("已保存", {exact:true}).waitFor();
  await page.waitForFunction(() => !document.querySelector(".save-row .primary").disabled);
  assert.deepEqual(await page.evaluate(() => window.mock.writes), [{provider:"openai",key:"first-fake-key"}]);
  assert.equal(await key.inputValue(), "later-fake-key");
  assert.equal(await model.inputValue(), "next-draft");
  assert.deepEqual(errors, []);
});

// Keep the simulated disk separate from the form. A final read alone can
// miss an omitted intermediate write when the last edit repeats an old value.
async function settingsForm(t, failure = "") {
  const errors = [];
  const page = await openView(t, "settings", "light", errors);
  const model = page.getByLabel("模型名"), key = page.locator("input[type=password]");
  const save = page.getByRole("button", {name:"保存", exact:true});
  await model.waitFor();
  await page.evaluate(async failure => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke, m = window.mock;
    m.disk = {...await prior("settings_get"), model:"A", paused:true, autostart:false};
    m.keyAttempts = 0;
    m.used = 1;
    bridge.invoke = async (cmd, args) => {
      if (cmd === "settings_get") return structuredClone(m.disk);
      if (cmd === "budget_info") return {used:m.used, limit:80};
      if (cmd === "settings_put") {
        m.writes.push(args.patch);
        if (failure === "disk" && m.writes.length === 1) throw "设置未保存，请检查目录权限或外部改动后重启。";
        Object.assign(m.disk, args.patch);
        if (failure === "startup" && m.writes.length === 1) throw "设置已保存，系统自启选项未能更新。";
        return;
      }
      if (cmd === "secrets_put") {
        m.keyAttempts++;
        if (failure === "key" && m.keyAttempts === 1) throw "密钥库只读";
        return;
      }
      return prior(cmd, args);
    };
    await m.fire("tauri://focus");
  }, failure);
  await page.getByText("已用 1/80 次", {exact:true}).waitFor();
  const settled = () => page.waitForFunction(() => !document.querySelector(".save-row .primary").disabled);
  const persist = async () => { await save.click(); await settled(); };
  const disk = () => page.evaluate(() => window.mock.disk);
  const writes = () => page.evaluate(() => window.mock.writes);
  t.after(() => assert.deepEqual(errors, []));
  return {page, model, key, save, settled, persist, disk, writes};
}

test("设置保存后自启同步失败，改回原值不会漏写或重放旧的暂停开关", async t => {
  const {page, model, key, persist, disk, writes} = await settingsForm(t, "startup");
  const paused = page.getByLabel("暂停提问");
  await model.fill("B");
  await key.fill("dummy-only");
  await page.getByLabel("开机自启").check();
  await paused.uncheck();
  await persist();
  const warning = await page.locator(".save-row").innerText();
  assert.equal((await disk()).model, "B");
  assert.equal(await page.evaluate(() => window.mock.keyAttempts), 0);
  assert.equal(await key.inputValue(), "dummy-only");
  await model.fill("A");
  await page.evaluate(async () => {
    window.mock.disk.paused = true;
    window.mock.used = 2;
    await window.mock.fire("tauri://focus");
  });
  await page.getByText("已用 2/80 次", {exact:true}).waitFor();
  assert.equal(await paused.isChecked(), true);
  assert.equal(await model.inputValue(), "A");
  await persist();
  assert.deepEqual(await writes(), [{model:"B", autostart:true, paused:false}, {model:"A"}]);
  assert.equal((await disk()).paused, true);
  assert.equal((await disk()).model, "A");
  assert.equal(await key.inputValue(), "");
  assert.match(warning, /系统自启选项未能更新.*密钥尚未提交/);
  await page.getByText("已保存", {exact:true}).waitFor();
});

test("设置保存写入前失败，原补丁和密钥仍可重试", async t => {
  const {page, model, key, persist, disk, writes} = await settingsForm(t, "disk");
  await model.fill("B");
  await key.fill("dummy-only");
  await persist();
  assert.match(await page.locator(".save-row").innerText(), /设置未保存/);
  assert.equal((await disk()).model, "A");
  assert.equal(await page.evaluate(() => window.mock.keyAttempts), 0);
  assert.equal(await key.inputValue(), "dummy-only");
  await persist();
  assert.deepEqual(await writes(), [{model:"B"}, {model:"B"}]);
  assert.equal((await disk()).model, "B");
  assert.equal(await page.evaluate(() => window.mock.keyAttempts), 1);
});

test("设置保存回执到达前，读到新值也要保留已改回原值的草稿", async t => {
  const {page, model, save, settled, persist, disk, writes} = await settingsForm(t);
  await model.fill("B");
  await page.evaluate(() => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    bridge.invoke = async (cmd, args) => {
      const result = await prior(cmd, args);
      if (cmd === "settings_put") {
        bridge.invoke = prior;
        await new Promise(resolve => { window.mock.ack = resolve; });
      }
      return result;
    };
  });
  await save.click();
  await page.waitForFunction(() => !!window.mock.ack);
  assert.equal((await disk()).model, "B");
  await model.fill("A");
  await page.evaluate(() => {
    window.mock.disk.paused = false;
    window.mock.used = 2;
    return window.mock.fire("tauri://focus");
  });
  await page.getByText("已用 2/80 次", {exact:true}).waitFor();
  assert.equal(await model.inputValue(), "A");
  assert.equal(await page.getByLabel("暂停提问").isChecked(), false);
  await page.evaluate(() => window.mock.ack());
  await settled();
  await persist();
  assert.deepEqual(await writes(), [{model:"B"}, {model:"A"}]);
  assert.equal((await disk()).model, "A");
});

for (const failKey of [false, true]) {
  test("设置保存后，旧焦点刷新不能把下一份草稿当作已提交 · 密钥" + (failKey ? "失败" : "成功"), async t => {
    const {page, model, key, save, settled, persist, disk, writes} = await settingsForm(t, failKey ? "key" : "");
    await model.fill("B");
    await persist();
    assert.equal((await disk()).model, "B");
    // The refresh samples B, but its budget reply will arrive during the key write.
    const releaseBudget = await holdReply(page, "budget_info", "budgetReady");
    await page.evaluate(() => { window.mock.used = 3; return window.mock.fire("tauri://focus"); });
    await page.waitForFunction(() => !!window.mock.budgetReady);
    await model.fill("A");
    await key.fill("dummy-only");
    const releaseKey = await holdReply(page, "secrets_put");
    await save.click();
    await page.waitForFunction(() => !!window.mock.releaseReply);
    assert.equal((await disk()).model, "A");
    await model.fill("B");
    await releaseBudget();
    await page.getByText("已用 3/80 次", {exact:true}).waitFor();
    await releaseKey();
    await settled();
    assert.equal(await model.inputValue(), "B");
    assert.equal(await key.inputValue(), failKey ? "dummy-only" : "");
    const message = await page.locator(".save-row").innerText();
    await persist();
    assert.deepEqual(await writes(), [{model:"B"}, {model:"A"}, {model:"B"}]);
    assert.equal((await disk()).model, "B");
    assert.match(message, failKey ? /设置已保存.*密钥库只读/ : /有未保存的更改/);
    assert.equal(await page.evaluate(() => window.mock.keyAttempts), failKey ? 2 : 1);
    assert.equal(await page.getByText("有未保存的更改").count(), 0);
  });
}

test("每日预算无法核实时不显示零用量，恢复后按实际额度显示", async t => {
  const errors = [];
  const page = await openView(t, "settings", "dark", errors);
  await page.getByText("暂停提问").waitFor();
  await page.evaluate(async () => {
    const { mock, __TAURI_INTERNALS__: bridge } = window, prior = bridge.invoke;
    mock.budget = { used:0, limit:80, rejected:0, warning:"无法核实今日用量，已暂停模型分析。请检查本机日期和 budget.json。" };
    bridge.invoke = async (cmd, args) => cmd === "budget_info" ? structuredClone(mock.budget) : prior(cmd, args);
    await mock.fire("tauri://focus");
  });
  await page.getByText("无法核实今日用量", {exact:false}).waitFor();
  assert.equal(await page.getByText("已用 0/80 次").count(),0);
  assert.equal(await page.getByLabel("每日 LLM 调用上限").inputValue(),"80");
  await page.evaluate(async () => {
    window.mock.budget = { used:17, limit:80, rejected:0, warning:null };
    await window.mock.fire("tauri://focus");
  });
  await page.getByText("已用 17/80 次").waitFor();
  assert.equal(await page.getByText("无法核实今日用量", {exact:false}).count(),0);
  assert.deepEqual(errors, []);
});

test("旧静默记录显示一小时，用户恰好输入相同文字时保持原文", async t => {
  const errors = [];
  const page = await openView(t, "settings", "light", errors);
  await page.getByText("暂停提问").waitFor();
  await page.evaluate(() => {
    const bridge = window.__TAURI_INTERNALS__, invoke = bridge.invoke;
    const card = { type: "awareness", answer: "不再问这类", createdAt: 100 };
    bridge.invoke = async (cmd, args) => cmd === "history_list" ? [
      { ...card, id: "mute", status: "dismissed", text: "旧静默记录" },
      { ...card, id: "answer", status: "answered", text: "用户原答复" },
    ] : invoke(cmd, args);
  });
  await page.getByRole("tab", { name: "历史" }).click();
  const record = text => page.locator(".h-item").filter({ hasText: text }).locator(".h-answer").innerText();
  assert.equal(await record("旧静默记录"), "你的答复 · 暂停此类 1 小时");
  assert.equal(await record("用户原答复"), "你的答复 · 不再问这类");
  assert.deepEqual(errors, []);
});

test("历史和决策日志读取失败时保留上次结果，可重试且不会误报为空", async t => {
  const errors = [];
  const page = await openView(t, "settings", "light", errors);
  await page.getByText("暂停提问").waitFor();
  await page.evaluate(async () => {
    const { mock, __TAURI_INTERNALS__: bridge } = window, prior = bridge.invoke;
    mock.stats.cardWarning = "卡片文件无法完整读取，已暂停保存。";
    bridge.invoke = async (cmd, args) => {
      if (cmd === "history_list" || cmd === "decision_log_list") {
        if (mock.readError) throw "read failed";
        if (mock.empty) return [];
        if (cmd === "history_list") return [{id:"a",type:"awareness",text:"恢复的历史记录",answer:"已核对",createdAt:100}];
        return [{ level:"G1", ts:Number.MAX_SAFE_INTEGER, pass:false, score:null, reason:"先前记录的原因" }];
      }
      return prior(cmd, args);
    };
    await mock.fire("activity:changed");
  });
  for (const [tab, record, empty] of [["历史","恢复的历史记录","还没有历史记录"], ["决策日志","先前记录的原因","暂无门控评估记录"]]) {
    await page.evaluate(() => { window.mock.empty = false; });
    await page.getByRole("tab",{name:tab,exact:true}).click();
    await page.getByText(record).waitFor();
    if (tab === "历史") {
      await page.getByText("卡片文件无法完整读取", {exact:false}).waitFor();
      await page.evaluate(async () => { window.mock.stats.cardWarning = null; await window.mock.fire("activity:changed"); });
    } else {
      assert.equal(await page.locator(".d-time").textContent(), "时间未知");
    }
    await page.evaluate(async () => { window.mock.readError = true; await window.mock.fire("tauri://focus"); });
    const button = page.getByRole("button",{name:"重试",exact:true});
    await button.waitFor({timeout:2000});
    assert.equal(await page.getByText(record).count(), 1);
    assert.equal(await page.getByText(empty, {exact:false}).count(), 0);
    await page.evaluate(() => { window.mock.readError = false; window.mock.empty = true; });
    await button.click();
    await page.getByText(empty, {exact:false}).waitFor();
    assert.equal(await page.getByText(record).count(), 0);
    assert.equal(await button.count(), 0);
  }
  assert.deepEqual(errors, []);
});

async function draftPanel(t, errors) {
  const card = { status:"pending", severity:"info", projectPath:"C:\\dev\\TestProject", refFiles:[], createdAt:123 };
  const page = await openView(t, "capsule-panel", "light", errors, [
    { ...card, id:"a", type:"review", text:"核对改动" },
    { ...card, id:"b", type:"awareness", text:"框架是什么？" },
  ]);
  await page.getByText("队列 2/3").waitFor();
  await page.evaluate(() => window.mock.fire("panel:show", { mode:"active", cardId:"a" }));
  const click = name => page.getByRole("button", { name, exact:true }).click();
  await click("自定义…");
  return { page, click, custom:page.getByLabel("自定义反馈"), reply:page.getByLabel("你的回答") };
}

test("旧版练习事件不能打断编辑、打开单选题或发起出题请求", async t => {
  const errors = [];
  const { page, custom, click } = await draftPanel(t, errors);
  await custom.fill("原卡草稿");
  await page.evaluate(() => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    bridge.invoke = (cmd, args) => {
      if (cmd === "practice_questions" || cmd === "gate_tick") window.mock.writes.push(cmd);
      return prior(cmd, args);
    };
  });
  const legacy = () => page.evaluate(() => window.mock.fire("panel:show", { mode:"practice" }));
  await legacy();
  assert.equal(await custom.isVisible(), true);
  assert.equal(await custom.inputValue(), "原卡草稿");
  assert.ok(await custom.evaluate(field => document.activeElement === field));
  await click("取消");
  await legacy();
  assert.equal(await page.getByLabel("单选练习").count(), 0);
  assert.equal(await page.locator(".practice, .quiz, .choice").count(), 0);
  assert.equal(await page.locator(".card-text").textContent(), "核对改动");
  assert.deepEqual(await page.evaluate(() => window.mock.writes), []);
  assert.deepEqual(errors, []);
});

test("输入法选字时 Ctrl+Enter 不会只提交前半句，上屏后可完整提交一次", async t => {
  const errors = [];
  const { page, custom } = await draftPanel(t, errors);
  const session = await page.context().newCDPSession(page);
  await custom.fill("先核对");
  await session.send("Input.imeSetComposition", { text: "登录页", selectionStart: 3, selectionEnd: 3 });
  assert.equal(await custom.inputValue(), "先核对登录页");
  await page.keyboard.press("Control+Enter");
  assert.deepEqual(await page.evaluate(() => window.mock.writes), []);
  await session.send("Input.insertText", { text: "登录页" });
  assert.equal(await custom.inputValue(), "先核对登录页");
  await page.keyboard.press("Control+Enter");
  await page.waitForFunction(() => window.mock.writes.length > 0);
  assert.deepEqual(await page.evaluate(() => window.mock.writes), [
    ["queue_answer", { cardId: "a", answer: "自定义: 先核对登录页" }],
  ]);
  assert.deepEqual(errors, []);
});

test("输入法选字时 Esc 不关闭面板，退场输入框的迟到事件不能改写邻卡", async t => {
  const errors = [];
  const { page, custom, click, reply } = await draftPanel(t, errors);
  await custom.fill("原卡已经确认");
  await custom.evaluate(field => {
    window.retired = field;
    field.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Escape", isComposing: true }));
  });
  assert.equal(await custom.isVisible(), true);
  await click("下一张");
  await reply.fill("邻卡保留");
  await page.evaluate(() => {
    const field = window.retired;
    field.value = "原卡迟到事件";
    field.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
    field.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true }));
    field.dispatchEvent(new InputEvent("input", { bubbles: true }));
  });
  assert.equal(await reply.inputValue(), "邻卡保留");
  await click("上一张");
  assert.equal(await custom.inputValue(), "原卡已经确认");
  assert.deepEqual(await page.evaluate(() => window.mock.writes), []);
  assert.deepEqual(errors, []);
});

test("输入法选字中原卡退场不会报错或把组词交给下一张", async t => {
  const errors = [];
  const { page, custom, reply } = await draftPanel(t, errors);
  await custom.fill("先核对");
  const session = await page.context().newCDPSession(page);
  await session.send("Input.imeSetComposition", { text: "登录页", selectionStart: 3, selectionEnd: 3 });
  await page.evaluate(async () => {
    window.mock.queue.shift();
    await window.mock.fire("card:dismissed");
    await window.mock.fire("panel:show", { mode: "active", cardId: "b" });
  });
  await reply.waitFor();
  assert.equal(await reply.inputValue(), "");
  assert.deepEqual(await page.evaluate(() => window.mock.writes), []);
  assert.deepEqual(errors, []);
});

test("翻卡保留自定义展开态和各自草稿，通知和乱序刷新不串卡，取消只丢弃当前草稿", async t => {
  const errors = [];
  const { page, click, custom, reply } = await draftPanel(t, errors);
  await custom.fill("  请核对登录页  ");
  await click("下一张");
  assert.equal(await reply.inputValue(), "");
  await reply.fill("Vue 3");
  await page.evaluate(async () => {
    const { mock, __TAURI_INTERNALS__: bridge } = window, prior = bridge.invoke;
    let release;
    bridge.invoke = (cmd, args) => cmd === "queue_listen" ? new Promise(r => { release = r; }) : prior(cmd, args);
    const slow = mock.fire("card:updated");
    bridge.invoke = prior;
    mock.queue.reverse();
    await mock.fire("panel:show", { mode:"active", cardId:"a" });
    release([]);
    await slow;
  });
  assert.equal(await reply.inputValue(), "Vue 3");
  assert.ok(await page.locator(".card-view footer").evaluate(el => el.scrollWidth <= el.clientWidth + 1));
  await capture(page, "light", "draft");
  await click("上一张");
  assert.equal(await custom.isVisible(), true);
  assert.equal(await custom.inputValue(), "  请核对登录页  ");
  await click("取消");
  await click("自定义…");
  assert.equal(await custom.inputValue(), "");
  await click("下一张");
  assert.equal(await reply.inputValue(), "Vue 3");
  await click("上一张");
  assert.equal(await custom.isVisible(), true);
  assert.deepEqual(await page.evaluate(() => window.mock.writes), []);
  assert.deepEqual(errors, []);
});

test("翻卡途中保存失败仍能重试，迟到的成功回包只清理已提交卡", async t => {
  const errors = [];
  const { page, click, custom, reply } = await draftPanel(t, errors);
  await custom.fill("检查登录页");
  await page.evaluate(() => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    bridge.invoke = (cmd, args) => {
      if (cmd !== "queue_answer") return prior(cmd, args);
      bridge.invoke = prior;
      window.mock.writes.push([cmd, args]);
      throw "未能保存";
    };
  });
  for (const fail of [true, false]) {
    const release = await holdReply(page, "queue_answer");
    await click("提交");
    await click("下一张");
    if (fail) await reply.fill("只答第二张");
    await release();
    if (fail) await page.getByText("未能保存").waitFor();
    await page.waitForFunction(() => !document.querySelector(".actions .primary").disabled);
    assert.equal(await reply.inputValue(), "只答第二张");
    await click("上一张");
    if (fail) {
      assert.equal(await custom.isVisible(), true);
      assert.equal(await custom.inputValue(), "检查登录页");
    }
  }
  assert.equal(await custom.count(), 0);
  await click("自定义…");
  assert.equal(await custom.inputValue(), "");
  assert.deepEqual(await page.evaluate(() => window.mock.writes), Array(2).fill(
    ["queue_answer", { cardId:"a", answer:"自定义: 检查登录页" }]));
  assert.deepEqual(errors, []);
});

test("翻卡后退场和跨项目替换清理旧草稿，历史去向与暂停时长可见", async t => {
  const errors = [];
  const { page, click, custom, reply } = await draftPanel(t, errors);
  await custom.fill("已过时");
  await click("下一张");
  await reply.fill("仅限原项目");
  await page.evaluate(async () => {
    const { mock } = window;
    const retired = mock.queue.shift();
    await mock.fire("card:dismissed");
    mock.queue.push(retired);
    await mock.fire("card:new");
  });
  assert.equal(await reply.inputValue(), "仅限原项目");
  await click("下一张");
  assert.equal(await custom.count(), 0);
  await click("下一张");
  const release = await holdReply(page, "queue_answer");
  await click("提交回答");
  assert.equal(await reply.isEditable(), false);
  await page.evaluate(async () => {
    const { mock } = window;
    mock.stats.codexProject = "C:\\dev\\Other";
    mock.queue = [{ ...mock.queue[0], projectPath:mock.stats.codexProject, text:"新项目" }];
    await mock.fire("card:updated");
    await mock.fire("activity:changed");
  });
  await page.locator(".queue-item").click();
  assert.equal(await reply.inputValue(), "");
  assert.equal(await page.getByText(/设置.*历史/).isVisible(), true);
  await reply.fill("新项目草稿");
  await release();
  await page.waitForFunction(() => !document.querySelector(".actions .primary").disabled);
  assert.equal(await reply.inputValue(), "新项目草稿");
  await click("暂停此类 1 小时");
  assert.equal(await reply.inputValue(), "");
  assert.deepEqual(await page.evaluate(() => window.mock.writes), [
    ["queue_answer", { cardId:"b", answer:"仅限原项目" }], ["queue_mute_theme", { cardId:"b" }],
  ]);
  assert.deepEqual(errors, []);
});

test("隐藏面板和读取失败不会清空草稿，过时卡不能再提交或带回旧输入", async t => {
  const errors = [];
  const { page, click, custom } = await draftPanel(t, errors);
  await custom.fill("等队列恢复");
  await click("关闭");
  await page.evaluate(async () => {
    const { mock, __TAURI_INTERNALS__: bridge } = window, prior = bridge.invoke;
    bridge.invoke = (cmd, args) => cmd === "queue_listen" ? Promise.reject("读取失败") : prior(cmd, args);
    await mock.fire("panel:show", { mode:"active", cardId:"a" });
    bridge.invoke = prior;
  });
  await page.getByText("队列未更新").waitFor();
  assert.equal(await custom.inputValue(), "等队列恢复");
  const update = status => page.evaluate(status => {
    window.mock.queue[0].status = status;
    return window.mock.fire("card:updated");
  }, status);
  await update("stale");
  assert.equal(await page.locator(".actions").count(), 0);
  await update("pending");
  await click("自定义…");
  assert.equal(await custom.inputValue(), "");
  assert.deepEqual(await page.evaluate(() => window.mock.writes), []);
  assert.deepEqual(errors, []);
});

test("回答未能保存时保留输入和待答卡，重试同一份内容", async t => {
  const errors = [];
  const page = await openView(t, "capsule-panel", "dark", errors);
  await page.getByText("队列 0/3").waitFor();
  await page.evaluate(async () => {
    const { mock, __TAURI_INTERNALS__: bridge } = window, prior = bridge.invoke;
    mock.queue = [{ id:"retry", type:"awareness", status:"pending", text:"核对最新字段", refFiles:[], severity:"info", options:[] }];
    bridge.invoke = async (cmd, args) => {
      if (cmd !== "queue_answer") return prior(cmd, args);
      mock.writes.push(args);
      if (mock.writes.length === 1) throw "未能保存，卡片仍在队列。请检查历史记录和目录写入权限。";
      mock.queue = [];
      return {};
    };
    await mock.fire("panel:show", { mode:"active" });
  });
  const input = page.getByLabel("你的回答");
  await input.fill("留给下次检查");
  const submit = page.getByRole("button",{name:"提交回答"});
  await submit.click();
  await page.getByText("未能保存", {exact:false}).waitFor();
  assert.equal(await input.inputValue(), "留给下次检查");
  await submit.click();
  await page.getByText("队列 0/3").waitFor();
  assert.deepEqual(await page.evaluate(() => window.mock.writes), Array(2).fill({ cardId:"retry", answer:"留给下次检查" }));
  assert.deepEqual(errors, []);
});

test("胶囊首次加载就显示恢复的待处理数量，无需点开再收起", async t => {
  const errors = [];
  const dot = await openView(t, "capsule-dot", "light", errors, [{ id: "restored", status: "pending" }]);
  assert.equal(await dot.locator(".dot-badge").textContent(), "1");
  assert.deepEqual(await dot.evaluate(() => window.mock.writes), []);
  assert.deepEqual(errors, []);
});

test("主动展开按通知的卡片编号定位，前一张过时不改变答复对象", async t => {
  const errors = [];
  const page = await openView(t, "capsule-panel", "light", errors);
  await page.getByText("队列 0/3").waitFor();
  await page.evaluate(async () => {
    const { mock } = window;
    mock.queue = ["older", "tip", "urgent"].map(id => ({
      id, type: id === "urgent" ? "review" : "tips", status: "pending", text: id, refFiles: [],
      severity: id === "urgent" ? "P0" : "info", projectPath: mock.stats.codexProject,
    }));
    await mock.fire("card:new");
    await mock.fire("panel:show", { mode: "active", cardId: "urgent" });
  });
  const text = page.locator(".card-text");
  assert.equal(await text.textContent(), "urgent");
  await page.getByRole("button", { name: "自定义…" }).click();
  await page.getByLabel("自定义反馈").fill("只针对紧急审查");
  await page.evaluate(async () => {
    const { mock } = window;
    mock.queue.shift();
    mock.queue.push({ ...mock.queue[0], id: "extra", text: "extra" });
    await mock.fire("card:updated");
    await mock.fire("panel:show", { mode: "active", cardId: "extra" });
  });
  assert.equal(await text.textContent(), "urgent");
  assert.equal(await page.getByLabel("自定义反馈").inputValue(), "只针对紧急审查");
  await page.getByRole("button", { name: "提交", exact: true }).click();
  await page.waitForFunction(() => window.mock.writes.length === 1);
  assert.deepEqual(await page.evaluate(() => window.mock.writes), [
    ["queue_answer", { cardId: "urgent", answer: "自定义: 只针对紧急审查" }],
  ]);
  await page.evaluate(() => window.mock.fire("panel:show", { mode: "active", cardId: "gone" }));
  await page.locator(".queue-item").first().waitFor();
  assert.equal(await text.count(), 0);
  assert.equal(await page.getByRole("button", { name: "不满意" }).count(), 0);
  assert.deepEqual(errors, []);
});

test("主动展开期间刷新乱序，变更卡选择、翻页和已读仍归属于原卡", async t => {
  const errors = [];
  const page = await openView(t, "capsule-panel", "light", errors);
  await page.getByText("队列 0/3").waitFor();
  await page.evaluate(async () => {
    const { mock, __TAURI_INTERNALS__: bridge } = window, prior = bridge.invoke;
    const card = { type: "tips", status: "pending", refFiles: [], projectPath: mock.stats.codexProject, severity: "info" };
    mock.queue = [{ ...card, id: "a", text: "第一张" }, { ...card, id: "b", text: "要看的变更", review: mock.review },
      { ...card, id: "c", text: "第三张" }];
    let release;
    bridge.invoke = (cmd, args) => cmd === "stats_info" ? new Promise(r => { release = r; }) : prior(cmd, args);
    const slow = mock.fire("panel:show", { mode: "active", cardId: "a" });
    bridge.invoke = prior;
    await mock.fire("panel:show", { mode: "active", cardId: "b" });
    release(mock.stats);
    await slow;
  });
  await page.getByRole("button", { name: "下一项变化" }).click();
  await page.getByText("更新依赖 Vue").waitFor();
  await page.evaluate(() => { window.mock.queue.shift(); return window.mock.fire("card:dismissed"); });
  await page.getByText("更新依赖 Vue").waitFor();
  await page.getByRole("button", { name: "已读", exact: true }).click();
  await page.getByText("队列 1/3").waitFor();
  assert.deepEqual(await page.evaluate(() => window.mock.writes), [["queue_mark_read", { cardId: "b" }]]);
  assert.deepEqual(await page.evaluate(() => window.mock.queue.map(c => c.id)), ["c"]);
  assert.deepEqual(errors, []);
});

test("主动展开先于最新队列回包时仍按编号选卡，目标退场后不能把草稿交给相邻卡", async t => {
  const errors = [];
  const old = { id: "old", text: "旧问题", type: "awareness", status: "pending", severity: "info", refFiles: [] };
  const page = await openView(t, "capsule-panel", "light", errors, [old]);
  await page.getByText("队列 1/3").waitFor();
  await page.evaluate(async () => {
    const { mock, __TAURI_INTERNALS__: bridge } = window, prior = bridge.invoke;
    const reads = [];
    bridge.invoke = (cmd, args) => cmd === "queue_listen" ? new Promise(r => reads.push(r)) : prior(cmd, args);
    const show = mock.fire("panel:show", { mode: "active", cardId: "new" });
    const update = mock.fire("card:new");
    bridge.invoke = prior;
    reads[0](mock.queue);
    await show;
    mock.queue.push({ ...mock.queue[0], id: "new", text: "新问题" });
    reads[1](mock.queue);
    await update;
  });
  assert.equal(await page.locator(".card-text").textContent(), "新问题");
  await page.getByLabel("你的回答").fill("只针对新问题");
  await page.evaluate(() => { window.mock.queue.pop(); return window.mock.fire("card:dismissed"); });
  await page.locator(".queue-item").click();
  assert.equal(await page.getByLabel("你的回答").inputValue(), "");
  assert.deepEqual(await page.evaluate(() => window.mock.writes), []);
  assert.deepEqual(errors, []);
});

test("常驻窗口处理乱序回包、保存失败、切换筛选后恢复更新和胶囊菜单", async t => {
  const errors = [];
  const panel = await openView(t, "capsule-panel", "light", errors);
  await panel.getByText("队列 0/3").waitFor();
  await panel.evaluate(async () => {
    const { mock, __TAURI_INTERNALS__: bridge } = window, prior = bridge.invoke;
    const card = { id:"sample", type:"awareness", status:"pending", text:"要保留旧入口吗？", refFiles:[], severity:"info", options:[] };
    let resolve;
    bridge.invoke = (cmd, args) => cmd === "queue_listen" ? new Promise(r => { resolve = r; }) : prior(cmd, args);
    const slow = mock.fire("card:updated");
    bridge.invoke = prior;
    mock.queue = [card];
    await mock.fire("card:new");
    resolve([]);
    await slow;
  });
  await panel.getByText("队列 1/3").waitFor();
  await panel.evaluate(() => window.mock.fire("panel:show", { mode: "active" }));
  await panel.getByLabel("你的回答").fill("  保留  ");
  await panel.getByRole("button",{name:"提交回答"}).click();
  await panel.getByRole("button",{name:"不确定，跳过"}).click();
  assert.deepEqual(await panel.evaluate(() => window.mock.writes), [
    ["queue_answer", {cardId:"sample", answer:"保留"}], ["queue_dismiss", {cardId:"sample"}],
  ]);

  const dot = await openView(t, "capsule-dot", "dark", errors);
  await dot.evaluate(() => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    bridge.invoke = async (cmd, args) => {
      if (cmd === "plugin:menu|new") {
        window.mock.writes.push(args.options.items.map(i => i.id ? [i.id, i.text] : i.item));
        for (const item of args.options.items) if (item.handler) item.handler.onmessage(item.id);
        return [123, "menu"];
      }
      if (["plugin:menu|popup","settings_open","panel_open","capsule_hide","quit_app"].includes(cmd))
        window.mock.writes.push(cmd === "panel_open" ? args.mode : cmd);
      return prior(cmd, args);
    };
  });
  await dot.locator(".kvba-dot").click({button:"right"});
  await dot.waitForFunction(() => window.mock.writes.includes("plugin:menu|popup"));
  await dot.locator(".kvba-dot").click();
  await dot.waitForFunction(() => window.mock.writes.includes("popup"));
  assert.deepEqual(await dot.evaluate(() => window.mock.writes), [
    [["settings","打开设置…"],["hide","隐藏胶囊(仅托盘)"],"Separator",["quit","退出"]],
    "settings_open","capsule_hide","quit_app","plugin:menu|popup","popup",
  ]);

  const page = await openView(t, "settings", "light", errors);
  await page.getByText("暂停提问").waitFor();
  await page.evaluate(() => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    const schedule = window.setTimeout;
    window.setTimeout = (fn, ms, ...args) => schedule(fn, ms === 4500 ? 120 : ms, ...args);
    bridge.invoke = async (cmd, args) => {
      if (cmd === "settings_put" && !window.mock.writes.length) {
        window.mock.writes.push("failed");
        throw "只读目录";
      }
      if (["secrets_put", "llm_test_connection"].includes(cmd)) window.mock.writes.push(cmd);
      if (cmd !== "briefing_view") return prior(cmd, args);
      return { ...await prior(cmd,args), selected: window.mock.queue };
    };
  });
  const click = name => page.getByRole("button", { name, exact:true }).click();
  const password = page.locator("input[type=password]");
  await password.fill("example-only");
  await click("测试连接");
  await page.getByText(/只读目录/).waitFor();
  assert.equal(await password.inputValue(), "example-only");
  await click("保存");
  await page.getByText("已保存",{exact:true}).waitFor();
  assert.equal(await password.inputValue(), "");
  assert.deepEqual(await page.evaluate(() => window.mock.writes), ["failed","secrets_put"]);
  await page.getByRole("tab",{name:"项目简报"}).click();
  await click("今天 0");
  await page.evaluate(() => {
    window.mock.queue = [
      {id:"1",at:"2026-12-18T05:04:00Z",title:"一轮工作已汇总",description:"支持离线阅读"},
      {id:"2",at:"2026-12-18T04:47:00Z",category:"已复查",urgent:false,title:"检查失败，后续复查通过",description:"检查已恢复"}
    ];
  });
  await click("精选");
  await page.getByText("一轮工作已汇总").waitFor();
  await page.getByText("已复查",{exact:true}).waitFor();
  await click("进展");
  await page.getByText("一轮工作已汇总").waitFor();
  assert.equal(await page.locator(".briefings article").count(), 1);
  assert.equal(await page.getByText("已复查",{exact:true}).count(), 0);
  assert.equal(await page.locator("article.pending").count(), 0);
  assert.deepEqual(errors, []);
});

for (const [scheme, width] of [["light", 460], ["dark", 320]]) {
  test("QQ 好友配对、项目确认、试读与解绑 · " + scheme, async t => {
    const errors = [];
    const page = await openView(t, "settings", scheme, errors);
    await page.setViewportSize({ width, height: 600 });
    await page.evaluate(() => {
      const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
      const later = window.setTimeout.bind(window);
      window.setTimeout = (callback, ms, ...args) => {
        if (ms === 1000) window.mock.check = callback;
        if (ms === 300000) window.mock.expirePair = callback;
        return later(callback, ms === 1000 ? 30000 : ms, ...args);
      };
      let qq = null, seq = 0;
      const destination = "机器人尾号 1234 · 好友尾号 5678 · 本机端口 3001";
      bridge.invoke = async (cmd, args) => {
        if (cmd === "briefing_projects") return { active:"a", projects:{a:"TestProject",b:"Another"} };
        if (cmd === "briefing_view") return { ...await prior(cmd, args), qq, preferences:{alias:args.key==="a"?"示例":"二号",learning:false,timezone:""} };
        if (cmd === "briefing_query") return args.command ? "本机试读结果" : null;
        if (cmd === "briefing_qq") {
          const { kind, ticket } = args.action;
          if (kind === "start") {
            if (args.action.port !== 3001) throw Error("wrong local port");
            seq++;
            return {ticket:"bound-" + seq, bot:"1234", code:"KVBA " + (12345677 + seq), ttlSeconds:300};
          }
          if (kind === "cancel") { window.mock.cancelled = ticket; return; }
          if (kind === "poll") return { token:"preview-" + ticket, alias:"示例", qq:{path:destination, count:1, sample:"示例 · 最近 1 条，1 条待确认。\n1. 2026-12-18 登录与身份验证，检查结果未知。"} };
        }
        if (cmd === "briefing_apply") {
          window.mock.writes.push(args.action);
          if (args.action.kind === "confirm") qq = { destination, state:{online:true, receivedAt:"2026-12-18T06:01:00Z", repliedAt:"2026-12-18T06:01:01Z", error:null} };
          if (args.action.kind === "disableQq") qq = null;
          return {};
        }
        return prior(cmd, args);
      };
    });
    const click = name => page.getByRole("button", {name, exact:true}).click();
    const check = async name => {
      assert.ok(await page.locator(".bar,.scroll,.qq").evaluateAll(nodes => nodes.length === 3 && nodes.every(n=> n.scrollWidth <= n.clientWidth+1)));
      await capture(page, scheme, "qq-"+name);
    };
    const code = page.getByLabel("QQ 私聊配对码");
    await page.evaluate(() => window.mock.fire("settings:qqbot"));
    await code.waitFor();
    assert.equal(await page.getByRole("timer").textContent(), "5:00");
    await check("pair");
    await page.evaluate(() => window.mock.fire("settings:qqbot"));
    assert.equal(await code.textContent(), "KVBA 12345678");
    await page.evaluate(() => window.mock.expirePair());
    await page.getByText("重新获取配对码").waitFor();
    assert.equal(await code.count(), 0);
    assert.equal(await page.evaluate(() => window.mock.cancelled), "bound-1");
    await page.evaluate(() => window.mock.fire("settings:qqbot"));
    await code.waitFor();
    assert.equal(await code.textContent(), "KVBA 12345679");
    await page.evaluate(() => window.dispatchEvent(new Event("blur")));
    assert.equal(await code.count(), 0);
    await click("显示配对码");
    await code.waitFor();
    await page.getByLabel("选择项目").selectOption("b");
    await page.getByRole("heading", {name:"二号"}).waitFor();
    assert.equal(await code.count(), 0);
    assert.equal(await page.evaluate(() => window.mock.cancelled), "bound-2");
    await page.evaluate(() => window.mock.check());
    assert.equal(await page.getByText("确认绑定此项目").count(), 0);
    await page.getByLabel("选择项目").selectOption("a");
    await click("管理渠道");
    await click("连接 QQ 私聊");
    await page.getByText("在本机试读").click();
    await click("最近简报");
    await page.getByText("本机试读结果").waitFor();
    await page.getByLabel("访问令牌").fill("demo-access-token");
    await click("连接 NapCat");
    await code.waitFor();
    assert.doesNotMatch(await page.locator(".qq").innerHTML(), /demo-access-token/);
    await page.evaluate(() => window.mock.expirePair());
    await page.evaluate(() => window.mock.fire("settings:qqbot"));
    assert.equal(await code.count(), 0);
    assert.equal(await page.getByLabel("访问令牌").inputValue(), "");
    await page.getByLabel("访问令牌").fill("demo-access-token");
    await click("重新获取配对码");
    await code.waitFor();
    await page.evaluate(() => window.mock.check());
    await page.getByText("确认绑定此项目").waitFor();
    await page.evaluate(() => window.mock.fire("settings:qqbot"));
    assert.equal(await code.count(),0);
    assert.deepEqual(await page.evaluate(() => window.mock.writes), []);
    await check("confirm");
    await click("确认绑定此项目");
    await page.getByText("在线", {exact:true}).waitFor();
    await page.getByText("NapCat 确认发送").waitFor();
    await check("online");
    await click("解绑机器人");
    await click("取消");
    assert.equal(await page.evaluate(() => window.mock.writes.length),1);
    await click("解绑机器人");
    await click("确认解绑");
    await page.getByText("未绑定", {exact:true}).waitFor();
    assert.deepEqual(await page.evaluate(() => window.mock.writes), [{kind:"confirm",token:"preview-bound-4"},{kind:"disableQq"}]);
    assert.deepEqual(errors, []);
  });
}

require("./pending-exit.cjs")({ test, openView, capture });
require("./qbot-options.cjs")({ test, openView, capture });
require("./qbot-watches.cjs")({ test, openView, capture, holdReply });
