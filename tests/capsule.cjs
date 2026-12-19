// Run after npm run build, with Playwright available to Node. The browser
// only sees the local build and this fake IPC transport, never real settings.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");
const { chromium } = require("playwright");

async function capture(page, scheme, name) {
  const out = process.env.KVBA_UI_EVIDENCE;
  if (out) await page.screenshot({path: path.join(out, "desktop-" + name + "-" + scheme + ".png"), animations:"disabled"});
}

function mockDesktop(label) {
  const callbacks = [], listeners = new Map();
  const project = "C:\\dev\\TestProject";
  const now = Math.floor(Date.now() / 1000);
  const session = linked => ({ linked, phase: "active", startedAt: now - 90, lastActivityAt: now });
  const stats = {
    codexProject: project, codexAllSessions: true, codexShowNames: false,
    codex: { phase: "active", lastActivityAt: now, sessions: [session(true), session(false)], recent: [] },
    total: { cardsCreated: 0, answers: 0, unsatisfied: 0 },
  };
  const question = {
    prompt: "这个项目用哪个前端框架来渲染界面？",
    choices: ["Vite", "Vue 3", "Tauri"], correct: 1,
    explanation: "Vue 3 把组件渲染成界面。", source: "package.json · dependencies.vue",
  };
  window.mock = {
    stats, queue: [], writes: [],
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
        case "settings_get": return { provider: "openai", dailyBudget: 80 };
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
        case "practice_questions": return { project: "TestProject", questions: [question] };
        case "review_worktree":
          if (window.mock.gitError) throw "无法完整读取当前仓库的变更。";
          return structuredClone(window.mock.review);
        case "queue_mark_read":
          window.mock.writes.push([cmd, args]);
          window.mock.queue = [];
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
        case "gate_tick":
          window.mock.writes.push([cmd, args]);
          return {};
        default: return null;
      }
    },
  };
}

async function openView(browser, label, colorScheme, errors) {
  const [width, height] = { "capsule-panel": [344, 452], settings: [460, 600], "capsule-dot": [48, 48] }[label];
  const page = await browser.newPage({ viewport: { width, height }, locale: "zh-CN", colorScheme });
  if (process.env.KVBA_UI_EVIDENCE) await page.clock.setFixedTime(new Date("2026-12-18T05:03:00Z"));
  page.on("pageerror", e => errors.push(e.message));
  page.setDefaultTimeout(5000);
  await page.route("**/*", route => {
    const asset = new URL(route.request().url()).pathname.slice(1) || "index.html";
    if (!/^(index\.html|assets\/index-[\w-]+\.(js|css))$/.test(asset)) return route.abort();
    return route.fulfill({ path: path.join(process.env.KVBA_TEST_DIST || path.join(__dirname, "../dist"), asset) });
  });
  await page.addInitScript(mockDesktop, label);
  await page.goto("http://kvba.test/");
  return page;
}

