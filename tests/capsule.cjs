// Run after npm run build, with Playwright available to Node. The browser
// only sees the local build and this fake IPC transport, never real settings.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");
const { chromium } = require("playwright");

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
          key: args.key, today: "2026-12-14", items: [], rss: null, vault: null,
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
  page.on("pageerror", e => errors.push(e.message));
  page.setDefaultTimeout(5000);
  await page.route("**/*", route => {
    const asset = new URL(route.request().url()).pathname.slice(1) || "index.html";
    if (!/^(index\.html|assets\/index-[\w-]+\.(js|css))$/.test(asset)) return route.abort();
    return route.fulfill({ path: path.join(__dirname, "../dist", asset) });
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
    assert.equal(await panel.evaluate(() => window.mock.writes.length), 1);
    assert.deepEqual(errors, []);
  });
}