for (const scheme of ["light", "dark"]) {
  test("主会话名称、项目变更卡、阅读与独立练习 · " + scheme, async t => {
    const browser = await chromium.launch({ headless: true, channel: process.env.KVBA_BROWSER || undefined });
    t.after(() => browser.close());
    const errors = [];
    const panel = await openView(browser, "capsule-panel", scheme, errors);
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
    await panel.getByText("仅状态 ·").waitFor();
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
    assert.deepEqual(await panel.locator(".session strong span:nth-child(2)").allTextContents(), [" · 1", " · 2"]);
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

    await click("来一道题");
    await panel.locator(".choice").first().waitFor();
    assert.equal(await panel.locator(".choice").count(), 3);
    await panel.locator(".choice").nth(0).click();
    await panel.getByText("你选了 A").waitFor();
    await panel.getByText("正确答案是 Vue 3").waitFor();
    await panel.getByText("package.json · dependencies.vue").waitFor();
    await capture(panel, scheme, "practice");
    await panel.evaluate(async () => {
      window.mock.queue = [1, 2, 3].map(id => ({
        id: String(id), type: "tips", status: "pending", severity: "info", refFiles: [], text: "卡片 " + id,
      }));
      await window.mock.fire("card:new");
      await window.mock.fire("panel:show", { mode: "active" });
    });
    await click("再练一遍");
    await click("不知道，看看答案");
    await panel.getByText("正确答案是 Vue 3").waitFor();
    await click("返回队列");
    await panel.getByText("队列 3/3").waitFor();
    await click("来一道题");
    await panel.locator(".choice").nth(1).press("Enter");
    await panel.getByText("答对了！").waitFor();
    assert.ok(await panel.locator(".practice").evaluate(el =>
      el.scrollHeight <= el.clientHeight + 1 && el.scrollWidth <= el.clientWidth + 1));
    await panel.keyboard.press("Escape");
    await panel.getByText("队列 3/3").waitFor();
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
    await click("返回队列");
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

    const settings = await openView(browser, "settings", scheme, errors);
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
    const dot = await openView(browser, "capsule-dot", scheme, errors);
    await dot.locator(".kvba-dot.live").waitFor();
    await capture(dot, scheme, "dot");
    assert.match(await dot.locator(".kvba-dot").getAttribute("title"), /2 个会话进行中/);
    assert.deepEqual(errors, []);
  });

  test("多项变化目录、长标题跳转、依据重置与单项无目录 · " + scheme, async t => {
    const browser = await chromium.launch({ headless: true, channel: process.env.KVBA_BROWSER || undefined });
    t.after(() => browser.close());
    const errors = [];
    const panel = await openView(browser, "capsule-panel", scheme, errors);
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

for (const [scheme, width] of [["light", 460], ["dark", 320]]) {
  test("手机订阅预览、授权、失焦遮罩、撤销与状态 · " + scheme, async t => {
    const browser = await chromium.launch({ headless: true, channel: process.env.KVBA_BROWSER || undefined });
    t.after(() => browser.close());
    const errors = [];
    const page = await openView(browser, "settings", scheme, errors);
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
            {id:"second", title:"练习可直接查看答案和解析", urgent:false, at:"2026-12-18T04:00:00Z", description:"打开练习，无需先猜一个选项。"}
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
    await page.getByText("练习可直接查看答案和解析").waitFor();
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
  const browser = await chromium.launch({ headless: true, channel: process.env.KVBA_BROWSER || undefined });
  t.after(() => browser.close());
  const errors = [];
  const page = await openView(browser, "settings", "light", errors);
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

test("常驻窗口处理乱序回包、保存失败、切换筛选后恢复更新和胶囊菜单", async t => {
  const browser = await chromium.launch({ headless: true, channel: process.env.KVBA_BROWSER || undefined });
  t.after(() => browser.close());
  const errors = [];
  const panel = await openView(browser, "capsule-panel", "light", errors);
  await panel.getByText("队列 0/3").waitFor();
  await panel.evaluate(async () => {
    const { mock, __TAURI_INTERNALS__: bridge } = window, prior = bridge.invoke;
    const card = { id:"sample", type:"awareness", text:"要保留旧入口吗？", refFiles:[], severity:"info", options:[] };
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

  const dot = await openView(browser, "capsule-dot", "dark", errors);
  await dot.evaluate(() => {
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    bridge.invoke = async (cmd, args) => {
      if (cmd === "plugin:menu|new") {
        window.mock.writes.push(args.options.items.map(i => i.id || i.item));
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
  assert.deepEqual(await dot.evaluate(() => window.mock.writes), [
    ["tip","settings","hide","Separator","quit"],"practice","settings_open","capsule_hide","quit_app","plugin:menu|popup",
  ]);

  const page = await openView(browser, "settings", "light", errors);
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
    const browser = await chromium.launch({ headless: true, channel: process.env.KVBA_BROWSER || undefined });
    t.after(() => browser.close());
    const errors = [];
    const page = await openView(browser, "settings", scheme, errors);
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
